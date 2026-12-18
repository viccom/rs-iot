#![cfg(all(feature = "s7ppi", unix))]
//! s7ppiClient 对 **simulator-v2 的 `s7ppi` 从站** 的跨仓插件级 e2e（ADR §5）。
//!
//! 覆盖：
//! - **区域×类型×读写完整矩阵**：AI/AQ/C/T（仅 16 位）；S/SM/I/Q/M/V 的 bool 与
//!   u8/i8/u16/i16/u32/i32/f32（S 区受 8 字节窗口限制，放 bool/u8/i8/u16/i16）。
//!   先读全部初值，再对全部可写点逐点写入，经插件写后回读校验 + 从站模型写回后
//!   从 rtdata 读回新值。
//! - **异常路径**：未映射地址读条目错误不拆连接、越界写被从站拒绝且会话仍可用、
//!   从站进程重启后重连恢复、从站暂停（SIGSTOP）触发超时后恢复。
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
    AppType, ChildSpec, CtlMessage, HostKind, Hwid, InstConfig, InstId, PluginName, Sample,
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

impl SimV2Guard {
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for SimV2Guard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 矩阵/异常用例共用的值（rtdata 存字符串，写入命令走 JSON）。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Val {
    Bool(bool),
    Int(i64),
    Float(f64),
}

impl Val {
    fn yaml(self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => f.to_string(),
        }
    }

    fn json(self) -> serde_json::Value {
        match self {
            Self::Bool(b) => json!(b),
            Self::Int(i) => json!(i),
            Self::Float(f) => json!(f),
        }
    }
}

fn rtdata_matches(actual: Option<serde_json::Value>, want: Val) -> bool {
    let Some(text) = actual.as_ref().and_then(|v| v.as_str()) else {
        return false;
    };
    match want {
        Val::Bool(b) => text.parse::<bool>().ok() == Some(b),
        Val::Int(i) => text
            .parse::<f64>()
            .ok()
            .is_some_and(|f| (f - i as f64).abs() < 1e-6),
        Val::Float(f) => text
            .parse::<f64>()
            .ok()
            .is_some_and(|got| (got - f).abs() <= 1e-6 * f.abs().max(1.0)),
    }
}

#[derive(Debug, Clone, Copy)]
struct MatrixPoint {
    label: &'static str,
    /// simulator-v2 `PpiMap.area`（`ai`/`aq`/`c`/`t`/`s`/`sm`/`i`/`q`/`m`/`v`）。
    area: &'static str,
    /// 字节偏移（C/T 为元素序号）。
    byte: u32,
    bit: Option<u8>,
    /// simulator-v2 模型变量类型（DataType；u8/i8 映射挂到 u16/i16 变量上）。
    model_ty: &'static str,
    /// PPI 映射类型 / rs-iot 点位类型。
    ppi_ty: &'static str,
    /// rs-iot 地址串。
    addr: &'static str,
    initial: Val,
    written: Val,
    writable: bool,
}

#[expect(clippy::too_many_arguments)]
fn mp(
    label: &'static str,
    area: &'static str,
    byte: u32,
    bit: Option<u8>,
    ppi_ty: &'static str,
    addr: &'static str,
    initial: Val,
    written: Val,
    writable: bool,
) -> MatrixPoint {
    let model_ty = match ppi_ty {
        "u8" => "u16",
        "i8" => "i16",
        other => other,
    };
    MatrixPoint {
        label,
        area,
        byte,
        bit,
        model_ty,
        ppi_ty,
        addr,
        initial,
        written,
        writable,
    }
}

