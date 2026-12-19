//! iec104Client 对 **simulator-v2 IEC 60870-5-104 从站**的跨仓插件级 e2e。
//!
//! 覆盖：
//! - GI 总召 + 自发上送进 rtdata（bool 周期点、f32 常量点）；
//! - 写命令：C_SC 单点命令 / C_SE_NC 设定值，ActCon 正向回执，并经 simulator-v2
//!   REST 独立核对模型值确实被改写；
//! - select-before-operate 两段下发（select → ActCon → execute → ActCon/ActTerm）；
//! - 异常路径：未配置为可写的点拒写、未映射 IOA 拒写，失败后采集不中断；
//! - 从站进程重启后自动重连并由 GI 恢复采集。
//!
//! 夹具：`SIMULATOR_V2_BIN` → `../simulator-v2/target/release/simulator` →
//! `../simulator-v2/target/debug/simulator`。二进制必须带 `iec104,rest,lua` feature
//! 构建；缺失/不支持时按 `common::skip_or_fail` 规则 SKIP
//! （`RS_IOT_REQUIRE_TEST_FIXTURE=1` 时判红）。
#![cfg(feature = "iec104")]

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
        "simulator-v2 二进制不存在（{root:?}）；先 cd ../simulator-v2 && cargo build -j 2 --features \"iec104,rest,lua\""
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
    let dir = test_data_dir(&format!("simv2-iec104-{name}"));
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
            "simulator-v2 无法加载 iec104 配置（是否未启用 iec104/rest feature？）: {}",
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

