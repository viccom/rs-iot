#![cfg(feature = "iec104")]
//! iec104Client 端到端：对 **`../simulator` 真实 IEC 60870-5-104 从站**跑生命周期、
//! 监视方向解码与**命令方向矩阵**（正向确认 / `nc` 设定值 / 只读拒绝 / 类型错配 /
//! 未映射 IOA），对端从站已实现命令执行（`access: read_write`）。
//!
//! T10 先覆盖 L-2：`stop_receiving()` 后库回调必须停止（库无 Drop，直接 drop 会让
//! 接收任务继续回调）。

mod common;

use async_trait::async_trait;
use common::test_data_dir;
use iec104::asdu::Asdu;
use iec104::client::{Client, ClientCallback};
use iec104::config::{ClientConfig, ProtocolConfig};
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, ChildSpec, CtlMessage, DeviceSpec, HostKind, Hwid, InstConfig, InstId, PluginName,
    Sample,
};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// T10 用端口：IEC104 24104 / REST 24105。
const PORTS: (u16, u16) = (24104, 24105);
/// T11 用端口：GI / 写 / 重关联。
const GI: (u16, u16) = (24120, 24122);
const WRITE: (u16, u16) = (24121, 24123);
const REASSOC: (u16, u16) = (24124, 24126);
const STOP_WRITE: (u16, u16) = (24129, 24130);
/// 命令矩阵专用（从站执行控制方向）。
const CMD_MATRIX: (u16, u16) = (24140, 24141);
/// select-before-execute 两段下发专用。
const CMD_SBO: (u16, u16) = (24142, 24143);

fn sim_config(port: u16, rest: u16) -> String {
    format!(
        r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
rest:
  bind: "127.0.0.1:{rest}"
update_ms: 100
points:
  - name: p_bool
    data_type: bool
    iec104: {{ioa: 1}}
    source: {{step: {{values: [true, false], hold_s: 1}}}}
  - name: p_f32
    data_type: f32
    iec104: {{ioa: 2}}
    source: {{sine: {{amplitude: 1.0, period_s: 2.0, offset: 10.0}}}}
  - name: p_u16
    data_type: u16
    iec104: {{ioa: 3}}
    source: {{constant: {{value: 42}}}}
iec104:
  bind: "127.0.0.1:{port}"
  default_ca: 1
  push_ms: 100
"#
    )
}

