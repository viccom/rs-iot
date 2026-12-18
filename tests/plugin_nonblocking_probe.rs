#![cfg(any(
    feature = "melsec",
    feature = "fins",
    feature = "dlms",
    feature = "iec104",
    feature = "iec101",
    feature = "pmu",
    feature = "s7ppi",
    feature = "dlt645"
))]
//! T12 不阻塞 worker 断言（规范 §4.13.6）。
//!
//! 每个插件一例：同一 **单 worker** runtime 内起 50ms 周期心跳 task，插件采集 3s，
//! 断言心跳最大间隔 < 200ms。任何插件里出现同步阻塞 IO / `thread::sleep` 都会把
//! 心跳拖长——这是回归防护，不是吞吐测试。
//!
//! 文件级 cfg 是 `any`：四协议档（`lua,proto-extra`）只跑前四例；101/PMU 档
//! （`lua,iec101,pmu`）只跑后两例；`--all-features` 全跑。每个用例与它用到的
//! 端口常量各自按 feature 门控，避免未启用档里的死代码告警。

mod common;

use common::test_data_dir;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, ChildSpec, DeviceSpec, HostKind, Hwid, InstConfig, PluginName, Sample,
};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// 各插件独立端口，避免同 binary 内并行用例互撞。
#[cfg(feature = "melsec")]
const MELSEC: (u16, u16) = (24200, 24201);
#[cfg(feature = "fins")]
const FINS: (u16, u16) = (24202, 24203);
#[cfg(feature = "dlms")]
const DLMS: (u16, u16) = (24204, 24205);
#[cfg(feature = "iec104")]
const IEC104: (u16, u16) = (24206, 24207);
/// 101 走 PTY，无业务端口；`rest` 只用作 simulator 就绪探针。
#[cfg(all(feature = "iec101", unix))]
const IEC101_REST: u16 = 24208;
/// PMU：管理口 / REST 就绪口（数据口由插件按管理口 +1 推导）。
#[cfg(feature = "pmu")]
const PMU: (u16, u16) = (24210, 24212);

const HEARTBEAT: Duration = Duration::from_millis(50);
const MEASURE: Duration = Duration::from_secs(3);
const MAX_GAP: Duration = Duration::from_millis(200);

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
}

impl Env {
    async fn stop(self) {
        self.shutdown.cancel();
        self.mgr.stop_all().await;
        common::stop_lux(self.handle).await;
    }
}

fn child(label: &str, value: &str, ty: &str) -> ChildSpec {
    ChildSpec {
        label: label.into(),
        value: value.into(),
        r#type: ty.into(),
        props: None,
    }
}

fn device(devid: &str, children: Vec<ChildSpec>) -> DeviceSpec {
    DeviceSpec {
        label: "dev".into(),
        value: devid.into(),
        children,
        slave_id: None,
    }
}

async fn start_plugin(
    inst_id: &str,
    app_code: &str,
    app_config: serde_json::Value,
    dev: DeviceSpec,
) -> Env {
    let data_dir = test_data_dir(&format!("nonblock-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings = common::register_devices_as_models(&client, inst_id, app_code, vec![dev]).await;

    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown: CancellationToken::new(),
        ctl_registry: CtlRegistry::new(metrics.clone()),
        bridge_registry: BridgeRegistry::new(),
        metrics,
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let (hub_tx, hub_rx) = tokio::sync::mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(ctx.clone(), hub_tx));
    let proc: Arc<dyn Processor> = Arc::new(Passthrough);
    let pt = ctx.shutdown.child_token();
    let _pipeline = tokio::spawn(rs_iot::pipeline::run(ctx.clone(), hub_rx, proc, 1, pt));

    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: format!("it {app_code}"),
        app_code: PluginName::new(app_code),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start plugin");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
    }
}

/// 50ms 心跳：返回停止 token 与最终最大间隔。
fn heartbeat() -> (CancellationToken, JoinHandle<Duration>) {
    let token = CancellationToken::new();
    let child = token.clone();
    let handle = tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last = Instant::now();
        let mut max_gap = Duration::ZERO;
        loop {
            tokio::select! {
                _ = child.cancelled() => break,
                _ = ticker.tick() => {
                    let now = Instant::now();
                    max_gap = max_gap.max(now - last);
                    last = now;
                }
            }
        }
        max_gap
    });
    (token, handle)
}