fn matrix_points() -> Vec<MatrixPoint> {
    use Val::{Bool, Float, Int};
    vec![
        // AI / AQ / C / T：模拟量与计数器/定时器只支持 16 位字；AI 只读。
        mp(
            "ai_i16",
            "ai",
            0,
            None,
            "i16",
            "AIW0",
            Int(-1234),
            Int(-1234),
            false,
        ),
        mp(
            "ai_u16",
            "ai",
            2,
            None,
            "u16",
            "AIW2",
            Int(2345),
            Int(2345),
            false,
        ),
        mp(
            "aq_i16",
            "aq",
            0,
            None,
            "i16",
            "AQW0",
            Int(-321),
            Int(321),
            true,
        ),
        mp(
            "aq_u16",
            "aq",
            2,
            None,
            "u16",
            "AQW2",
            Int(456),
            Int(654),
            true,
        ),
        mp("c_i16", "c", 0, None, "i16", "C0", Int(-42), Int(420), true),
        mp("c_u16", "c", 1, None, "u16", "C1", Int(77), Int(700), true),
        mp("t_i16", "t", 0, None, "i16", "T0", Int(-55), Int(550), true),
        mp("t_u16", "t", 1, None, "u16", "T1", Int(88), Int(800), true),
        // S：8 字节窗口，放 bool/u8/i8/u16/i16。
        mp(
            "s_bool",
            "s",
            0,
            Some(0),
            "bool",
            "S0.0",
            Bool(false),
            Bool(true),
            true,
        ),
        mp("s_u8", "s", 1, None, "u8", "SB1", Int(11), Int(111), true),
        mp("s_i8", "s", 2, None, "i8", "SB2", Int(-12), Int(-120), true),
        mp("s_u16", "s", 4, None, "u16", "SW4", Int(13), Int(130), true),
        mp(
            "s_i16",
            "s",
            6,
            None,
            "i16",
            "SW6",
            Int(-14),
            Int(-140),
            true,
        ),
        // SM：bool + 全部数值类型。
        mp(
            "sm_bool",
            "sm",
            0,
            Some(0),
            "bool",
            "SM0.0",
            Bool(true),
            Bool(false),
            true,
        ),
        mp(
            "sm_u8",
            "sm",
            1,
            None,
            "u8",
            "SMB1",
            Int(21),
            Int(210),
            true,
        ),
        mp(
            "sm_i8",
            "sm",
            2,
            None,
            "i8",
            "SMB2",
            Int(-22),
            Int(-110),
            true,
        ),
        mp(
            "sm_u16",
            "sm",
            4,
            None,
            "u16",
            "SMW4",
            Int(23),
            Int(230),
            true,
        ),
        mp(
            "sm_i16",
            "sm",
            6,
            None,
            "i16",
            "SMW6",
            Int(-24),
            Int(-240),
            true,
        ),
        mp(
            "sm_u32",
            "sm",
            8,
            None,
            "u32",
            "SMD8",
            Int(123_456_789),
            Int(223_456_789),
            true,
        ),
        mp(
            "sm_i32",
            "sm",
            12,
            None,
            "i32",
            "SMD12",
            Int(-1_234_567),
            Int(-2_234_567),
            true,
        ),
        mp(
            "sm_f32",
            "sm",
            16,
            None,
            "f32",
            "SMD16",
            Float(1.5),
            Float(2.5),
            true,
        ),
        // I
        mp(
            "i_bool",
            "i",
            0,
            Some(0),
            "bool",
            "I0.0",
            Bool(false),
            Bool(true),
            true,
        ),
        mp("i_u8", "i", 1, None, "u8", "IB1", Int(31), Int(211), true),
        mp("i_i8", "i", 2, None, "i8", "IB2", Int(-32), Int(-100), true),
        mp("i_u16", "i", 4, None, "u16", "IW4", Int(33), Int(330), true),
        mp(
            "i_i16",
            "i",
            6,
            None,
            "i16",
            "IW6",
            Int(-34),
            Int(-340),
            true,
        ),
        mp(
            "i_u32",
            "i",
            8,
            None,
            "u32",
            "ID8",
            Int(134_567_890),
            Int(234_567_890),
            true,
        ),
        mp(
            "i_i32",
            "i",
            12,
            None,
            "i32",
            "ID12",
            Int(-1_345_678),
            Int(-2_345_678),
            true,
        ),
        mp(
            "i_f32",
            "i",
            16,
            None,
            "f32",
            "ID16",
            Float(3.5),
            Float(4.5),
            true,
        ),
        // Q
        mp(
            "q_bool",
            "q",
            0,
            Some(0),
            "bool",
            "Q0.0",
            Bool(true),
            Bool(false),
            true,
        ),
        mp("q_u8", "q", 1, None, "u8", "QB1", Int(41), Int(221), true),
        mp("q_i8", "q", 2, None, "i8", "QB2", Int(-42), Int(-90), true),
        mp("q_u16", "q", 4, None, "u16", "QW4", Int(43), Int(430), true),
        mp(
            "q_i16",
            "q",
            6,
            None,
            "i16",
            "QW6",
            Int(-44),
            Int(-440),
            true,
        ),
        mp(
            "q_u32",
            "q",
            8,
            None,
            "u32",
            "QD8",
            Int(145_678_901),
            Int(245_678_901),
            true,
        ),
        mp(
            "q_i32",
            "q",
            12,
            None,
            "i32",
            "QD12",
            Int(-1_456_789),
            Int(-2_456_789),
            true,
        ),
        mp(
            "q_f32",
            "q",
            16,
            None,
            "f32",
            "QD16",
            Float(5.5),
            Float(6.5),
            true,
        ),
        // M
        mp(
            "m_bool",
            "m",
            0,
            Some(0),
            "bool",
            "M0.0",
            Bool(false),
            Bool(true),
            true,
        ),
        mp("m_u8", "m", 1, None, "u8", "MB1", Int(51), Int(231), true),
        mp("m_i8", "m", 2, None, "i8", "MB2", Int(-52), Int(-80), true),
        mp("m_u16", "m", 4, None, "u16", "MW4", Int(53), Int(530), true),
        mp(
            "m_i16",
            "m",
            6,
            None,
            "i16",
            "MW6",
            Int(-54),
            Int(-540),
            true,
        ),
        mp(
            "m_u32",
            "m",
            8,
            None,
            "u32",
            "MD8",
            Int(156_789_012),
            Int(256_789_012),
            true,
        ),
        mp(
            "m_i32",
            "m",
            12,
            None,
            "i32",
            "MD12",
            Int(-1_567_890),
            Int(-2_567_890),
            true,
        ),
        mp(
            "m_f32",
            "m",
            16,
            None,
            "f32",
            "MD16",
            Float(7.5),
            Float(8.5),
            true,
        ),
        // V
        mp(
            "v_bool",
            "v",
            0,
            Some(0),
            "bool",
            "V0.0",
            Bool(true),
            Bool(false),
            true,
        ),
        mp("v_u8", "v", 1, None, "u8", "VB1", Int(61), Int(241), true),
        mp("v_i8", "v", 2, None, "i8", "VB2", Int(-62), Int(-70), true),
        mp("v_u16", "v", 4, None, "u16", "VW4", Int(63), Int(630), true),
        mp(
            "v_i16",
            "v",
            6,
            None,
            "i16",
            "VW6",
            Int(-64),
            Int(-640),
            true,
        ),
        mp(
            "v_u32",
            "v",
            8,
            None,
            "u32",
            "VD8",
            Int(167_890_123),
            Int(267_890_123),
            true,
        ),
        mp(
            "v_i32",
            "v",
            12,
            None,
            "i32",
            "VD12",
            Int(-1_678_901),
            Int(-2_678_901),
            true,
        ),
        mp(
            "v_f32",
            "v",
            16,
            None,
            "f32",
            "VD16",
            Float(9.5),
            Float(10.5),
            true,
        ),
    ]
}

