//! modbusClient 对 **simulator-v2 Modbus TCP 从站**的跨仓插件级 e2e。
//!
//! 覆盖：
//! - FC01/02/03/04 读矩阵：coil、discrete input、holding（u16/i16/f32 两种字序）、
//!   input（u16/f32）；
//! - 多 unit：同一实例两个设备分别 unit 1/2，写 unit 2 不得影响 unit 1；
//! - 写回读：FC05 coil、FC06 holding u16、FC16 f32（ABCD/CDAB）——插件 `verify_write`
//!   成功即代表从站读回一致，另经 simulator-v2 REST 独立核对模型值；
//! - 异常路径：registered read-only 点拒写、未映射地址由从站回 IllegalDataAddress，
//!   失败后采集仍继续；
//! - 从站进程重启后自动重连并恢复采集。
//!
//! 夹具：`SIMULATOR_V2_BIN` → `../simulator-v2/target/release/simulator` →
//! `../simulator-v2/target/debug/simulator`。二进制必须带 `modbus,rest` feature 构建；
//! 缺失/不支持时按 `common::skip_or_fail` 规则 SKIP（`RS_IOT_REQUIRE_TEST_FIXTURE=1`
//! 时判红）。
#![cfg(feature = "modbus")]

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
        "simulator-v2 二进制不存在（{root:?}）；先 cd ../simulator-v2 && cargo build -j 2 --features \"modbus,rest,lua\""
    ));
    None
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

struct SimV2Guard {
    child: Child,
    dir: PathBuf,
}