async fn measure(inst_id: &str) -> Duration {
    let (stop, handle) = heartbeat();
    tokio::time::sleep(MEASURE).await;
    stop.cancel();
    let gap = handle.await.expect("heartbeat task");
    eprintln!("[nonblock] {inst_id}: max heartbeat gap = {gap:?}");
    gap
}

fn assert_not_blocking(gap: Duration, inst_id: &str) {
    assert!(
        gap < MAX_GAP,
        "{inst_id} 阻塞 worker：心跳最大间隔 {gap:?} >= {MAX_GAP:?}"
    );
}

#[cfg(feature = "melsec")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn melsec_does_not_block_worker() {
    let (port, rest) = MELSEC;
    let cfg = format!(
        r#"
modbus: {{ bind: "off" }}
opcua: {{ endpoint: "off" }}
rest: {{ bind: "127.0.0.1:{rest}" }}
iec104: {{ bind: "off" }}
update_ms: 100
points:
  - name: temp
    data_type: u16
    source: {{ constant: {{ value: 4660 }} }}
  - name: wave
    data_type: f32
    source: {{ constant: {{ value: 1.5 }} }}
melsec:
  bind: "127.0.0.1:{port}"
  frame: auto
  points:
    - {{ point: temp, device: D, address: 100, type: u16 }}
    - {{ point: wave, device: D, address: 110, type: f32 }}
"#
    );
    let Some(_sim) = common::spawn_simulator("nonblock-melsec", &cfg, rest).await else {
        return;
    };
    let env = start_plugin(
        "nb-melsec",
        "melsecClient",
        json!({"endpoint": format!("127.0.0.1:{port}"), "period": 1}),
        device(
            "devM",
            vec![
                child("temp", "D100:u16", "u16"),
                child("wave", "D110:f32", "f32"),
            ],
        ),
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("melsec 应先出数");
    let gap = measure("melsec").await;
    env.stop().await;
    assert_not_blocking(gap, "melsec");
}

#[cfg(feature = "fins")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn fins_does_not_block_worker() {
    let (port, rest) = FINS;
    let cfg = format!(
        r#"
modbus: {{ bind: "off" }}
opcua: {{ endpoint: "off" }}
rest: {{ bind: "127.0.0.1:{rest}" }}
iec104: {{ bind: "off" }}
update_ms: 100
points:
  - name: temp
    data_type: u16
    source: {{ constant: {{ value: 4660 }} }}
  - name: wave
    data_type: f32
    source: {{ constant: {{ value: 1.5 }} }}
fins:
  udp_bind: "127.0.0.1:{port}"
  tcp_bind: "off"
  node: 1
  points:
    - {{ point: temp, area: DM, address: 100, type: u16 }}
    - {{ point: wave, area: DM, address: 110, type: f32 }}
"#
    );
    let Some(_sim) = common::spawn_simulator("nonblock-fins", &cfg, rest).await else {
        return;
    };
    let env = start_plugin(
        "nb-fins",
        "finsClient",
        json!({"endpoint": format!("127.0.0.1:{port}"), "transport": "udp", "period": 1}),
        device(
            "devF",
            vec![
                child("temp", "fins:DM:100:u16", "u16"),
                child("wave", "fins:DM:110:f32", "f32"),
            ],
        ),
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("fins 应先出数");
    let gap = measure("fins").await;
    env.stop().await;
    assert_not_blocking(gap, "fins");
}

