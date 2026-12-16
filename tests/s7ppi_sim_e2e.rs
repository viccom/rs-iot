#![cfg(all(feature = "s7ppi", unix))]
//! s7ppiClient 对 **simulator-v2 的 `s7ppi` 从站** 的插件级互通 e2e（ADR §5 强触发
//! 条件的插件级验证）。
//!
//! 形态与 `iec101_client_sim_e2e.rs` 一致：socat PTY 对一端给 simulator-v2 从站，
//! 另一端给 rs-iot 插件；插件读 AI/AQ/V/SM/M/C/T/I 各区的值并写回 RW 点位，经
//! 写后回读校验与 rtdata 确认。
//!
//! 夹具：`SIMULATOR_V2_BIN` → `../simulator-v2/target/release/simulator` →
//! `../simulator-v2/target/debug/simulator`。二进制必须带 `s7-ppi` feature 构建；
//! 缺失/不支持时按 `common::skip_or_fail` 规则 SKIP（`RS_IOT_REQUIRE_TEST_FIXTURE=1`
//! 时判红）。

mod common;

use common::test_data_dir;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, ChildSpec, CtlMessage, DeviceSpec, HostKind, Hwid, InstConfig, InstId, PluginName,
    Sample,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

fn simulator_v2_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SIMULATOR_V2_BIN") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
        common::skip_or_fail(format!("SIMULATOR_V2_BIN={p:?} 不存在"));
        return None;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../simulator-v2");
    for rel in ["target/release/simulator", "target/debug/simulator"] {
        let p = root.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    common::skip_or_fail(format!(
        "simulator-v2 二进制不存在（{root:?}）；先 cd ../simulator-v2 && cargo build -j 2 --features s7-ppi"
    ));
    None
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    l.local_addr().expect("local addr").port()
}

struct SimV2Guard {
    child: Child,
    dir: PathBuf,
}

impl Drop for SimV2Guard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn plant_yaml(slave: &Path, rest_port: u16) -> String {
    format!(
        r#"version: 1
plant: {{ id: s7ppi-plugin-e2e }}
simulation: {{ tick_ms: 50, clock: real }}
rest: {{ enabled: true, bind: "127.0.0.1:{rest_port}" }}
device_types:
  bench:
    variables:
      - {{ id: ai0, type: i16, kind: measurement, access: R, owner: source, default: 1000,
          source: {{ constant: {{ value: 1000 }} }} }}
      - {{ id: ai1, type: i16, kind: measurement, access: R, owner: source, default: -2000,
          source: {{ constant: {{ value: -2000 }} }} }}
      - {{ id: aq0, type: u16, kind: control, access: RW, owner: client, default: 512 }}
      - {{ id: word, type: u16, kind: control, access: RW, owner: client, default: 7 }}
      - {{ id: real, type: f32, kind: control, access: RW, owner: client, default: 1.5 }}
      - {{ id: flag, type: bool, kind: control, access: RW, owner: client, default: true }}
      - {{ id: marker, type: u16, kind: control, access: RW, owner: client, default: 11 }}
      - {{ id: counter, type: u16, kind: measurement, access: R, owner: source, default: 42,
          source: {{ constant: {{ value: 42 }} }} }}
      - {{ id: timer, type: u16, kind: measurement, access: R, owner: source, default: 77,
          source: {{ constant: {{ value: 77 }} }} }}
      - {{ id: input, type: bool, kind: status, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }} }}
devices:
  - {{ id: devP, type: bench }}
drivers:
  ppi_1:
    protocol: s7ppi
    bind: "{}"
    devices: [devP]
    options:
      station: 2
      baud: 19200
      data_bits: 8
      stop_bits: 1
      parity: even
      push_ms: 50
      mappings:
        - {{ point: devP.ai0, area: ai, byte: 0, type: i16 }}
        - {{ point: devP.ai1, area: ai, byte: 2, type: i16 }}
        - {{ point: devP.aq0, area: aq, byte: 0, type: u16 }}
        - {{ point: devP.word, area: v, byte: 0, type: u16 }}
        - {{ point: devP.real, area: v, byte: 4, type: f32 }}
        - {{ point: devP.flag, area: sm, byte: 0, bit: 0, type: bool }}
        - {{ point: devP.marker, area: m, byte: 0, type: u16 }}
        - {{ point: devP.counter, area: c, byte: 3, type: u16 }}
        - {{ point: devP.timer, area: t, byte: 5, type: u16 }}
        - {{ point: devP.input, area: i, byte: 0, bit: 3, type: bool }}
"#,
        slave.display()
    )
}

