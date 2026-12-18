#![cfg(feature = "dlt645")]
//! dlt645Client 对 **simulator-v2 的 `dlt645` 从站** 的跨仓插件级 e2e（T3.2f）。
//!
//! 覆盖：
//! - **DI 格式全矩阵读 + 可写参数全宽度写**：电能量（4B/5B）、最大需量（str/f32 双解码）、
//!   电压/电流/功率/功率因数/频率、扩展变量（1/2/3/4 字节及有符号/无符号/小数组合）、
//!   BCD 数字串（3/4/5/6/7 字节）、ASCII（4/6/10/16/32 字节）、参变量（1/2/3 字节 BCD）
//!   全部经真从站读入 rtdata，再写 1B/2B/3B 三个可写参数并读回；
//! - **异常路径**：错误密码 ERR=0x04 保持会话、未映射 DI ERR=0x02 投递 Null、
//!   模型拒绝写（源点）ERR=0x04 后同会话仍可写可读；
//! - **断链恢复**：从站进程重启后插件自动重连并恢复读写；
//! - **串口面**：`transport: rtu` 的 simulator-v2 从站经 socat PTY 与 `dlt645Client`
//!   串口模式（2400 8E1）互通（unix）。
//!
//! 夹具：`SIMULATOR_V2_BIN` → `../simulator-v2/target/release/simulator` →
//! `../simulator-v2/target/debug/simulator`。二进制必须带 `dlt645` feature 构建；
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
use std::collections::BTreeSet;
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
        "simulator-v2 二进制不存在（{root:?}）；先 cd ../simulator-v2 && cargo build -j 2 --features dlt645"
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

#[derive(Debug, Clone, PartialEq)]
enum Expected {
    Float(f64),
    UInt(u64),
    Str(String),
}

impl Expected {
    fn yaml(&self) -> String {
        match self {
            Self::Float(value) => format!("{value}"),
            Self::UInt(value) => value.to_string(),
            Self::Str(text) => serde_json::to_string(text).expect("string JSON"),
        }
    }

    fn matches(&self, actual: Option<serde_json::Value>) -> bool {
        let Some(text) = actual.as_ref().and_then(|value| value.as_str()) else {
            return false;
        };
        match self {
            Self::Float(want) => text
                .parse::<f64>()
                .ok()
                .is_some_and(|got| (got - want).abs() <= 1e-6 * want.abs().max(1.0)),
            Self::UInt(want) => text
                .parse::<f64>()
                .ok()
                .is_some_and(|got| (got - *want as f64).abs() < 1e-6),
            Self::Str(want) => text == want,
        }
    }
}

#[derive(Debug, Clone)]
struct DiPoint {
    /// rs-iot 点位标签（rtdata 的 tag）。
    label: &'static str,
    /// 规范 DI 字符串 `DI3 DI2 DI1 DI0`。
    di: &'static str,
    /// rs-iot 点位类型（地址串 `:type` 段）。
    rs_type: &'static str,
    /// simulator-v2 模型变量类型。
    model_type: &'static str,
    initial: Expected,
    /// `Some` 表示可写参数（写入后的期望值与写入命令值）。
    written: Option<Expected>,
}

impl DiPoint {
    fn writable(&self) -> bool {
        self.written.is_some()
    }
}