#[cfg(feature = "dlms")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn dlms_does_not_block_worker() {
    let (port, rest) = DLMS;
    let cfg = format!(
        r#"
modbus: {{ bind: "off" }}
opcua: {{ endpoint: "off" }}
rest: {{ bind: "127.0.0.1:{rest}" }}
iec104: {{ bind: "off" }}
update_ms: 100
points:
  - name: energy
    data_type: u32
    source: {{ constant: {{ value: 12345 }} }}
  - name: power
    data_type: f32
    source: {{ constant: {{ value: 1.5 }} }}
dlms:
  bind: "127.0.0.1:{port}"
  objects:
    - {{ obis: "1-0:1.8.0*255", point: energy }}
    - {{ obis: "1-0:1.7.0*255", point: power }}
"#
    );
    let Some(_sim) = common::spawn_simulator("nonblock-dlms", &cfg, rest).await else {
        return;
    };
    let env = start_plugin(
        "nb-dlms",
        "dlmsClient",
        json!({"endpoint": format!("127.0.0.1:{port}"), "period": 1, "batch_size": 32}),
        device(
            "devD",
            vec![
                child("energy", "3:1-0:1.8.0*255:2", "u32"),
                child("power", "3:1-0:1.7.0*255:2", "f32"),
            ],
        ),
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devD",
        "devD.energy",
        "12345",
        Duration::from_secs(8),
    )
    .await
    .expect("dlms 应先出数");
    let gap = measure("dlms").await;
    env.stop().await;
    assert_not_blocking(gap, "dlms");
}

#[cfg(feature = "iec104")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn iec104_does_not_block_worker() {
    let (port, rest) = IEC104;
    let cfg = format!(
        r#"
modbus: {{ bind: "off" }}
opcua: {{ endpoint: "off" }}
rest: {{ bind: "127.0.0.1:{rest}" }}
update_ms: 100
points:
  - name: p_bool
    data_type: bool
    iec104: {{ ioa: 1 }}
    source: {{ step: {{ values: [true, false], hold_s: 1 }} }}
  - name: p_f32
    data_type: f32
    iec104: {{ ioa: 2 }}
    source: {{ sine: {{ amplitude: 1.0, period_s: 2.0, offset: 10.0 }} }}
iec104:
  bind: "127.0.0.1:{port}"
  default_ca: 1
  push_ms: 50
"#
    );
    let Some(_sim) = common::spawn_simulator("nonblock-104", &cfg, rest).await else {
        return;
    };
    let env = start_plugin(
        "nb-104",
        "iec104Client",
        json!({
            "endpoint": format!("127.0.0.1:{port}"),
            "ca": 1,
            "originator_address": 0,
            "t0": 1, "t1": 3, "t2": 2, "t3": 10,
            "gi_on_start": true,
        }),
        device(
            "devI",
            vec![
                child("b", "iec104:1:1:sp", "bool"),
                child("f", "iec104:1:2:nc", "f32"),
            ],
        ),
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devI",
        "devI.b",
        "true",
        Duration::from_secs(8),
    )
    .await
    .expect("iec104 应先出数");
    let gap = measure("iec104").await;
    env.stop().await;
    assert_not_blocking(gap, "iec104");
}

/// 101：PTY 对 + 真实从站；插件自管 Sans-IO 循环，读超时/轮询都必须是 async。
#[cfg(all(feature = "iec101", unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn iec101_does_not_block_worker() {
    if !common::require_fresh_simulator() {
        return;
    }
    let rest = IEC101_REST;
    let Some(pty) = common::spawn_pty_pair("nonblock-101") else {
        return;
    };
    let cfg = format!(
        r#"
rest: {{ bind: "127.0.0.1:{rest}" }}
modbus: {{ bind: "off" }}
opcua: {{ endpoint: "off" }}
iec104: {{ bind: "off" }}
iec101:
  serial: "{}"
  baud: 9600
  parity: even
  link_addr: 1
  ca: 1
  push_ms: 100
update_ms: 100
points:
  - name: temp
    data_type: u16
    iec101: {{ ioa: 1 }}
    source: {{ constant: {{ value: 4660 }} }}
"#,
        pty.slave.display()
    );
    let Some(_sim) = common::spawn_simulator("nonblock-101", &cfg, rest).await else {
        return;
    };
    let env = start_plugin(
        "nb-101",
        "iec101Client",
        json!({
            "serial": pty.master.display().to_string(),
            "baud": 9600,
            "parity": "even",
            "link_addr": 1,
            "ca": 1,
            "cot_width": 2,
            "ca_width": 1,
            "ioa_width": 3,
            "response_timeout_ms": 1000,
            "poll_interval_ms": 100,
            "gi_on_start": true,
        }),
        device("devC", vec![child("temp", "iec101:1:1:nc", "f32")]),
    )
    .await;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if common::rtdata_f64(&env.client, "devC", "temp").await == Some(4660.0) {
            break;
        }
        assert!(Instant::now() < deadline, "101 应先出数");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let gap = measure("iec101").await;
    env.stop().await;
    assert_not_blocking(gap, "iec101");
}