impl SimV2Guard {
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for SimV2Guard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn spawn_sim_v2(name: &str, bin: &Path, yaml: &str, rest_port: u16) -> Option<SimV2Guard> {
    let dir = test_data_dir(&format!("simv2-modbus-{name}"));
    std::fs::create_dir_all(&dir).expect("create simv2 dir");
    let cfg = dir.join("plant.yaml");
    std::fs::write(&cfg, yaml).expect("write plant.yaml");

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
            "simulator-v2 无法加载 modbus 配置（是否未启用 modbus/rest feature？）: {}",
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

    let deadline = Instant::now() + Duration::from_secs(15);
    let ready = format!("http://127.0.0.1:{rest_port}/readyz");
    loop {
        if let Ok(resp) = reqwest::get(&ready).await {
            if resp.status().is_success() {
                return Some(guard);
            }
        }
        if Instant::now() >= deadline {
            let tail = std::fs::read_to_string(&log_path).unwrap_or_default();
            let tail: String = tail.lines().rev().take(12).collect::<Vec<_>>().join("\n");
            panic!("simulator-v2 15s 内未就绪（{cfg:?}）\n--- sim.log 尾部 ---\n{tail}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn plant_yaml(modbus_port: u16, rest_port: u16) -> String {
    format!(
        r#"
version: 1
plant: {{ id: modbus-plugin-e2e }}
simulation: {{ tick_ms: 50, clock: real, epoch_ms: 0 }}
rest: {{ enabled: true, bind: "127.0.0.1:{rest_port}" }}
device_types:
  bench:
    variables:
      - {{ id: coil_rw, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: {{ modbus: {{ kind: coil, address: 0 }} }} }}
      - {{ id: coil_ro, type: bool, kind: status, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }},
          bindings: {{ modbus: {{ kind: coil, address: 1 }} }} }}
      - {{ id: discrete, type: bool, kind: status, access: R, owner: source, default: true,
          source: {{ constant: {{ value: true }} }},
          bindings: {{ modbus: {{ kind: discrete_input, address: 0 }} }} }}
      - {{ id: holding_u16, type: u16, kind: control, access: RW, owner: client, default: 111,
          bindings: {{ modbus: {{ kind: holding_register, address: 0 }} }} }}
      - {{ id: holding_i16, type: i16, kind: measurement, access: R, owner: source, default: -5,
          source: {{ constant: {{ value: -5 }} }},
          bindings: {{ modbus: {{ kind: holding_register, address: 1 }} }} }}
      - {{ id: float_ab, type: f32, kind: control, access: RW, owner: client, default: 1.5,
          bindings: {{ modbus: {{ kind: holding_register, address: 2, type: f32, byte_order: ab_cd }} }} }}
      - {{ id: float_cd, type: f32, kind: control, access: RW, owner: client, default: -3.25,
          bindings: {{ modbus: {{ kind: holding_register, address: 4, type: f32, byte_order: cd_ab }} }} }}
      - {{ id: input_u16, type: u16, kind: measurement, access: R, owner: source, default: 7,
          source: {{ constant: {{ value: 7 }} }},
          bindings: {{ modbus: {{ kind: input_register, address: 0 }} }} }}
      - {{ id: input_f32, type: f32, kind: measurement, access: R, owner: source, default: 25.0,
          source: {{ constant: {{ value: 25.0 }} }},
          bindings: {{ modbus: {{ kind: input_register, address: 1, type: f32, byte_order: ab_cd }} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ modbus: {{ unit_id: 1 }} }} }}
  - {{ id: dev2, type: bench, bindings: {{ modbus: {{ unit_id: 2 }} }} }}
drivers:
  mb1:
    protocol: modbus
    bind: "127.0.0.1:{modbus_port}"
    devices: [dev1, dev2]
    options: {{ max_connections: 8 }}
"#
    )
}

fn child(label: &str, addr: &str, ty: &str) -> ChildSpec {
    ChildSpec {
        label: label.into(),
        value: addr.into(),
        r#type: ty.into(),
        props: None,
    }
}

fn device(devid: &str, unit_id: u8) -> DeviceSpec {
    DeviceSpec {
        label: devid.into(),
        value: devid.into(),
        children: vec![
            child("coil_rw", "coil:0:bool", "bool"),
            child("coil_ro", "coil:1:bool", "bool"),
            child("discrete", "discrete:0:bool", "bool"),
            child("holding_u16", "holding:0:u16", "u16"),
            child("holding_i16", "holding:1:i16", "i16"),
            child("float_ab", "holding:2:f32:ABCD", "f32"),
            child("float_cd", "holding:4:f32:CDAB", "f32"),
            child("input_u16", "input:0:u16", "u16"),
            child("input_f32", "input:1:f32:ABCD", "f32"),
        ],
        slave_id: Some(unit_id),
    }
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    inst: String,
}

async fn setup(inst_id: &str, port: u16, devices: Vec<DeviceSpec>) -> Env {
    let data_dir = test_data_dir(&format!("modbus-sim2-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings =
        common::register_devices_as_models(&client, inst_id, "modbusClient", devices).await;

    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    let shutdown = CancellationToken::new();
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown: shutdown.clone(),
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
    let _pipeline = tokio::spawn(rs_iot::pipeline::run(
        ctx.clone(),
        hub_rx,
        proc,
        1,
        shutdown.child_token(),
    ));

    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it modbus simulator-v2".into(),
        app_code: PluginName::new("modbusClient"),
        app_type: AppType::South,
        auto_start: false,
        app_config: json!({
            "kind": "tcp",
            "endpoint": format!("127.0.0.1:{port}"),
            "period": 1,
            "request_timeout_secs": 2,
        }),
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start modbus");

    Env {
        handle,
        client,
        shutdown,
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

async fn wait_rtdata_f64(
    env: &Env,
    devid: &str,
    tag: &str,
    pred: impl Fn(f64) -> bool,
    timeout_secs: u64,
) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Some(v) = common::rtdata_f64(&env.client, devid, tag).await {
            if pred(v) {
                return v;
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "rtdata {devid}.{tag} 未在 {timeout_secs}s 内满足条件（最后值 {:?}）",
                common::rtdata_f64(&env.client, devid, tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_rtdata_bool(
    env: &Env,
    devid: &str,
    tag: &str,
    want: bool,
    timeout_secs: u64,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Some(v) = common::rtdata_bool(&env.client, devid, tag).await {
            if v == want {
                return v;
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "rtdata {devid}.{tag} 未在 {timeout_secs}s 内变为 {want}（最后值 {:?}）",
                common::rtdata_bool(&env.client, devid, tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_ts_change(
    env: &Env,
    devid: &str,
    tag: &str,
    before: Option<i64>,
    timeout_secs: u64,
) -> i64 {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        let now = common::rtdata_ts(&env.client, devid, tag).await;
        if let Some(ts) = now {
            if now != before {
                return ts;
            }
        }
        if Instant::now() >= deadline {
            panic!("rtdata {devid}.{tag} 时间戳未在 {timeout_secs}s 内前进（before={before:?}, now={now:?}）");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_sim_value(
    rest_port: u16,
    device: &str,
    variable: &str,
    pred: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    let url = format!("http://127.0.0.1:{rest_port}/api/v1/values/{device}/{variable}");
    loop {
        if let Ok(resp) = reqwest::get(&url).await {
            if let Ok(v) = resp.json::<serde_json::Value>().await {
                if let Some(value) = v.get("value") {
                    if pred(value) {
                        return value.clone();
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            panic!("simulator-v2 {device}.{variable} 未在 5s 内满足条件");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modbus_sim2_read_matrix_and_multi_unit() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let (modbus_port, rest_port) = (free_port(), free_port());
    let Some(_sim) =
        spawn_sim_v2("read", &bin, &plant_yaml(modbus_port, rest_port), rest_port).await
    else {
        return;
    };
    let env = setup(
        "mb2read",
        modbus_port,
        vec![device("dev1", 1), device("dev2", 2)],
    )
    .await;

    wait_rtdata_f64(&env, "dev1", "holding_u16", |v| v == 111.0, 8).await;
    assert_eq!(
        wait_rtdata_f64(&env, "dev1", "holding_i16", |v| v == -5.0, 8).await,
        -5.0
    );
    assert!(approx(
        wait_rtdata_f64(&env, "dev1", "float_ab", |_| true, 8).await,
        1.5
    ));
    assert!(approx(
        wait_rtdata_f64(&env, "dev1", "float_cd", |_| true, 8).await,
        -3.25
    ));
    assert_eq!(
        wait_rtdata_f64(&env, "dev1", "input_u16", |v| v == 7.0, 8).await,
        7.0
    );
    assert!(approx(
        wait_rtdata_f64(&env, "dev1", "input_f32", |_| true, 8).await,
        25.0
    ));
    wait_rtdata_bool(&env, "dev1", "coil_rw", false, 8).await;
    wait_rtdata_bool(&env, "dev1", "coil_ro", true, 8).await;
    wait_rtdata_bool(&env, "dev1", "discrete", true, 8).await;
    wait_rtdata_f64(&env, "dev2", "holding_u16", |v| v == 111.0, 8).await;

    // unit 2 写入只影响 unit 2；若插件忽略 slave_id，dev1 会被同一地址改成 222。
    write_and_ack(
        &env,
        "dev2",
        json!({"address": "holding:0:u16", "value": 222}),
    )
    .await
    .expect("unit 2 写入应成功");
    wait_rtdata_f64(&env, "dev2", "holding_u16", |v| v == 222.0, 8).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        common::rtdata_f64(&env.client, "dev1", "holding_u16").await,
        Some(111.0),
        "写 unit 2 不得影响 unit 1"
    );

    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modbus_sim2_write_readback_and_exception_paths() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let (modbus_port, rest_port) = (free_port(), free_port());
    let Some(_sim) = spawn_sim_v2(
        "write",
        &bin,
        &plant_yaml(modbus_port, rest_port),
        rest_port,
    )
    .await
    else {
        return;
    };
    let env = setup("mb2write", modbus_port, vec![device("dev1", 1)]).await;
    wait_rtdata_f64(&env, "dev1", "holding_u16", |v| v == 111.0, 8).await;

    write_and_ack(
        &env,
        "dev1",
        json!({"address": "coil:0:bool", "value": true}),
    )
    .await
    .expect("FC05 写 coil 应成功");
    wait_rtdata_bool(&env, "dev1", "coil_rw", true, 8).await;
    wait_sim_value(rest_port, "dev1", "coil_rw", |v| v.as_bool() == Some(true)).await;

    write_and_ack(
        &env,
        "dev1",
        json!({"address": "holding:0:u16", "value": 321}),
    )
    .await
    .expect("FC06 写 holding 应成功");
    wait_rtdata_f64(&env, "dev1", "holding_u16", |v| v == 321.0, 8).await;
    wait_sim_value(rest_port, "dev1", "holding_u16", |v| {
        v.as_u64() == Some(321)
    })
    .await;

    write_and_ack(
        &env,
        "dev1",
        json!({"address": "holding:2:f32:ABCD", "value": 33.25}),
    )
    .await
    .expect("FC16 写 f32 ABCD 应成功");
    assert!(approx(
        wait_rtdata_f64(&env, "dev1", "float_ab", |v| approx(v, 33.25), 8).await,
        33.25
    ));
    wait_sim_value(rest_port, "dev1", "float_ab", |v| {
        v.as_f64().is_some_and(|x| approx(x, 33.25))
    })
    .await;

    write_and_ack(
        &env,
        "dev1",
        json!({"address": "holding:4:f32:CDAB", "value": -7.5}),
    )
    .await
    .expect("FC16 写 f32 CDAB 应成功");
    assert!(approx(
        wait_rtdata_f64(&env, "dev1", "float_cd", |v| approx(v, -7.5), 8).await,
        -7.5
    ));
    wait_sim_value(rest_port, "dev1", "float_cd", |v| {
        v.as_f64().is_some_and(|x| approx(x, -7.5))
    })
    .await;

    // registered read-only 点：插件在发帧前拒绝。
    let err = write_and_ack(
        &env,
        "dev1",
        json!({"address": "discrete:0:bool", "value": true}),
    )
    .await
    .expect_err("discrete input 只读，必须拒写");
    assert!(
        err.contains("只读") || err.contains("rw=r"),
        "拒写错误应可定位只读，实际: {err}"
    );

    // 未映射地址：从站回 IllegalDataAddress，插件回执 Err；session 不应被拆除。
    let err = write_and_ack(
        &env,
        "dev1",
        json!({"address": "holding:99:u16", "value": 1}),
    )
    .await
    .expect_err("未映射地址必须回执 Err");
    assert!(
        err.contains("IllegalDataAddress") || err.contains("异常") || err.contains("拒绝写"),
        "异常回执应可定位从站拒绝，实际: {err}"
    );

    let before = common::rtdata_ts(&env.client, "dev1", "input_u16").await;
    wait_ts_change(&env, "dev1", "input_u16", before, 5).await;

    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modbus_sim2_reconnects_after_slave_restart() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let (modbus_port, rest_port) = (free_port(), free_port());
    let Some(mut sim) = spawn_sim_v2(
        "restart-1",
        &bin,
        &plant_yaml(modbus_port, rest_port),
        rest_port,
    )
    .await
    else {
        return;
    };
    let env = setup("mb2restart", modbus_port, vec![device("dev1", 1)]).await;
    wait_rtdata_f64(&env, "dev1", "holding_u16", |v| v == 111.0, 8).await;
    let before = common::rtdata_ts(&env.client, "dev1", "holding_u16").await;

    sim.kill();
    drop(sim);
    tokio::time::sleep(Duration::from_millis(800)).await;
    let Some(_sim2) = spawn_sim_v2(
        "restart-2",
        &bin,
        &plant_yaml(modbus_port, rest_port),
        rest_port,
    )
    .await
    else {
        panic!("重启用例必须有对端");
    };

    wait_ts_change(&env, "dev1", "holding_u16", before, 20).await;
    teardown(env).await;
}