/// 覆盖 address.rs 支持的全部 DI 格式族：
/// - Bcd：1/2/3/4/5 字节 × 有/无符号 × 0..4 位小数；
/// - BcdDigits：3/4/5/6/7 字节（字符串保留前导 0）；
/// - Ascii：4/6/10/16/32 字节；
/// - DemandTime：str 与 f32 两种客户端解码；
/// - 参变量：只读 BCD 与 1/2/3 字节可写 BCD。
fn matrix_points() -> Vec<DiPoint> {
    use Expected::{Float, Str, UInt};
    vec![
        // 电能量族
        DiPoint {
            label: "energy",
            di: "00010000",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(123456.78),
            written: None,
        },
        DiPoint {
            label: "rate_energy",
            di: "00010001",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(10.25),
            written: None,
        },
        DiPoint {
            label: "energy_5b",
            di: "00600000",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(12345.6789),
            written: None,
        },
        // 最大需量：同一 DI 既按 str 也按 f32 解码
        DiPoint {
            label: "demand_str",
            di: "01010000",
            rs_type: "str",
            model_type: "string",
            initial: Str("12.3456,2612161930".into()),
            written: None,
        },
        DiPoint {
            label: "demand_f32",
            di: "01010000",
            rs_type: "f32",
            model_type: "string",
            initial: Float(12.3456),
            written: None,
        },
        // 变量族：电压/电流/功率/功率因数/频率
        DiPoint {
            label: "voltage",
            di: "02010100",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(220.5),
            written: None,
        },
        DiPoint {
            label: "current",
            di: "02020100",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(-12.345),
            written: None,
        },
        DiPoint {
            label: "power",
            di: "02030000",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(1.2345),
            written: None,
        },
        DiPoint {
            label: "pf",
            di: "02060000",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(0.987),
            written: None,
        },
        DiPoint {
            label: "freq",
            di: "02800002",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(50.0),
            written: None,
        },
        // 扩展变量族：各宽度/符号/小数位
        DiPoint {
            label: "var_4b_u0",
            di: "0280000A",
            rs_type: "u32",
            model_type: "u32",
            initial: UInt(12_345_678),
            written: None,
        },
        DiPoint {
            label: "var_4b_u4",
            di: "0280000B",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(1234.5678),
            written: None,
        },
        DiPoint {
            label: "var_3b_u4",
            di: "02800003",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(12.3456),
            written: None,
        },
        DiPoint {
            label: "var_2b_s3",
            di: "0280000C",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(-1.234),
            written: None,
        },
        DiPoint {
            label: "var_2b_s1",
            di: "02800007",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(-12.5),
            written: None,
        },
        DiPoint {
            label: "var_4b_u4_alt",
            di: "02800020",
            rs_type: "f32",
            model_type: "f32",
            initial: Float(5678.1234),
            written: None,
        },
        DiPoint {
            label: "var_2b_u0",
            di: "02800022",
            rs_type: "u16",
            model_type: "u16",
            initial: UInt(1234),
            written: None,
        },
        DiPoint {
            label: "var_1b_u0",
            di: "02800023",
            rs_type: "u16",
            model_type: "u16",
            initial: UInt(99),
            written: None,
        },
        DiPoint {
            label: "var_3b_u0",
            di: "02800024",
            rs_type: "u32",
            model_type: "u32",
            initial: UInt(123_456),
            written: None,
        },
        // 参变量族：BCD 数字串（3/4/5/6/7 字节）
        DiPoint {
            label: "digits_3",
            di: "04000102",
            rs_type: "str",
            model_type: "string",
            initial: Str("000123".into()),
            written: None,
        },
        DiPoint {
            label: "digits_4",
            di: "04000101",
            rs_type: "str",
            model_type: "string",
            initial: Str("20260901".into()),
            written: None,
        },
        DiPoint {
            label: "digits_5",
            di: "04000106",
            rs_type: "str",
            model_type: "string",
            initial: Str("0000123456".into()),
            written: None,
        },
        DiPoint {
            label: "meter_no",
            di: "04000402",
            rs_type: "str",
            model_type: "string",
            initial: Str("123456789012".into()),
            written: None,
        },
        DiPoint {
            label: "digits_7",
            di: "0400010C",
            rs_type: "str",
            model_type: "string",
            initial: Str("01234567890123".into()),
            written: None,
        },
        // 参变量族：ASCII（4/6/10/16/32 字节，尾零/空格由客户端裁掉）
        DiPoint {
            label: "ascii_32",
            di: "04000403",
            rs_type: "str",
            model_type: "string",
            initial: Str("SIM-645".into()),
            written: None,
        },
        DiPoint {
            label: "ascii_6",
            di: "04000404",
            rs_type: "str",
            model_type: "string",
            initial: Str("AB12CD".into()),
            written: None,
        },
        DiPoint {
            label: "ascii_4",
            di: "04000407",
            rs_type: "str",
            model_type: "string",
            initial: Str("A1B2".into()),
            written: None,
        },
        DiPoint {
            label: "ascii_10",
            di: "0400040B",
            rs_type: "str",
            model_type: "string",
            initial: Str("SIM-645-10".into()),
            written: None,
        },
        DiPoint {
            label: "ascii_16",
            di: "0400040D",
            rs_type: "str",
            model_type: "string",
            initial: Str("SIMULATOR-645-16".into()),
            written: None,
        },
        // 参变量族：只读 2 字节 BCD 与三种可写 BCD 宽度
        DiPoint {
            label: "param_ro_2b",
            di: "04000105",
            rs_type: "u16",
            model_type: "u16",
            initial: UInt(42),
            written: None,
        },
        DiPoint {
            label: "period_1b",
            di: "04000103",
            rs_type: "u16",
            model_type: "u16",
            initial: UInt(1),
            written: Some(UInt(15)),
        },
        DiPoint {
            label: "period_2b",
            di: "04000205",
            rs_type: "u16",
            model_type: "u16",
            initial: UInt(100),
            written: Some(UInt(1234)),
        },
        DiPoint {
            label: "period_3b",
            di: "04000306",
            rs_type: "u32",
            model_type: "u32",
            initial: UInt(7),
            written: Some(UInt(123_456)),
        },
    ]
}