/// PMU：100 fps 数据流下，管理口/数据口读取与帧解码都不得阻塞 worker。
#[cfg(feature = "pmu")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn pmu_does_not_block_worker() {
    if !common::require_fresh_simulator() {
        return;
    }
    let (mgmt, rest) = PMU;
    let cfg = format!(
        r#"
rest: {{ bind: "127.0.0.1:{rest}" }}
modbus: {{ bind: "off" }}
opcua: {{ endpoint: "off" }}
iec104: {{ bind: "off" }}
pmu:
  bind: "127.0.0.1:{mgmt}"
  idcode: "SIMPMU1"
  stn: "SIM-STN"
  data_rate_fps: 100
  phasors:
    - {{ name: Ua, re: ua_re, im: ua_im }}
update_ms: 100
points:
  - {{ name: ua_re, data_type: f32, source: {{ constant: {{ value: 220 }} }} }}
  - {{ name: ua_im, data_type: f32, source: {{ constant: {{ value: 5 }} }} }}
"#
    );
    let Some(_sim) = common::spawn_simulator("nonblock-pmu", &cfg, rest).await else {
        return;
    };
    let env = start_plugin(
        "nb-pmu",
        "pmuClient",
        json!({
            "endpoint": format!("127.0.0.1:{mgmt}"),
            "idcode": "SIMPMU1",
            "unit_scaling": "none",
            "reconnect_secs": 1,
        }),
        device("devP", vec![child("ua_re", "pmu:phasor:Ua:re", "f32")]),
    )
    .await;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if common::rtdata_f64(&env.client, "devP", "ua_re").await == Some(220.0) {
            break;
        }
        assert!(Instant::now() < deadline, "pmu 应先出数");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let gap = measure("pmu").await;
    env.stop().await;
    assert_not_blocking(gap, "pmu");
}

/// S7 PPI：从站不响应时，串口/TCP 读与超时等待都不得阻塞 worker。
#[cfg(feature = "s7ppi")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn s7ppi_does_not_block_worker() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind silent peer");
    let addr = listener.local_addr().expect("local addr");
    let _hold = tokio::spawn(async move {
        let mut conns = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            conns.push(stream);
        }
    });
    let env = start_plugin(
        "nb-s7ppi",
        "s7ppiClient",
        json!({
            "serial": format!("tcp://{addr}"),
            "period": 1,
            "timeout_ms": 200,
            "retries": 1,
        }),
        device("devP", vec![child("ai", "AIW0", "i16")]),
    )
    .await;
    let gap = measure("s7ppi").await;
    assert!(
        common::rtdata_f64(&env.client, "devP", "ai")
            .await
            .is_none(),
        "沉默从站不应产出数据"
    );
    env.stop().await;
    assert_not_blocking(gap, "s7ppi");
}

/// DL/T 645：TCP 对端沉默时，读等待与超时都必须是 async，不能阻塞 worker。
#[cfg(feature = "dlt645")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn dlt645_does_not_block_worker() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind silent peer");
    let addr = listener.local_addr().expect("local addr");
    let _hold = tokio::spawn(async move {
        let mut conns = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            conns.push(stream);
        }
    });
    let env = start_plugin(
        "nb-dlt645",
        "dlt645Client",
        json!({
            "transport": "tcp",
            "endpoint": format!("127.0.0.1:{}", addr.port()),
            "station": "111111111111",
            "period": 1,
            "timeout_ms": 200,
        }),
        device("devM", vec![child("voltage", "02010100:f32", "f32")]),
    )
    .await;
    let gap = measure("dlt645").await;
    assert!(
        common::rtdata_f64(&env.client, "devM", "voltage")
            .await
            .is_none(),
        "沉默从站不应产出数据"
    );
    env.stop().await;
    assert_not_blocking(gap, "dlt645");
}