#[derive(Clone)]
struct CountBridge {
    hits: Arc<AtomicU64>,
    started: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

impl CountBridge {
    fn new() -> Self {
        Self {
            hits: Arc::new(AtomicU64::new(0)),
            started: Arc::new(AtomicBool::new(false)),
            stopped: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[async_trait]
impl ClientCallback for CountBridge {
    async fn on_new_objects(&self, _asdu: Asdu) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    async fn on_connection_started(&self) {
        self.started.store(true, Ordering::Relaxed);
        self.stopped.store(false, Ordering::Relaxed);
    }

    async fn on_connection_stopped(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.started.store(false, Ordering::Relaxed);
    }
}

async fn wait_flag(flag: &AtomicBool, timeout: Duration, what: &str) {
    let deadline = Instant::now() + timeout;
    while !flag.load(Ordering::Relaxed) {
        if Instant::now() > deadline {
            panic!("{what} 未在 {timeout:?} 内发生");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_leaves_no_lingering_callbacks() {
    let (port, rest) = PORTS;
    let Some(_sim) = common::spawn_simulator("iec104-stop", &sim_config(port, rest), rest).await
    else {
        return;
    };

    let bridge = CountBridge::new();
    let client_cfg = ClientConfig {
        address: "127.0.0.1".into(),
        port,
        protocol: ProtocolConfig {
            originator_address: 0,
            ..Default::default()
        },
        tls: None,
    };
    let mut client = Client::new(client_cfg, bridge.clone());
    client.connect().await.expect("connect");
    client.start_receiving().await.expect("start_receiving");
    wait_flag(
        &bridge.started,
        Duration::from_secs(5),
        "connection started",
    )
    .await;

    tokio::time::sleep(Duration::from_millis(1500)).await;
    let before = bridge.hits.load(Ordering::Relaxed);
    assert!(before > 0, "连接后应有自发/周期上送回调，实际 {before}");

    let t0 = Instant::now();
    tokio::time::timeout(Duration::from_secs(2), client.stop_receiving())
        .await
        .expect("stop_receiving 必须 2s 内返回")
        .expect("stop_receiving");
    let stop_took = t0.elapsed();
    wait_flag(
        &bridge.stopped,
        Duration::from_secs(2),
        "connection stopped",
    )
    .await;
    // stop 生效前可能有 1 帧已在接收循环内处理（in-flight），等它落地后再断增长。
    tokio::time::sleep(Duration::from_millis(300)).await;
    let settled = bridge.hits.load(Ordering::Relaxed);
    assert!(
        settled.saturating_sub(before) <= 2,
        "stop 期间回调增长 {} 次，超过在途帧预期（before={before}, settled={settled}）",
        settled.saturating_sub(before)
    );
    drop(client);

    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        bridge.hits.load(Ordering::Relaxed),
        settled,
        "stop 稳定后不得再有回调（库无 Drop，必须显式 stop_receiving 并等 stopped）"
    );
    assert!(
        stop_took < Duration::from_secs(3),
        "停机耗时 {stop_took:?}，超过框架 3s 上限"
    );
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    inst: String,
}

fn device() -> DeviceSpec {
    DeviceSpec {
        label: "station".into(),
        value: "devI".into(),
        children: vec![
            ChildSpec {
                label: "b".into(),
                value: "iec104:1:1:sp".into(),
                r#type: "bool".into(),
                props: None,
            },
            ChildSpec {
                label: "f".into(),
                value: "iec104:1:2:nc".into(),
                r#type: "f32".into(),
                props: None,
            },
            ChildSpec {
                label: "u".into(),
                value: "iec104:1:3:nc".into(),
                r#type: "f32".into(),
                props: None,
            },
        ],
        slave_id: None,
    }
}

async fn setup(inst_id: &str, port: u16) -> Env {
    setup_full(inst_id, port, vec![], json!({})).await
}

/// `extra_points` 追加到设备点表；`extra_cfg` 覆盖 `app_config`（命令矩阵用例
/// 用它关掉 `gi_on_start`，让初始快照只来自命令响应，不与 GI 数据混淆）。
async fn setup_full(
    inst_id: &str,
    port: u16,
    extra_points: Vec<ChildSpec>,
    extra_cfg: serde_json::Value,
) -> Env {
    let data_dir = test_data_dir(&format!("iec104-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let mut dev = device();
    dev.children.extend(extra_points);
    let bindings =
        common::register_devices_as_models(&client, inst_id, "iec104Client", vec![dev]).await;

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

    let mut app_config = json!({
        "endpoint": format!("127.0.0.1:{port}"),
        "ca": 1,
        "originator_address": 0,
        "t0": 1,
        "t1": 3,
        "t2": 2,
        "t3": 10,
        "timeout_ms": 2000,
        "gi_on_start": true,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), extra_cfg.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it iec104".into(),
        app_code: PluginName::new("iec104Client"),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start iec104");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
        inst: inst_id.to_string(),
    }
}

async fn teardown(env: Env) {
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

async fn write_and_ack(env: &Env, devid: &str, data: serde_json::Value) -> Result<(), String> {
    let req_id = format!(
        "{}-{}",
        env.inst,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let rx = env.mgr.begin_write_ack(&req_id);
    let sent = env.mgr.send_ctl(
        &env.inst,
        CtlMessage {
            instance: InstId::new(env.inst.clone()),
            devid: devid.to_string(),
            cmd: "write".into(),
            data: data.to_string(),
            request_id: Some(req_id.clone()),
        },
    );
    assert!(sent, "send_ctl 应找到运行中的实例 {}", env.inst);
    match tokio::time::timeout(Duration::from_secs(6), rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => panic!("写回执槽被取消: {e}"),
        Err(_) => panic!("6s 内未收到写回执"),
    }
}

async fn wait_rtdata_f64(env: &Env, tag: &str, pred: impl Fn(f64) -> bool) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(v) = common::rtdata_f64(&env.client, "devI", tag).await {
            if pred(v) {
                return v;
            }
        }
        if Instant::now() > deadline {
            panic!(
                "rtdata devI.{tag} 未在期限内满足条件（最后值 {:?}）",
                common::rtdata_f64(&env.client, "devI", tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_gi_and_spontaneous_to_rtdata() {
    let (port, rest) = GI;
    let Some(_sim) = common::spawn_simulator("iec104-gi", &sim_config(port, rest), rest).await
    else {
        return;
    };
    let env = setup("igi", port).await;

    wait_rtdata_f64(&env, "u", |v| v == 42.0).await;
    let first = wait_rtdata_f64(&env, "f", |v| (9.0..=11.0).contains(&v)).await;
    assert!(
        common::rtdata_bool(&env.client, "devI", "b")
            .await
            .is_some(),
        "bool 点应落 rtdata"
    );

    // 自发上送：正弦点值必须继续变化（不是只拿总召快照）。
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let now = common::rtdata_f64(&env.client, "devI", "f").await;
        if now.is_some_and(|v| (v - first).abs() > 1e-4) {
            break;
        }
        if Instant::now() > deadline {
            panic!("5s 内 f 点未变化（first={first}, now={now:?}）");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_write_negative_confirmation_yields_err() {
    let (port, rest) = WRITE;
    let Some(_sim) = common::spawn_simulator("iec104-wr", &sim_config(port, rest), rest).await
    else {
        return;
    };
    let env = setup("iwr", port).await;
    wait_rtdata_f64(&env, "u", |v| v == 42.0).await;

    let before = common::rtdata_ts(&env.client, "devI", "f").await;
    let err = write_and_ack(&env, "devI", json!({"tag": "b", "value": true}))
        .await
        .expect_err("simulator 只回负确认，写必须回执 Err");
    assert!(
        err.contains("负确认") && err.contains("IOA 1"),
        "错误文本应含负确认与 IOA，实际: {err}"
    );

    // 负确认是业务失败，不得重连/停采：f 点时间戳继续前进。
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let now = common::rtdata_ts(&env.client, "devI", "f").await;
        if now.is_some() && now != before {
            break;
        }
        if Instant::now() > deadline {
            panic!("负确认后采集停摆（before={before:?}, now={now:?}）");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_reconnects_and_resyncs_by_gi() {
    let (port, rest) = REASSOC;
    let Some(mut sim) = common::spawn_simulator("iec104-rc", &sim_config(port, rest), rest).await
    else {
        return;
    };
    let env = setup("irc", port).await;
    wait_rtdata_f64(&env, "u", |v| v == 42.0).await;

    sim.kill();
    tokio::time::sleep(Duration::from_millis(2000)).await;
    let Some(_sim2) = common::spawn_simulator("iec104-rc2", &sim_config(port, rest), rest).await
    else {
        panic!("重启用例必须有对端");
    };
    let before = common::rtdata_ts(&env.client, "devI", "u").await;
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let now = common::rtdata_ts(&env.client, "devI", "u").await;
        if now.is_some() && now != before {
            break;
        }
        if Instant::now() > deadline {
            panic!("重连+总召后 25s 内 rtdata 时间戳未前进（before={before:?}, now={now:?}）");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    teardown(env).await;
}

/// R1 正向证据：恢复序列「停 → 等 stopped → 重启 → 等 started」后回调必须恢复。
///
/// 用真实 simulator 从站 + 库 `Client` 驱动**与插件 `restart_receiving` 完全相同的调用序列**
/// （`restart_receiving` 是 crate 私有，集成测试无法直接调用；序列逐字一致）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_recovers_after_receive_stop() {
    let (port, rest) = PORTS;
    let Some(_sim) = common::spawn_simulator("iec104-recover", &sim_config(port, rest), rest).await
    else {
        return;
    };
    let bridge = CountBridge::new();
    let mut client = Client::new(
        ClientConfig {
            address: "127.0.0.1".into(),
            port,
            protocol: ProtocolConfig {
                originator_address: 0,
                ..Default::default()
            },
            tls: None,
        },
        bridge.clone(),
    );
    client.connect().await.expect("connect");
    client.start_receiving().await.expect("start");
    wait_flag(&bridge.started, Duration::from_secs(5), "started").await;
    tokio::time::sleep(Duration::from_millis(800)).await;

    // 前置事实：只 stop 不 start ⇒ 停收（这正是 R1 的缺陷形态）。
    client.stop_receiving().await.expect("stop");
    wait_flag(&bridge.stopped, Duration::from_secs(2), "stopped").await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let stalled = bridge.hits.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(
        bridge.hits.load(Ordering::Relaxed),
        stalled,
        "前置事实不成立：只 stop 时未停收，本测试无意义"
    );

    // 恢复序列（与插件 restart_receiving 逐字一致）。
    client.start_receiving().await.expect("restart");
    wait_flag(&bridge.started, Duration::from_secs(5), "re-started").await;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if bridge.hits.load(Ordering::Relaxed) > stalled {
            break;
        }
        assert!(Instant::now() < deadline, "恢复后 5s 内未再收到任何回调");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    client.stop_receiving().await.expect("final stop");
    wait_flag(&bridge.stopped, Duration::from_secs(2), "final stopped").await;
}

/// R4/R5 + 审查盲区：六类入站点全部经 simulator 真对端验证解码值。
///
/// 此前 e2e 只覆盖 sp/nc；`na/nb/dp/st` 零覆盖，归一化口径（/32767）错了也测不到。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_all_monitored_types_decode_correctly() {
    let (port, _rest) = (24127, 24128);
    let cfg = r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
rest:
  bind: "127.0.0.1:24128"
update_ms: 100
points:
  - name: t_sp
    data_type: bool
    iec104: {ioa: 11, asdu_type: m_sp_na_1}
    source: {constant: {value: 1}}
  - name: t_dp
    data_type: u16
    iec104: {ioa: 12, asdu_type: m_dp_na_1}
    source: {constant: {value: 2}}
  - name: t_st
    data_type: i16
    iec104: {ioa: 13, asdu_type: m_st_na_1}
    source: {constant: {value: -7}}
  - name: t_na
    data_type: f32
    iec104: {ioa: 14, asdu_type: m_me_na_1}
    source: {constant: {value: 0.5}}
  - name: t_nb
    data_type: i16
    iec104: {ioa: 15, asdu_type: m_me_nb_1}
    source: {constant: {value: -1234}}
  - name: t_nc
    data_type: f32
    iec104: {ioa: 16, asdu_type: m_me_nc_1}
    source: {constant: {value: 1.5}}
iec104:
  bind: "127.0.0.1:24127"
  default_ca: 1
  push_ms: 100
"#
    .to_string();
    let Some(_sim) = common::spawn_simulator("iec104-types", &cfg, port).await else {
        return;
    };

    let data_dir = test_data_dir("iec104-types");
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let child = |label: &str, addr: &str, ty: &str| ChildSpec {
        label: label.into(),
        value: addr.into(),
        r#type: ty.into(),
        props: None,
    };
    let bindings = common::register_devices_as_models(
        &client,
        "itypes",
        "iec104Client",
        vec![DeviceSpec {
            label: "station".into(),
            value: "devT".into(),
            children: vec![
                child("sp", "iec104:1:11:sp", "bool"),
                child("dp", "iec104:1:12:dp", "u16"),
                child("st", "iec104:1:13:st", "i16"),
                child("na", "iec104:1:14:na", "f32"),
                child("nb", "iec104:1:15:nb", "i16"),
                child("nc", "iec104:1:16:nc", "f32"),
            ],
            slave_id: None,
        }],
    )
    .await;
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
    mgr.start_source(InstConfig {
        inst_id: "itypes".into(),
        inst_name: "it types".into(),
        app_code: PluginName::new("iec104Client"),
        app_type: AppType::South,
        auto_start: true,
        app_config: json!({
            "endpoint": "127.0.0.1:24127", "ca": 1, "originator_address": 0,
            "t0": 1, "t1": 3, "t2": 2, "t3": 10, "gi_on_start": true,
        }),
        devices: bindings,
        host_kind: HostKind::Builtin,
    })
    .await
    .expect("start");

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let mut ready = true;
        for tag in ["sp", "dp", "st", "na", "nb", "nc"] {
            if common::rtdata_value(&client, "devT", tag).await.is_none() {
                ready = false;
                break;
            }
        }
        if ready {
            break;
        }
        assert!(Instant::now() < deadline, "六类点未在 8s 内全部落 rtdata");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert_eq!(common::rtdata_bool(&client, "devT", "sp").await, Some(true));
    // DPI 线值 2 = On。
    assert_eq!(common::rtdata_f64(&client, "devT", "dp").await, Some(2.0));
    assert_eq!(common::rtdata_f64(&client, "devT", "st").await, Some(-7.0));
    // 归一化：simulator 编码 nva = round(0.5×32767)=16384。
    // 正确口径 /32767 → 0.5000153；错误口径 /32768 → 0.5000000，差 1.5e-5。
    // 容差必须小于该差，否则本断言对 R5 无判别力（曾用 1e-4 导致假绿）。
    let na = common::rtdata_f64(&client, "devT", "na").await.unwrap();
    let expect = 16384.0 / 32767.0;
    assert!(
        (na - expect).abs() < 1e-6,
        "na 归一化口径错误: {na}（/32767 应为 {expect}；/32768 会得到 0.5）"
    );
    assert!(
        (na - 0.5).abs() > 1e-6,
        "na 落在 /32768 的值上，说明仍在用错误口径: {na}"
    );
    assert_eq!(
        common::rtdata_f64(&client, "devT", "nb").await,
        Some(-1234.0)
    );
    assert_eq!(common::rtdata_f64(&client, "devT", "nc").await, Some(1.5));

    ctx.shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
}

/// 命令方向矩阵：正向确认 + `sp` 单点 / `dp` 双点 / `nc` 设定值 + 只读拒绝 +
/// 跨类型错配 + 未映射 IOA + 不可命令 DPI 的本地拒绝。
///
/// 对端是**已实现命令执行**的 simulator 104 从站（点表 `access: read_write`），
/// 因此这里同时证到两件事：
/// - **确认方向**：可写点回 7（正确认）→ 插件回执 Ok；只读/错配/未映射回 7|NEG
///   → 插件回执业务失败且不拆链路；DPI 0/3 这类**监视态**在插件本地就被拒绝，
///   根本不下发；
/// - **生效方向**：写成功后从站的自发上送（COT=3）必须把新值推回 rtdata，
///   被拒绝的命令必须**不**改变现值。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_command_matrix_positive_negative_and_effect() {
    let (port, rest) = CMD_MATRIX;
    let cfg = format!(
        r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
rest:
  bind: "127.0.0.1:{rest}"
update_ms: 100
points:
  - name: cmd_bool
    data_type: bool
    iec104: {{ioa: 11, access: read_write}}
  - name: cmd_set
    data_type: f32
    iec104: {{ioa: 12, access: read_write}}
  - name: ro_bool
    data_type: bool
    source: {{constant: {{value: 1}}}}
    iec104: {{ioa: 13}}
  - name: mismatch
    data_type: bool
    iec104: {{ioa: 14, access: read_write}}
  - name: cmd_dp
    data_type: u16
    iec104: {{ioa: 15, asdu_type: m_dp_na_1, access: read_write}}
  - name: cmd_st
    data_type: i16
    iec104: {{ioa: 21, asdu_type: m_st_na_1, access: read_write}}
  - name: cmd_bo
    data_type: u32
    iec104: {{ioa: 22, asdu_type: m_bo_na_1, access: read_write}}
  - name: cmd_na
    data_type: f32
    iec104: {{ioa: 23, asdu_type: m_me_na_1, access: read_write}}
  - name: cmd_nb
    data_type: i16
    iec104: {{ioa: 24, asdu_type: m_me_nb_1, access: read_write}}
  - name: unused
    data_type: f32
    source: {{constant: {{value: 9}}}}
iec104:
  bind: "127.0.0.1:{port}"
  default_ca: 1
  push_ms: 100
"#
    );
    let Some(_sim) = common::spawn_simulator("iec104-cmdmatrix", &cfg, rest).await else {
        return;
    };
    let child = |label: &str, addr: &str, ty: &str| ChildSpec {
        label: label.into(),
        value: addr.into(),
        r#type: ty.into(),
        props: None,
    };
    let env = setup_full(
        "icmd",
        port,
        vec![
            child("sw", "iec104:1:11:sp", "bool"),
            child("set", "iec104:1:12:nc", "f32"),
            child("rob", "iec104:1:13:sp", "bool"),
            // 对端 ioa 14 是 bool（监视方向 TI 1）；插件按 nc 发 C_SE_NC_1 ⇒ 类型错配。
            child("mis", "iec104:1:14:nc", "f32"),
            // 双点命令目标：对端以 m_dp_na_1（TI 3）暴露，值即 DPI。
            child("dp", "iec104:1:15:dp", "u16"),
            child("st", "iec104:1:21:st", "i16"),
            child("bo", "iec104:1:22:bo", "u32"),
            // 同一 IOA 12 在对端是 f32；插件这边按 bo 形状发 C_BO_NA_1，
            // 只有对端能判「位串不许驱动浮点对象」。
            child("bomis", "iec104:1:12:bo", "u32"),
            child("na", "iec104:1:23:na", "f32"),
            child("nb", "iec104:1:24:nb", "i16"),
            // 同一 IOA 上故意再配一个**单点形状**的点：插件按 (ca,ioa,kind) 解析
            // 得到 Sp ⇒ 发 C_SC_NA_1 打向对端的双点对象 ⇒ 只有对端能判它类型错配。
            child("dpsp", "iec104:1:15:sp", "bool"),
            // 对端未映射该 IOA ⇒ 未知对象，必须负确认。
            child("un", "iec104:1:999:sp", "bool"),
        ],
        json!({}),
    )
    .await;

    // 基线：无源可写点初值 0；只读 bool 常量 true。
    wait_rtdata_bool(&env, "sw", false).await;
    wait_rtdata_bool(&env, "rob", true).await;
    // 双点基线：DPI 0 = 不确定（初值 0 落在监视态，不是 1/2）。
    wait_rtdata_f64_eq(&env, "dp", 0.0).await;

    // -- 1) 正向确认：单点命令 ON / OFF，写后新值必须被推回 --------------------
    for (want_cmd, want_rt) in [(true, true), (false, false)] {
        write_and_ack(&env, "devI", json!({"tag": "sw", "value": want_cmd}))
            .await
            .unwrap_or_else(|e| panic!("可写单点命令必须正确认，value={want_cmd}: {e}"));
        wait_rtdata_bool(&env, "sw", want_rt).await;
    }

    // -- 2) 正向确认：nc 设定值（HMI tag 与原生 address 两种载荷）-------------
    write_and_ack(&env, "devI", json!({"tag": "set", "value": 12.5}))
        .await
        .expect("可写设定值必须正确认");
    wait_rtdata_f64_eq(&env, "set", 12.5).await;

    write_and_ack(
        &env,
        "devI",
        json!({"address": "iec104:1:12:nc", "value": -3.25}),
    )
    .await
    .expect("原生 address 设定值必须正确认");
    wait_rtdata_f64_eq(&env, "set", -3.25).await;

    // -- 2b) 正向确认：dp 双点命令（C_DC_NA_1 → m_dp_na_1，值即 DPI）---------
    // 写 2 = 合(On)，对端必须以 DPI=2 推回；写 1 = 分(Off) 必须以 DPI=1 推回。
    // 这条同时钉住插件的 DCS 拼写：误把 on 编成 1 会让「合」变成「分」，
    // 对端仍回正确认（形状合法），只有回读值能暴露。
    write_and_ack(&env, "devI", json!({"tag": "dp", "value": 2}))
        .await
        .expect("双点命令 2=合 必须正确认");
    wait_rtdata_f64_eq(&env, "dp", 2.0).await;

    write_and_ack(&env, "devI", json!({"tag": "dp", "value": 1}))
        .await
        .expect("双点命令 1=分 必须正确认");
    wait_rtdata_f64_eq(&env, "dp", 1.0).await;

    // HMI 开关习惯发 bool，也必须能命令双点。
    write_and_ack(&env, "devI", json!({"tag": "dp", "value": true}))
        .await
        .expect("bool 载荷必须能命令双点");
    wait_rtdata_f64_eq(&env, "dp", 2.0).await;

    // 不可命令的监视态（0=不确定 / 3=无效）：插件本地拒绝，**不**下发命令。
    for bad in [0, 3] {
        let err = write_and_ack(&env, "devI", json!({"tag": "dp", "value": bad}))
            .await
            .expect_err(&format!("{bad} 是监视态，不得作为双点命令下发"));
        assert!(
            err.contains("只接受 1=分 / 2=合"),
            "拒绝理由必须说明 DPI 口径，实际: {err}"
        );
    }
    // 本地拒绝不得改变对端现值（仍是上一步的 2=合）。
    assert_eq!(
        common::rtdata_f64(&env.client, "devI", "dp").await,
        Some(2.0),
        "被本地拒绝的命令不得产生任何下发效果"
    );

    // 跨形状错配：把同一个双点 IOA 按**单点形状**（sp）命令 ⇒ 命令确实下发到对端，
    // 由对端判类型错配并负确认（插件本地无从分辨，必须由真对端来证）。
    let err = write_and_ack(&env, "devI", json!({"tag": "dpsp", "value": true}))
        .await
        .expect_err("单点命令不得驱动双点 IOA");
    assert!(
        err.contains("负确认"),
        "跨形状命令必须是负确认，实际: {err}"
    );
    wait_rtdata_f64_eq(&env, "dp", 2.0).await;
    assert_eq!(
        common::rtdata_bool(&env.client, "devI", "dpsp").await,
        None,
        "对端的双点上报（TI 3）不得落到单点形状（TI 1）的点上"
    );

    // -- 2c) 步调节 st：写值是**方向**（2=增/1=减），不是位置 ------------------
    write_and_ack(&env, "devI", json!({"tag": "st", "value": 2}))
        .await
        .expect("步调节 2=增 必须正确认");
    wait_rtdata_f64_eq(&env, "st", 1.0).await;

    write_and_ack(&env, "devI", json!({"tag": "st", "value": 1}))
        .await
        .expect("步调节 1=减 必须正确认");
    wait_rtdata_f64_eq(&env, "st", 0.0).await;

    write_and_ack(&env, "devI", json!({"tag": "st", "value": true}))
        .await
        .expect("bool 载荷必须能作步调节方向");
    wait_rtdata_f64_eq(&env, "st", 1.0).await;

    // 0/3 是监视态，不是方向：本地拒绝，不产生任何下发。
    for bad in [0, 3] {
        let err = write_and_ack(&env, "devI", json!({"tag": "st", "value": bad}))
            .await
            .expect_err("步调节只接受 1=减 / 2=增");
        assert!(
            err.contains("1=减 / 2=增"),
            "拒绝理由必须说明方向口径，实际: {err}"
        );
    }
    assert_eq!(
        common::rtdata_f64(&env.client, "devI", "st").await,
        Some(1.0),
        "被本地拒绝的步调节不得改变位置"
    );

    // -- 2d) 归一化 na：工程值 ×32767 → 线上 NVA → 读回同一 NVA --------------
    write_and_ack(&env, "devI", json!({"tag": "na", "value": 0.5}))
        .await
        .expect("归一化设定值必须正确认");
    let na = wait_rtdata_f64(&env, "na", |v| v > 0.49).await;
    let want_na = 16384.0 / 32767.0;
    assert!(
        (na - want_na).abs() < 1e-9,
        "NVA 往返必须是 16384/32767，实际 {na}"
    );
    let err = write_and_ack(&env, "devI", json!({"tag": "na", "value": 1.5}))
        .await
        .expect_err("归一化超范围必须本地拒绝");
    assert!(err.contains("超出归一化范围"), "实际: {err}");

    // -- 2e) 标度化 nb：i16 整数原样往返 ------------------------------------
    write_and_ack(&env, "devI", json!({"tag": "nb", "value": -1234}))
        .await
        .expect("标度化设定值必须正确认");
    wait_rtdata_f64_eq(&env, "nb", -1234.0).await;
    let err = write_and_ack(&env, "devI", json!({"tag": "nb", "value": 1.5}))
        .await
        .expect_err("标度化小数必须本地拒绝");
    assert!(err.contains("整数"), "实际: {err}");

    // -- 2f) 位串 bo：u32 原样往返，低字节 bit7 是数据不是 S/E ---------------
    write_and_ack(
        &env,
        "devI",
        json!({"tag": "bo", "value": 2_452_903_672u64}),
    )
    .await
    .expect("位串命令必须正确认");
    wait_rtdata_f64_eq(&env, "bo", 2_452_903_672.0).await;
    let err = write_and_ack(&env, "devI", json!({"tag": "bo", "value": -1}))
        .await
        .expect_err("位串负数必须本地拒绝");
    assert!(err.contains("无符号整数"), "实际: {err}");

    // 位串跨形状：同一 IOA 12 在对端是 f32（m_me_nc_1），按 bo 下发必须负确认。
    let err = write_and_ack(&env, "devI", json!({"tag": "bomis", "value": 1}))
        .await
        .expect_err("位串不得驱动浮点 IOA");
    assert!(err.contains("负确认"), "实际: {err}");

    // -- 3) 只读点：负确认 → 回执 Err，现值不变 ------------------------------
    let err = write_and_ack(&env, "devI", json!({"tag": "rob", "value": false}))
        .await
        .expect_err("只读点必须负确认");
    assert!(
        err.contains("负确认") && err.contains("IOA 13"),
        "错误文本应含负确认与 IOA，实际: {err}"
    );
    wait_rtdata_bool(&env, "rob", true).await;

    // -- 4) 类型错配：设定值打向单点 IOA → 负确认 ----------------------------
    let err = write_and_ack(&env, "devI", json!({"tag": "mis", "value": 1.5}))
        .await
        .expect_err("设定值不得驱动单点对象");
    assert!(err.contains("负确认"), "错配必须是负确认，实际: {err}");

    // -- 5) 未映射 IOA → 负确认 ---------------------------------------------
    let err = write_and_ack(&env, "devI", json!({"tag": "un", "value": true}))
        .await
        .expect_err("未映射 IOA 必须负确认");
    assert!(
        err.contains("负确认"),
        "未映射 IOA 必须是负确认，实际: {err}"
    );
    assert_eq!(
        common::rtdata_bool(&env.client, "devI", "un").await,
        None,
        "被拒绝且对端未映射的点不得凭空出数"
    );

    // 业务负确认不得拆链路：可写点仍能正常写入并被推回。
    write_and_ack(&env, "devI", json!({"tag": "sw", "value": true}))
        .await
        .expect("负确认之后链路必须仍然可用");
    wait_rtdata_bool(&env, "sw", true).await;

    teardown(env).await;
}

/// 轮询 rtdata 布尔值直到命中（总召/自发任一通道送达即可）。
async fn wait_rtdata_bool(env: &Env, tag: &str, want: bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if common::rtdata_bool(&env.client, "devI", tag).await == Some(want) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "rtdata devI.{tag} 未在 8s 内变为 {want}（最后值 {:?}）",
            common::rtdata_bool(&env.client, "devI", tag).await
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 轮询 rtdata 浮点值直到命中目标。
async fn wait_rtdata_f64_eq(env: &Env, tag: &str, want: f64) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if common::rtdata_f64(&env.client, "devI", tag).await == Some(want) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "rtdata devI.{tag} 未在 8s 内变为 {want}（最后值 {:?}）",
            common::rtdata_f64(&env.client, "devI", tag).await
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// SBO 两段下发：`select_before_operate=true` 时插件必须先 select
/// （对端只回 7 且不写值），再 execute（对端回 7 + 10 并写值）。
///
/// **判别力**在拒绝分支：只读点的 select 就已经被负确认，插件必须停在
/// select 阶段（错误文本带「select 阶段」）且**绝不**再发 execute。若把
/// 两段退回成一帧直接执行，错误文本会是对端的负确认而不是「select 阶段」——
/// 该断言实测对「跳过 select 半程」的变异敏感（见计划 §八 T15）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_select_before_operate_writes_in_two_halves() {
    let (port, rest) = CMD_SBO;
    let cfg = format!(
        r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
rest:
  bind: "127.0.0.1:{rest}"
update_ms: 100
points:
  - name: cmd_bool
    data_type: bool
    iec104: {{ioa: 21, access: read_write}}
  - name: ro_bool
    data_type: bool
    source: {{constant: {{value: 1}}}}
    iec104: {{ioa: 22}}
  - name: cmd_dp
    data_type: u16
    iec104: {{ioa: 23, asdu_type: m_dp_na_1, access: read_write}}
  - name: cmd_bo
    data_type: u32
    iec104: {{ioa: 25, asdu_type: m_bo_na_1, access: read_write}}
iec104:
  bind: "127.0.0.1:{port}"
  default_ca: 1
  push_ms: 100
"#
    );
    let Some(_sim) = common::spawn_simulator("iec104-sbo", &cfg, rest).await else {
        return;
    };
    let env = setup_full(
        "isbo",
        port,
        vec![
            ChildSpec {
                label: "sw".into(),
                value: "iec104:1:21:sp".into(),
                r#type: "bool".into(),
                props: None,
            },
            ChildSpec {
                label: "rob".into(),
                value: "iec104:1:22:sp".into(),
                r#type: "bool".into(),
                props: None,
            },
            ChildSpec {
                label: "dp".into(),
                value: "iec104:1:23:dp".into(),
                r#type: "u16".into(),
                props: None,
            },
            ChildSpec {
                label: "bo".into(),
                value: "iec104:1:25:bo".into(),
                r#type: "u32".into(),
                props: None,
            },
        ],
        json!({"select_before_operate": true}),
    )
    .await;
    wait_rtdata_bool(&env, "sw", false).await;
    wait_rtdata_bool(&env, "rob", true).await;
    wait_rtdata_f64_eq(&env, "dp", 0.0).await;

    write_and_ack(&env, "devI", json!({"tag": "sw", "value": true}))
        .await
        .expect("SBO 两段下发必须回执成功（select 与 execute 都拿到正向确认）");
    wait_rtdata_bool(&env, "sw", true).await;

    write_and_ack(&env, "devI", json!({"tag": "sw", "value": false}))
        .await
        .expect("SBO 反向两段也必须成功");
    wait_rtdata_bool(&env, "sw", false).await;

    // 拒绝分支：只读点在 select 半程就被负确认，插件必须止步于此。
    let err = write_and_ack(&env, "devI", json!({"tag": "rob", "value": false}))
        .await
        .expect_err("只读点的 select 必须被负确认");
    assert!(
        err.contains("select 阶段"),
        "SBO 开启时必须停在 select 半程，实际错误: {err}"
    );
    wait_rtdata_bool(&env, "rob", true).await;

    // select 失败后链路仍可用（不得被判成连接失效）。
    write_and_ack(&env, "devI", json!({"tag": "sw", "value": true}))
        .await
        .expect("select 被拒不得拆链路");
    wait_rtdata_bool(&env, "sw", true).await;

    // 双点命令同样走两段：SBO 的 select 半程对 dp 也必须先被正确认，
    // 且 select 本身不得写值（对端 select 只登记 (ioa, TI 46)）。
    write_and_ack(&env, "devI", json!({"tag": "dp", "value": 2}))
        .await
        .expect("双点 SBO 两段必须回执成功");
    wait_rtdata_f64_eq(&env, "dp", 2.0).await;

    // 位串命令线上没有 S/E 位：SBO 配置下必须明确拒绝（不退化成单帧直发）。
    let err = write_and_ack(&env, "devI", json!({"tag": "bo", "value": 1}))
        .await
        .expect_err("SBO 实例写位串必须被拒绝");
    assert!(
        err.contains("没有 S/E 位"),
        "拒绝理由必须说明位串无 S/E，实际: {err}"
    );
    assert_eq!(
        common::rtdata_f64(&env.client, "devI", "bo").await,
        Some(0.0),
        "被拒绝的位串写入不得产生效果"
    );

    teardown(env).await;
}

/// R8：写命令等确认时，停机不得被 io_timeout 拖住；必须中断并回执失败。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_stop_interrupts_blocked_write() {
    let (port, rest) = STOP_WRITE;
    let Some(sim) =
        common::spawn_simulator("iec104-stop-write", &sim_config(port, rest), rest).await
    else {
        return;
    };
    let env = setup("istopwrite", port).await;
    wait_rtdata_f64(&env, "u", |v| v == 42.0).await;

    sim.pause();
    let req_id = format!("istopwrite-{}", std::process::id());
    let rx = env.mgr.begin_write_ack(&req_id);
    assert!(
        env.mgr.send_ctl(
            "istopwrite",
            CtlMessage {
                instance: InstId::new("istopwrite".to_string()),
                devid: "devI".to_string(),
                cmd: "write".into(),
                data: json!({"tag": "b", "value": true}).to_string(),
                request_id: Some(req_id),
            },
        ),
        "send_ctl 应命中运行中的实例"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;

    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(3), env.mgr.stop("istopwrite"))
        .await
        .expect("停机必须在 3s 内返回（库自身 stop_receiving 预算 2s，不得再叠加写等待）")
        .expect("stop 应成功");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "停机耗时 {:?}",
        started.elapsed()
    );
    let ack = tokio::time::timeout(Duration::from_secs(2), rx)
        .await
        .expect("停机后写回执槽必须被回报")
        .expect("写回执槽被取消");
    let err = ack.expect_err("停机中断的写命令必须回执 Err");
    assert!(
        err.contains("实例停止"),
        "回执必须来自停机中断（而不是写确认超时），实际: {err}"
    );
    sim.resume();
    teardown(env).await;
}