fn device_children(points: &[DiPoint]) -> Vec<ChildSpec> {
    points
        .iter()
        .map(|point| ChildSpec {
            label: point.label.into(),
            value: format!("dlt645:{}:{}", point.di, point.rs_type),
            r#type: point.rs_type.into(),
            props: None,
        })
        .collect()
}

fn matrix_plant(
    rest_port: u16,
    driver_bind: &str,
    serial: Option<&Path>,
    points: &[DiPoint],
) -> String {
    let mut variables = String::new();
    let mut mappings = String::new();
    let mut seen = BTreeSet::new();
    for point in points {
        if !seen.insert(point.di) {
            continue;
        }
        let initial = point.initial.yaml();
        if point.writable() {
            variables.push_str(&format!(
                "      - {{ id: {}, type: {}, kind: configuration, access: RW, owner: client, default: {initial} }}\n",
                point.label, point.model_type
            ));
        } else {
            variables.push_str(&format!(
                "      - {{ id: {}, type: {}, kind: measurement, access: R, owner: source, default: {initial}, source: {{ constant: {{ value: {initial} }} }} }}\n",
                point.label, point.model_type
            ));
        }
        mappings.push_str(&format!(
            "        - {{ point: devM.{}, di: \"{}\" }}\n",
            point.label, point.di
        ));
    }
    let driver = if let Some(serial) = serial {
        format!(
            "  dlt_1:\n    protocol: dlt645\n    bind: \"{}\"\n    devices: [devM]\n    options:\n      transport: rtu\n      baud: 2400\n      data_bits: 8\n      stop_bits: 1\n      parity: even\n      station: \"111111111111\"\n      password: \"04000000\"\n      mappings:\n{mappings}",
            serial.display()
        )
    } else {
        format!(
            "  dlt_1:\n    protocol: dlt645\n    bind: \"{driver_bind}\"\n    devices: [devM]\n    options:\n      station: \"111111111111\"\n      password: \"04000000\"\n      mappings:\n{mappings}"
        )
    };
    format!(
        "version: 1\nplant: {{ id: dlt645-plugin-e2e }}\nsimulation: {{ tick_ms: 50, clock: real }}\nrest: {{ enabled: true, bind: \"127.0.0.1:{rest_port}\" }}\ndevice_types:\n  meter:\n    variables:\n{variables}devices:\n  - {{ id: devM, type: meter }}\ndrivers:\n{driver}"
    )
}