fn small_points() -> Vec<MatrixPoint> {
    use Val::Int;
    vec![
        mp("vw0", "v", 0, None, "u16", "VW0", Int(7), Int(4660), true),
        mp("mw0", "m", 0, None, "u16", "MW0", Int(11), Int(77), true),
    ]
}

fn plant_yaml(slave: &Path, rest_port: u16, points: &[MatrixPoint]) -> String {
    let mut vars = String::new();
    let mut maps = String::new();
    for p in points {
        if p.writable {
            vars.push_str(&format!(
                "      - {{ id: {}, type: {}, kind: control, access: RW, owner: client, default: {} }}\n",
                p.label,
                p.model_ty,
                p.initial.yaml()
            ));
        } else {
            vars.push_str(&format!(
                "      - {{ id: {}, type: {}, kind: measurement, access: R, owner: source, default: {}, source: {{ constant: {{ value: {} }} }} }}\n",
                p.label,
                p.model_ty,
                p.initial.yaml(),
                p.initial.yaml()
            ));
        }
        let bit = p.bit.map(|b| format!(", bit: {b}")).unwrap_or_default();
        maps.push_str(&format!(
            "        - {{ point: devP.{}, area: {}, byte: {}{}, type: {} }}\n",
            p.label, p.area, p.byte, bit, p.ppi_ty
        ));
    }
    format!(
        r#"version: 1
plant: {{ id: s7ppi-plugin-e2e }}
simulation: {{ tick_ms: 50, clock: real }}
rest: {{ enabled: true, bind: "127.0.0.1:{rest_port}" }}
device_types:
  bench:
    variables:
{vars}devices:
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
{maps}"#,
        slave.display()
    )
}