fn plant_yaml(port: u16, rest_port: u16) -> String {
    format!(
        r#"
version: 1
plant: {{ id: iec104-plugin-e2e }}
simulation: {{ tick_ms: 50, clock: real, epoch_ms: 0 }}
rest: {{ enabled: true, bind: "127.0.0.1:{rest_port}" }}
device_types:
  bench:
    variables:
      - {{ id: toggle, type: bool, kind: measurement, access: R, owner: source, default: false,
          source: {{ step: {{ values: [true, false], hold_s: 1 }} }},
          bindings: {{ iec104: {{ ioa: 1, asdu_type: m_sp_na_1 }} }} }}
      - {{ id: locked, type: f32, kind: measurement, access: R, owner: source, default: 1234.0,
          source: {{ constant: {{ value: 1234.0 }} }},
          bindings: {{ iec104: {{ ioa: 100, asdu_type: m_me_nc_1 }} }} }}
      - {{ id: cmd, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: {{ iec104: {{ ioa: 300, asdu_type: m_sp_na_1, access: read_write }} }} }}
      - {{ id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 0,
          bindings: {{ iec104: {{ ioa: 301, asdu_type: m_me_nc_1, access: read_write }} }} }}
devices:
  - {{ id: dev1, type: bench, bindings: {{ iec104: {{ ca: 1, ioa_base: 1 }} }} }}
drivers:
  iec1:
    protocol: iec104
    bind: "127.0.0.1:{port}"
    devices: [dev1]
    options: {{ push_ms: 40, max_connections: 4 }}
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

fn device() -> DeviceSpec {
    DeviceSpec {
        label: "station".into(),
        value: "devI".into(),
        children: vec![
            child("b", "iec104:1:1:sp", "bool"),
            child("f", "iec104:1:100:nc", "f32"),
            child("cmd", "iec104:1:300:sp", "bool"),
            child("setp", "iec104:1:301:nc", "f32"),
        ],
        slave_id: None,
    }
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    inst: String,
}

async fn setup(inst_id: &str, port: u16, extra_cfg: serde_json::Value) -> Env {
    let data_dir = test_data_dir(&format!("iec104-sim2-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings =
        common::register_devices_as_models(&client, inst_id, "iec104Client", vec![device()]).await;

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
        "period": 1,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), extra_cfg.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it iec104 simulator-v2".into(),
        app_code: PluginName::new("iec104Client"),
        app_type: AppType::South,
        auto_start: false,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start iec104");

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
    tag: &str,
    pred: impl Fn(f64) -> bool,
    timeout_secs: u64,
) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Some(v) = common::rtdata_f64(&env.client, "devI", tag).await {
            if pred(v) {
                return v;
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "rtdata devI.{tag} 未在 {timeout_secs}s 内满足条件（最后值 {:?}）",
                common::rtdata_f64(&env.client, "devI", tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_rtdata_bool_any(env: &Env, tag: &str, timeout_secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Some(v) = common::rtdata_bool(&env.client, "devI", tag).await {
            return v;
        }
        if Instant::now() >= deadline {
            panic!("rtdata devI.{tag} 未在 {timeout_secs}s 内出现");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_ts_change(env: &Env, tag: &str, before: Option<i64>, timeout_secs: u64) -> i64 {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        let now = common::rtdata_ts(&env.client, "devI", tag).await;
        if let Some(ts) = now {
            if now != before {
                return ts;
            }
        }
        if Instant::now() >= deadline {
            panic!("rtdata devI.{tag} 时间戳未在 {timeout_secs}s 内前进（before={before:?}, now={now:?}）");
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
async fn iec104_sim2_gi_and_spontaneous_to_rtdata() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let (port, rest_port) = (free_port(), free_port());
    let Some(_sim) = spawn_sim_v2("read", &bin, &plant_yaml(port, rest_port), rest_port).await
    else {
        return;
    };
    let env = setup("i2read", port, json!({})).await;

    wait_rtdata_f64(&env, "f", |v| approx(v, 1234.0), 8).await;
    let first = wait_rtdata_bool_any(&env, "b", 8).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let now = common::rtdata_bool(&env.client, "devI", "b").await;
        if now.is_some_and(|v| v != first) {
            break;
        }
        if Instant::now() >= deadline {
            panic!("5s 内 bool 周期点未变化（first={first}, now={now:?}）");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_sim2_write_ack_and_model_effect() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let (port, rest_port) = (free_port(), free_port());
    let Some(_sim) = spawn_sim_v2("write", &bin, &plant_yaml(port, rest_port), rest_port).await
    else {
        return;
    };
    let env = setup("i2write", port, json!({})).await;
    wait_rtdata_f64(&env, "f", |v| approx(v, 1234.0), 8).await;

    write_and_ack(&env, "devI", json!({"tag": "cmd", "value": true}))
        .await
        .expect("C_SC 单点命令应被正向确认");
    wait_sim_value(rest_port, "dev1", "cmd", |v| v.as_bool() == Some(true)).await;

    write_and_ack(&env, "devI", json!({"tag": "setp", "value": 12.5}))
        .await
        .expect("C_SE_NC 设定值应被正向确认");
    wait_sim_value(rest_port, "dev1", "setpoint", |v| {
        v.as_f64().is_some_and(|x| approx(x, 12.5))
    })
    .await;

    // 未配置 read_write 的监视点：插件可能按模型 rw 预拒，也可能发帧后由从站
    // 回负确认（IEC104 迁移期默认 rw=Rw）；两条路径都必须把失败显式回执给调用方。
    let err = write_and_ack(&env, "devI", json!({"tag": "f", "value": 99.0}))
        .await
        .expect_err("只读监视点必须拒写");
    assert!(
        err.contains("只读") || err.contains("rw=r") || err.contains("负确认"),
        "拒写错误应可定位只读或负确认，实际: {err}"
    );

    // 未映射 IOA：插件点表索引直接拒绝。
    let err = write_and_ack(
        &env,
        "devI",
        json!({"address": "iec104:1:999:sp", "value": true}),
    )
    .await
    .expect_err("未映射 IOA 必须拒写");
    assert!(
        err.contains("不在点表") || err.contains("未配置为采集点"),
        "未映射错误应可定位点表，实际: {err}"
    );

    // 常量监视点不会自发上送；用周期变化的 bool 点验证失败后采集未停摆。
    let before = common::rtdata_ts(&env.client, "devI", "b").await;
    wait_ts_change(&env, "b", before, 5).await;

    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_sim2_select_before_operate() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let (port, rest_port) = (free_port(), free_port());
    let Some(_sim) = spawn_sim_v2("sbo", &bin, &plant_yaml(port, rest_port), rest_port).await
    else {
        return;
    };
    let env = setup("i2sbo", port, json!({"select_before_operate": true})).await;
    wait_rtdata_f64(&env, "f", |v| approx(v, 1234.0), 8).await;

    write_and_ack(&env, "devI", json!({"tag": "cmd", "value": true}))
        .await
        .expect("SBO 单点命令应成功");
    wait_sim_value(rest_port, "dev1", "cmd", |v| v.as_bool() == Some(true)).await;

    write_and_ack(&env, "devI", json!({"tag": "setp", "value": 44.5}))
        .await
        .expect("SBO 设定值命令应成功");
    wait_sim_value(rest_port, "dev1", "setpoint", |v| {
        v.as_f64().is_some_and(|x| approx(x, 44.5))
    })
    .await;

    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec104_sim2_reconnects_after_slave_restart() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let (port, rest_port) = (free_port(), free_port());
    let Some(mut sim) =
        spawn_sim_v2("restart-1", &bin, &plant_yaml(port, rest_port), rest_port).await
    else {
        return;
    };
    let env = setup("i2restart", port, json!({})).await;
    wait_rtdata_f64(&env, "f", |v| approx(v, 1234.0), 8).await;
    let before = common::rtdata_ts(&env.client, "devI", "f").await;

    sim.kill();
    drop(sim);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let Some(_sim2) =
        spawn_sim_v2("restart-2", &bin, &plant_yaml(port, rest_port), rest_port).await
    else {
        panic!("重启用例必须有对端");
    };

    wait_ts_change(&env, "f", before, 25).await;
    teardown(env).await;
}