async fn spawn_sim_v2(name: &str, bin: &Path, yaml: &str, ready_port: u16) -> Option<SimV2Guard> {
    let dir = test_data_dir(&format!("simv2-dlt645-{name}"));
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
            "simulator-v2 无法加载 dlt645 配置（是否未启用 dlt645 feature？）: {}",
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

async fn setup(inst_id: &str, transport_cfg: serde_json::Value, children: Vec<ChildSpec>) -> Env {
    let data_dir = test_data_dir(&format!("dlt645-sim-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let dev = rs_iot::types::DeviceSpec {
        label: "meter".into(),
        value: "devM".into(),
        children,
        slave_id: None,
    };
    let bindings =
        common::register_devices_as_models(&client, inst_id, "dlt645Client", vec![dev]).await;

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
        "station": "111111111111",
        "period": 1,
        "timeout_ms": 500,
        "preamble": true,
        "password": "04000000",
        "operator": "00000000",
        "verify_write": true,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), transport_cfg.as_object()) {
        for (key, value) in src {
            dst.insert(key.clone(), value.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it dlt645 simulator-v2".into(),
        app_code: PluginName::new("dlt645Client"),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start dlt645");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
        inst: inst_id.to_string(),
    }
}

fn tcp_transport(port: u16) -> serde_json::Value {
    json!({
        "transport": "tcp",
        "endpoint": format!("127.0.0.1:{port}"),
    })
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

async fn wait_all(env: &Env, points: &[DiPoint], written: bool) {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let mut missing = Vec::new();
        for point in points {
            let want = if written {
                point.written.as_ref().unwrap_or(&point.initial)
            } else {
                &point.initial
            };
            let actual = common::rtdata_value(&env.client, "devM", point.label).await;
            if !want.matches(actual.clone()) {
                missing.push(format!("{}: want {want:?}, got {actual:?}", point.label));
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

async fn wait_f64(env: &Env, tag: &str, want: f64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = common::rtdata_f64(&env.client, "devM", tag).await {
            if (value - want).abs() <= 1e-6 * want.abs().max(1.0) {
                return;
            }
        }
        if Instant::now() > deadline {
            panic!(
                "rtdata devM.{tag} 未在期限内达到 {want}（最后值 {:?}）",
                common::rtdata_f64(&env.client, "devM", tag).await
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
            Err(error) if Instant::now() < deadline => {
                eprintln!("write retry（等待重连/恢复）: {error}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(error) => panic!("20s 内写未成功: {error}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_sim_full_di_matrix_read_write() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let points = matrix_points();
    let rest = free_port();
    let endpoint = free_port();
    let yaml = matrix_plant(rest, &format!("127.0.0.1:{endpoint}"), None, &points);
    let Some(_sim) = spawn_sim_v2("matrix", &bin, &yaml, rest).await else {
        return;
    };
    let env = setup("matrix", tcp_transport(endpoint), device_children(&points)).await;

    wait_all(&env, &points, false).await;

    for point in points.iter().filter(|point| point.writable()) {
        let value = match point.written.as_ref().expect("writable point") {
            Expected::UInt(value) => json!(value),
            other => panic!(
                "unexpected writable expectation for {}: {other:?}",
                point.label
            ),
        };
        write_and_ack(&env, "devM", json!({ "tag": point.label, "value": value }))
            .await
            .unwrap_or_else(|error| panic!("写 {} (DI {}) 失败: {error}", point.label, point.di));
    }
    wait_all(&env, &points, true).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_sim_wrong_password_and_unmapped_di_keep_session() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let points = vec![
        DiPoint {
            label: "voltage",
            di: "02010100",
            rs_type: "f32",
            model_type: "f32",
            initial: Expected::Float(220.5),
            written: None,
        },
        DiPoint {
            label: "period",
            di: "04000103",
            rs_type: "u16",
            model_type: "u16",
            initial: Expected::UInt(1),
            written: Some(Expected::UInt(15)),
        },
    ];
    let rest = free_port();
    let endpoint = free_port();
    let yaml = matrix_plant(rest, &format!("127.0.0.1:{endpoint}"), None, &points);
    let Some(_sim) = spawn_sim_v2("wrong-password", &bin, &yaml, rest).await else {
        return;
    };

    // 客户端密码故意与从站（04000000）不同，并多挂一个未映射 DI。
    let mut children = vec![ChildSpec {
        label: "unmapped".into(),
        value: "dlt645:02010200:f32".into(),
        r#type: "f32".into(),
        props: None,
    }];
    children.extend(device_children(&points));
    let mut transport = tcp_transport(endpoint);
    transport["password"] = json!("00000000");
    let env = setup("wrong-password", transport, children).await;

    wait_f64(&env, "voltage", 220.5).await;
    assert!(
        common::rtdata_value(&env.client, "devM", "unmapped")
            .await
            .is_none(),
        "未映射 DI 应被投递 Null（rtdata 不落值）"
    );

    let error = write_and_ack(&env, "devM", json!({ "tag": "period", "value": 15 }))
        .await
        .expect_err("密码错必须返回异常应答");
    assert!(
        error.contains("ERR=0x04") && error.contains("密码错/未授权"),
        "错误文本应含 ERR=0x04：{error}"
    );
    // 异常应答不拆链路：后续采集仍能拿到值。
    tokio::time::sleep(Duration::from_millis(1200)).await;
    wait_f64(&env, "voltage", 220.5).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_sim_rejected_write_keeps_session_and_next_write_works() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let rest = free_port();
    let endpoint = free_port();
    // 04000103 映射到只读源点（DI 可写但模型拒绝）；04000205 映射到可写点。
    let yaml = format!(
        r#"version: 1
plant: {{ id: dlt645-reject }}
simulation: {{ tick_ms: 50, clock: real }}
rest: {{ enabled: true, bind: "127.0.0.1:{rest}" }}
device_types:
  meter:
    variables:
      - {{ id: voltage, type: f32, kind: measurement, access: R, owner: source, default: 220.5,
          source: {{ constant: {{ value: 220.5 }} }} }}
      - {{ id: rejected, type: u16, kind: measurement, access: R, owner: source, default: 1,
          source: {{ constant: {{ value: 1 }} }} }}
      - {{ id: accepted, type: u16, kind: configuration, access: RW, owner: client, default: 100 }}
devices:
  - {{ id: devM, type: meter }}
drivers:
  dlt_1:
    protocol: dlt645
    bind: "127.0.0.1:{endpoint}"
    devices: [devM]
    options:
      station: "111111111111"
      password: "04000000"
      mappings:
        - {{ point: devM.voltage, di: "02010100" }}
        - {{ point: devM.rejected, di: "04000103" }}
        - {{ point: devM.accepted, di: "04000205" }}
"#
    );
    let Some(_sim) = spawn_sim_v2("model-reject", &bin, &yaml, rest).await else {
        return;
    };
    let children = vec![
        child("voltage", "dlt645:02010100:f32", "f32"),
        child("rejected", "dlt645:04000103:u16", "u16"),
        child("accepted", "dlt645:04000205:u16", "u16"),
    ];
    let env = setup("model-reject", tcp_transport(endpoint), children).await;
    wait_f64(&env, "voltage", 220.5).await;
    wait_f64(&env, "accepted", 100.0).await;

    let error = write_and_ack(&env, "devM", json!({ "tag": "rejected", "value": 15 }))
        .await
        .expect_err("模型只读点写入必须被从站拒绝");
    assert!(
        error.contains("ERR=0x04") && error.contains("密码错/未授权"),
        "错误文本应含 ERR=0x04：{error}"
    );

    // 同会话下一次写仍成功，证明显式异常没有拆链路或污染状态。
    write_and_ack(&env, "devM", json!({ "tag": "accepted", "value": 1234 }))
        .await
        .expect("拒绝写后会话应仍可用");
    wait_f64(&env, "accepted", 1234.0).await;
    wait_f64(&env, "voltage", 220.5).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_sim_reconnects_after_slave_restart() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let points = vec![
        DiPoint {
            label: "voltage",
            di: "02010100",
            rs_type: "f32",
            model_type: "f32",
            initial: Expected::Float(220.5),
            written: None,
        },
        DiPoint {
            label: "period",
            di: "04000103",
            rs_type: "u16",
            model_type: "u16",
            initial: Expected::UInt(1),
            written: Some(Expected::UInt(15)),
        },
    ];
    let rest1 = free_port();
    let endpoint = free_port();
    let yaml = matrix_plant(rest1, &format!("127.0.0.1:{endpoint}"), None, &points);
    let Some(mut sim1) = spawn_sim_v2("reconnect-1", &bin, &yaml, rest1).await else {
        return;
    };
    let env = setup(
        "reconnect",
        tcp_transport(endpoint),
        device_children(&points),
    )
    .await;
    wait_f64(&env, "voltage", 220.5).await;

    sim1.kill();
    let rest2 = free_port();
    let yaml2 = matrix_plant(rest2, &format!("127.0.0.1:{endpoint}"), None, &points);
    let Some(_sim2) = spawn_sim_v2("reconnect-2", &bin, &yaml2, rest2).await else {
        return;
    };

    write_until_ok(&env, "devM", json!({ "tag": "period", "value": 15 })).await;
    wait_f64(&env, "period", 15.0).await;
    teardown(env).await;
}

fn child(label: &str, value: &str, ty: &str) -> ChildSpec {
    ChildSpec {
        label: label.into(),
        value: value.into(),
        r#type: ty.into(),
        props: None,
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_sim_serial_pty_end_to_end() {
    let Some(bin) = simulator_v2_bin() else {
        return;
    };
    let Some(pty) = common::spawn_pty_pair("dlt645-sim-serial") else {
        return;
    };
    let points = vec![
        DiPoint {
            label: "voltage",
            di: "02010100",
            rs_type: "f32",
            model_type: "f32",
            initial: Expected::Float(220.5),
            written: None,
        },
        DiPoint {
            label: "period",
            di: "04000103",
            rs_type: "u16",
            model_type: "u16",
            initial: Expected::UInt(1),
            written: Some(Expected::UInt(15)),
        },
    ];
    let rest = free_port();
    let yaml = matrix_plant(rest, "", Some(&pty.slave), &points);
    let Some(_sim) = spawn_sim_v2("serial", &bin, &yaml, rest).await else {
        return;
    };
    let transport = json!({
        "transport": "serial",
        "serial": pty.master.display().to_string(),
        "baud": 2400,
        "data_bits": 8,
        "parity": "even",
        "stop_bits": 1,
    });
    let env = setup("serial", transport, device_children(&points)).await;
    wait_f64(&env, "voltage", 220.5).await;
    write_until_ok(&env, "devM", json!({ "tag": "period", "value": 15 })).await;
    wait_f64(&env, "period", 15.0).await;
    teardown(env).await;
}