fn device_children(points: &[MatrixPoint]) -> Vec<ChildSpec> {
    points
        .iter()
        .map(|p| child(p.label, p.addr, p.ppi_ty))
        .collect()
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

async fn setup(
    inst_id: &str,
    serial: &Path,
    children: Vec<ChildSpec>,
    timeout_ms: u64,
    retries: u8,
) -> Env {
    let data_dir = test_data_dir(&format!("s7ppi-sim-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let dev = rs_iot::types::DeviceSpec {
        label: "bench".into(),
        value: "devP".into(),
        children,
        slave_id: None,
    };
    let bindings =
        common::register_devices_as_models(&client, inst_id, "s7ppiClient", vec![dev]).await;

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
            "timeout_ms": timeout_ms,
            "retries": retries,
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

async fn wait_all(env: &Env, points: &[MatrixPoint], written: bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let mut missing = Vec::new();
        for p in points {
            let want = if written { p.written } else { p.initial };
            let actual = common::rtdata_value(&env.client, "devP", p.label).await;
            if !rtdata_matches(actual.clone(), want) {
                missing.push(format!("{}: want {want:?}, got {actual:?}", p.label));
            }
        }
        if missing.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "rtdata 未在期限内全部匹配（{} 项不匹配）:\n{}",
                missing.len(),
                missing.join("\n")
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_f64(env: &Env, tag: &str, pred: impl Fn(f64) -> bool) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(20);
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

async fn write_until_ok(env: &Env, devid: &str, data: serde_json::Value) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match write_and_ack(env, devid, data.clone()).await {
            Ok(()) => return,
            Err(e) if Instant::now() < deadline => {
                eprintln!("write retry（等待重连/恢复）: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(e) => panic!("20s 内写未成功: {e}"),
        }
    }
}

fn signal(pid: u32, sig: &str) {
    let status = Command::new("kill")
        .arg(format!("-{sig}"))
        .arg(pid.to_string())
        .status()
        .expect("run kill");
    assert!(status.success(), "kill -{sig} {pid} 失败: {status}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_sim_full_area_type_matrix_read_write() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let Some(pty) = common::spawn_pty_pair("s7ppi-matrix") else {
        return;
    };
    let points = matrix_points();
    let rest_port = free_port();
    let yaml = plant_yaml(&pty.slave, rest_port, &points);
    let Some(_sim) = spawn_sim_v2("s7ppi-matrix", &bin, &yaml, rest_port).await else {
        return;
    };
    let env = setup("matrix", &pty.master, device_children(&points), 1000, 3).await;

    // 读：全部 53 点的初值。
    wait_all(&env, &points, false).await;

    // 写：全部 51 个可写点（AI 只读），逐点写 + 插件写后回读校验。
    for p in points.iter().filter(|p| p.writable) {
        write_and_ack(
            &env,
            "devP",
            json!({"tag": p.label, "value": p.written.json()}),
        )
        .await
        .unwrap_or_else(|e| panic!("写 {} ({}) 失败: {e}", p.label, p.addr));
    }

    // 从站模型写回 + 下一拍重新读取后，rtdata 应全部变为写入值（AI 保持初值）。
    wait_all(&env, &points, true).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_sim_s_area_wide_types_read_write() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    // S 区只有 8 字节：主矩阵已放 bool/u8/i8/u16/i16；这里补 32 位三型（各占 4 字节）。
    let cases: [(&str, &str, &str, &str, Val, Val); 3] = [
        (
            "s_u32",
            "u32",
            "u32",
            "SD0",
            Val::Int(123_456_789),
            Val::Int(223_456_789),
        ),
        (
            "s_i32",
            "i32",
            "i32",
            "SD0",
            Val::Int(-123_456),
            Val::Int(-223_456),
        ),
        (
            "s_f32",
            "f32",
            "f32",
            "SD0",
            Val::Float(1.5),
            Val::Float(2.5),
        ),
    ];
    for (label, ty, ppi_ty, addr, initial, written) in cases {
        let Some(pty) = common::spawn_pty_pair(&format!("s7ppi-wide-{ty}")) else {
            return;
        };
        let points = vec![mp(
            label, "s", 0, None, ppi_ty, addr, initial, written, true,
        )];
        let rest = free_port();
        let yaml = plant_yaml(&pty.slave, rest, &points);
        let Some(_sim) = spawn_sim_v2(&format!("s7ppi-wide-{ty}"), &bin, &yaml, rest).await else {
            return;
        };
        let env = setup(
            &format!("s-wide-{ty}"),
            &pty.master,
            device_children(&points),
            1000,
            3,
        )
        .await;
        wait_all(&env, &points, false).await;
        write_and_ack(&env, "devP", json!({"tag": label, "value": written.json()}))
            .await
            .unwrap_or_else(|e| panic!("写 {label} ({addr}) 失败: {e}"));
        wait_all(&env, &points, true).await;
        teardown(env).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_sim_item_error_and_write_reject_keep_session() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let Some(pty) = common::spawn_pty_pair("s7ppi-exc") else {
        return;
    };
    let points = small_points();
    let rest_port = free_port();
    let yaml = plant_yaml(&pty.slave, rest_port, &points);
    let Some(_sim) = spawn_sim_v2("s7ppi-exc", &bin, &yaml, rest_port).await else {
        return;
    };
    // 未映射的 VW100 放在最前：若条目错误被误判为断链，后面的点永远读不到。
    let mut children = vec![child("bad", "VW100", "u16")];
    children.extend(device_children(&points));
    let env = setup("exc", &pty.master, children, 500, 3).await;

    wait_f64(&env, "vw0", |v| v == 7.0).await;
    wait_f64(&env, "mw0", |v| v == 11.0).await;
    assert!(
        common::rtdata_value(&env.client, "devP", "bad")
            .await
            .is_none(),
        "未映射点应被投递 Null（rtdata 不落值）"
    );

    // 写点表外越界地址（显式 kind）：从站回条目错误 0x0A，写回执应为 Err。
    let err = write_and_ack(
        &env,
        "devP",
        json!({"address": "VW200", "value": 1, "kind": "u16"}),
    )
    .await
    .expect_err("越界写应被从站拒绝");
    assert!(
        err.contains("0x0a") || err.contains("条目返回码"),
        "错误文本应含条目返回码 0x0a，实际: {err}"
    );

    // 会话仍可用：正常写 VW0 成功并读回。
    write_and_ack(&env, "devP", json!({"tag": "vw0", "value": 4660}))
        .await
        .expect("拒绝写后会话应仍可用");
    wait_f64(&env, "vw0", |v| v == 4660.0).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_sim_reconnects_after_slave_restart() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let dir = test_data_dir("s7ppi-sim-reconnect");
    std::fs::create_dir_all(&dir).expect("create reconnect dir");
    let link = dir.join("master.serial");

    let points = small_points();
    let Some(pty1) = common::spawn_pty_pair("s7ppi-rc1") else {
        return;
    };
    common::relink_pty(&link, &pty1.master).expect("relink pty1");
    let rest1 = free_port();
    let yaml1 = plant_yaml(&pty1.slave, rest1, &points);
    let Some(mut sim1) = spawn_sim_v2("s7ppi-rc1", &bin, &yaml1, rest1).await else {
        return;
    };
    let env = setup("reconnect", &link, device_children(&points), 500, 3).await;
    wait_f64(&env, "vw0", |v| v == 7.0).await;

    // 杀从站与 socat，重建 PTY 对并把稳定符号链接指向新 master，再起新从站。
    sim1.kill();
    drop(pty1);
    let Some(pty2) = common::spawn_pty_pair("s7ppi-rc2") else {
        return;
    };
    common::relink_pty(&link, &pty2.master).expect("relink pty2");
    let rest2 = free_port();
    let yaml2 = plant_yaml(&pty2.slave, rest2, &points);
    let Some(_sim2) = spawn_sim_v2("s7ppi-rc2", &bin, &yaml2, rest2).await else {
        return;
    };

    // 插件需重新 open 符号链接、重新 Setup，写命令成功即证明新会话已建立。
    write_until_ok(&env, "devP", json!({"tag": "vw0", "value": 4660})).await;
    wait_f64(&env, "vw0", |v| v == 4660.0).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_sim_recovers_after_slave_stalls() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let Some(pty) = common::spawn_pty_pair("s7ppi-stall") else {
        return;
    };
    let points = small_points();
    let rest_port = free_port();
    let yaml = plant_yaml(&pty.slave, rest_port, &points);
    let Some(sim) = spawn_sim_v2("s7ppi-stall", &bin, &yaml, rest_port).await else {
        return;
    };
    let env = setup("stall", &pty.master, device_children(&points), 300, 2).await;
    wait_f64(&env, "vw0", |v| v == 7.0).await;

    // 暂停从站进程：读超时 → 会话失效 → 下拍重连（Setup 也超时）；恢复后应自愈。
    let pid = sim.pid();
    signal(pid, "STOP");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    signal(pid, "CONT");

    write_until_ok(&env, "devP", json!({"tag": "vw0", "value": 4660})).await;
    wait_f64(&env, "vw0", |v| v == 4660.0).await;
    teardown(env).await;
}