async fn spawn_sim_v2(name: &str, bin: &Path, yaml: &str, ready_port: u16) -> Option<SimV2Guard> {
    let dir = test_data_dir(&format!("simv2-{name}"));
    std::fs::create_dir_all(&dir).expect("create simv2 dir");
    let cfg = dir.join("plant.yaml");
    std::fs::write(&cfg, yaml).expect("write plant.yaml");

    // 先 check：二进制缺 s7-ppi feature 或配置不合法都在这里暴露。
    let check = Command::new(bin)
        .arg("check")
        .arg(&cfg)
        .stdin(Stdio::null())
        .output()
        .expect("run simulator-v2 check");
    if !check.status.success() {
        let err = String::from_utf8_lossy(&check.stderr);
        let _ = std::fs::remove_dir_all(&dir);
        common::skip_or_fail(format!(
            "simulator-v2 无法加载 s7ppi 配置（是否未启用 s7-ppi feature？）: {}",
            err.trim()
        ));
        return None;
    }

    let log_path = dir.join("sim.log");
    let log = std::fs::File::create(&log_path).expect("create simv2 log");
    let child = Command::new(bin)
        .arg("run")
        .arg(&cfg)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().expect("clone log")))
        .stderr(Stdio::from(log))
        .spawn()
        .expect("spawn simulator-v2");
    let guard = SimV2Guard { child, dir };

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if TcpStream::connect(("127.0.0.1", ready_port)).await.is_ok() {
            return Some(guard);
        }
        if Instant::now() >= deadline {
            let tail = std::fs::read_to_string(&log_path).unwrap_or_default();
            let tail: String = tail.lines().rev().take(10).collect::<Vec<_>>().join("\n");
            panic!("simulator-v2 10s 内未就绪（{cfg:?}）\n--- sim.log 尾部 ---\n{tail}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    inst: String,
}

async fn teardown(env: Env) {
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

fn child(label: &str, value: &str, ty: &str) -> ChildSpec {
    ChildSpec {
        label: label.into(),
        value: value.into(),
        r#type: ty.into(),
        props: None,
    }
}

async fn setup(inst_id: &str, serial: &Path) -> Env {
    let data_dir = test_data_dir(&format!("s7ppi-sim-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let dev = DeviceSpec {
        label: "bench".into(),
        value: "devP".into(),
        children: vec![
            child("ai0", "AIW0", "i16"),
            child("ai1", "AIW2", "i16"),
            child("aq0", "AQW0", "u16"),
            child("word", "VW0", "u16"),
            child("real", "VD4", "f32"),
            child("flag", "SM0.0", "bool"),
            child("marker", "MW0", "u16"),
            child("counter", "C3", "u16"),
            child("timer", "T5", "u16"),
            child("input", "I0.3", "bool"),
        ],
        slave_id: None,
    };
    let bindings =
        common::register_devices_as_models(&client, inst_id, "s7ppiClient", vec![dev]).await;

    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    let ctx = HostContext {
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
        inst_name: "it s7ppi simulator-v2".into(),
        app_code: PluginName::new("s7ppiClient"),
        app_type: AppType::South,
        auto_start: true,
        app_config: json!({
            "serial": serial.display().to_string(),
            "baud": 19200,
            "data_bits": 8,
            "parity": "even",
            "stop_bits": 1,
            "station": 2,
            "local_station": 0,
            "period": 1,
            "timeout_ms": 1000,
            "retries": 3,
            "verify_write": true,
        }),
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start s7ppi");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
        inst: inst_id.to_string(),
    }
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
    match tokio::time::timeout(Duration::from_secs(8), rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => panic!("写回执槽被取消: {e}"),
        Err(_) => panic!("8s 内未收到写回执"),
    }
}

async fn wait_f64(env: &Env, tag: &str, pred: impl Fn(f64) -> bool) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(v) = common::rtdata_f64(&env.client, "devP", tag).await {
            if pred(v) {
                return v;
            }
        }
        if Instant::now() > deadline {
            panic!(
                "rtdata devP.{tag} 未在期限内满足条件（最后值 {:?}）",
                common::rtdata_f64(&env.client, "devP", tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_bool(env: &Env, tag: &str, want: bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if common::rtdata_bool(&env.client, "devP", tag).await == Some(want) {
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "rtdata devP.{tag} 未在期限内变为 {want}（最后值 {:?}）",
                common::rtdata_bool(&env.client, "devP", tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_plugin_interoperates_with_simulator_v2_slave() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let Some(pty) = common::spawn_pty_pair("s7ppi-sim") else {
        return;
    };
    let rest_port = free_port();
    let yaml = plant_yaml(&pty.slave, rest_port);
    let Some(_sim) = spawn_sim_v2("s7ppi", &bin, &yaml, rest_port).await else {
        return;
    };

    let env = setup("sim-interop", &pty.master).await;

    // 读：覆盖 AI/AQ/V/SM/M/C/T/I 各区（含负值与位）。
    wait_f64(&env, "ai0", |v| v == 1000.0).await;
    wait_f64(&env, "ai1", |v| v == -2000.0).await;
    wait_f64(&env, "aq0", |v| v == 512.0).await;
    wait_f64(&env, "word", |v| v == 7.0).await;
    wait_f64(&env, "real", |v| (v - 1.5).abs() < 1e-6).await;
    wait_bool(&env, "flag", true).await;
    wait_f64(&env, "marker", |v| v == 11.0).await;
    wait_f64(&env, "counter", |v| v == 42.0).await;
    wait_f64(&env, "timer", |v| v == 77.0).await;
    wait_bool(&env, "input", true).await;

    // 写：RW 点位写后经回读校验 + 从站模型写回，rtdata 应更新为新值。
    write_and_ack(&env, "devP", json!({"tag": "word", "value": 4660}))
        .await
        .expect("VW0 写入 simulator-v2 应成功");
    wait_f64(&env, "word", |v| v == 4660.0).await;

    write_and_ack(&env, "devP", json!({"tag": "aq0", "value": 1234}))
        .await
        .expect("AQW0 写入 simulator-v2 应成功");
    wait_f64(&env, "aq0", |v| v == 1234.0).await;

    write_and_ack(&env, "devP", json!({"tag": "real", "value": 2.5}))
        .await
        .expect("VD4 写入 simulator-v2 应成功");
    wait_f64(&env, "real", |v| (v - 2.5).abs() < 1e-6).await;

    write_and_ack(&env, "devP", json!({"tag": "flag", "value": false}))
        .await
        .expect("SM0.0 写入 simulator-v2 应成功");
    wait_bool(&env, "flag", false).await;

    write_and_ack(&env, "devP", json!({"tag": "marker", "value": 77}))
        .await
        .expect("MW0 写入 simulator-v2 应成功");
    wait_f64(&env, "marker", |v| v == 77.0).await;

    teardown(env).await;
}
