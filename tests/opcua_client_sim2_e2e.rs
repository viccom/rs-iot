//! opcuaClient 订阅 × simulator-v2 OPC UA 从站的跨仓守恒 e2e（D116 回归）。
//!
//! simulator-v2 扮演从站：`SIM2_SUB_DEVICES`（默认 100）台设备 × 100 点，
//! `tick_ms: 1000`，每拍全部点位 +1（ramp，值即 tick 序号）。rs-iot `opcuaClient`
//! 以生产默认参数订阅（`publishing_interval_ms=1000`、`queue_size=1`），经真实
//! UA TCP 链路把通知送进 pipeline；`Counter` Processor 累加到达的 Sample 值数。
//!
//! 守恒账：`expected = 探针点（dev_00000.p0000）的值跨度 × 订阅点数`。ramp 每
//! tick +1，探针收到的 min..max 就是它实际经历的 tick 数；同一订阅里所有点位
//! 同拍同发，所以全部点位应到达同样多的值。丢失 = 1 − delivered/expected。
//! 该口径不依赖墙钟窗口与 tick 边界对齐，边界误差为 0。
//!
//! 修复前（vendor `run_subscription_ticks` 用唤醒时刻判发布间隔）：1000 ms 发布
//! 滑成 1000/1100 ms 交替，60 s 只发 56 拍 → 1K/10K 恒定 93.33%，100K 92.84%。
//! 修复后（用 `tick.tick().await` 的调度时刻）：全部 100%。
//!
//! 夹具：`SIMULATOR_V2_BIN` → `../simulator-v2/target/release/simulator` →
//! `../simulator-v2/target/debug/simulator`。缺失时按 `common::skip_or_fail`
//! 规则 SKIP（`RS_IOT_REQUIRE_TEST_FIXTURE=1` 时判红）。
#![cfg(feature = "opcua")]

mod common;

use async_trait::async_trait;
use common::test_data_dir;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::types::{
    AppType, ChildSpec, DeviceSpec, HostKind, Hwid, InstConfig, PluginName, Sample, SampleValue,
};
use serde_json::json;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

const POINTS_PER_DEVICE: usize = 100;
const PROBE_DEVICE: &str = "dev_00000";
const PROBE_POINT: &str = "p0000";

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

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
        "simulator-v2 二进制不存在（{root:?}）；先 cd ../simulator-v2 && cargo build -j 2 --release"
    ));
    None
}

/// 夹具：`devices` 台设备 × `POINTS_PER_DEVICE` 点，ramp 每 tick +1（u32，值即序号）。
fn plant_yaml(devices: usize) -> String {
    let mut s = String::from(
        "version: 1\nplant: { id: opcua-loss-e2e }\nsimulation: { tick_ms: 1000, clock: real, epoch_ms: 0, seed: 1 }\nrest: { enabled: false }\nlog: { level: error }\n",
    );
    s.push_str("device_types:\n  bench:\n    variables:\n");
    for i in 0..POINTS_PER_DEVICE {
        s.push_str(&format!(
            "      - {{ id: p{i:04}, type: u32, kind: measurement, access: R, owner: source, unit: u, source: {{ ramp: {{ step: 1, min: 0, max: 2000000000 }} }}, bindings: {{ opcua: {{}} }} }}\n"
        ));
    }
    s.push_str("devices:\n");
    for d in 0..devices {
        s.push_str(&format!("  - {{ id: dev_{d:05}, type: bench }}\n"));
    }
    s.push_str(
        "drivers:\n  ua1:\n    protocol: opcua\n    enabled: true\n    bind: \"127.0.0.1:0\"\n    devices: ['*']\n    options: {}\n",
    );
    s
}

struct SimV2Guard {
    child: Child,
    dir: PathBuf,
}

impl Drop for SimV2Guard {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 起 simulator-v2 子进程，解析 stdout 的 `[simulator] opcua ua1 listening on <addr>`
/// 拿实际端口（配置写 `127.0.0.1:0`，避免与并行测试抢端口）。
async fn spawn_simulator(devices: usize) -> Option<(SimV2Guard, String)> {
    let bin = simulator_v2_bin()?;
    let dir = test_data_dir("sim2-opcua-loss");
    std::fs::create_dir_all(dir.join("scripts")).expect("mkdir scripts");
    std::fs::create_dir_all(dir.join("types")).expect("mkdir types");
    let plant = dir.join("plant.yaml");
    std::fs::write(&plant, plant_yaml(devices)).expect("write plant.yaml");
    let log_path = dir.join("sim.log");
    let log = std::fs::File::create(&log_path).expect("create sim.log");

    let mut child = Command::new(&bin)
        .arg("run")
        .arg(&plant)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .kill_on_drop(true)
        .spawn()
        .unwrap_or_else(|e| panic!("spawn simulator-v2 {bin:?}: {e}"));
    let stdout = child.stdout.take().expect("piped stdout");
    let guard = SimV2Guard { child, dir };

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut lines = BufReader::new(stdout).lines();
    let mut endpoint = None;
    loop {
        if Instant::now() >= deadline {
            panic!("simulator-v2 60s 内未就绪（{plant:?}）");
        }
        match lines.next_line().await {
            Ok(Some(line)) => {
                if let Some(addr) = line.strip_prefix("[simulator] opcua ua1 listening on ") {
                    let addr = addr.split_whitespace().next().unwrap_or_default();
                    endpoint = Some(format!("opc.tcp://{addr}"));
                }
                if line.starts_with("[simulator] ready:") {
                    break;
                }
            }
            Ok(None) => panic!("simulator-v2 提前退出（{plant:?}）"),
            Err(e) => panic!("read simulator-v2 stdout: {e}"),
        }
    }
    Some((guard, endpoint.expect("opcua bind line")))
}

/// 累加到达 pipeline 的值数；并记录探针点的值跨度（min..max = 经历的 tick 数）。
struct Counter {
    values: AtomicU64,
    probe: Mutex<Option<(i64, i64)>>,
}

#[async_trait]
impl Processor for Counter {
    async fn process(&self, sample: Sample) -> Option<Sample> {
        self.values
            .fetch_add(sample.values.len() as u64, Ordering::Relaxed);
        if sample.devid == PROBE_DEVICE {
            if let Some(v) = sample.values.get(PROBE_POINT) {
                let v = match v {
                    SampleValue::Int(i) => *i,
                    SampleValue::UInt(u) => *u as i64,
                    SampleValue::Float(f) => *f as i64,
                    _ => i64::MIN,
                };
                if v != i64::MIN {
                    let mut probe = self.probe.lock().unwrap();
                    *probe = Some(match *probe {
                        Some((min, max)) => (min.min(v), max.max(v)),
                        None => (v, v),
                    });
                }
            }
        }
        None
    }
}

fn opcua_app(endpoint: &str) -> serde_json::Value {
    json!({
        "endpoint": endpoint,
        "acquisition_mode": "subscription",
        "publishing_interval_ms": env_u64("SIM2_PUBLISHING_MS", 1000),
        "sampling_interval_ms": env_u64("SIM2_SAMPLING_MS", 0),
        "queue_size": env_u64("SIM2_QUEUE_SIZE", 1),
        "subscription_watchdog_secs": 60,
        "request_timeout_ms": 5000,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opcua_subscription_conserves_every_source_tick() {
    let devices = env_u64("SIM2_SUB_DEVICES", 100) as usize;
    let seconds = env_u64("SIM2_SECONDS", 30);
    let points = devices * POINTS_PER_DEVICE;
    let Some((_sim, endpoint)) = spawn_simulator(devices).await else {
        return;
    };

    let data_dir = test_data_dir("sim2-opcua-loss-lux");
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

    let device_specs: Vec<DeviceSpec> = (0..devices)
        .map(|d| DeviceSpec {
            label: format!("dev_{d:05}"),
            value: format!("dev_{d:05}"),
            children: (0..POINTS_PER_DEVICE)
                .map(|i| ChildSpec {
                    label: format!("p{i:04}"),
                    value: format!("ns=2;s=Devices/dev_{d:05}/p{i:04}"),
                    r#type: "u32".into(),
                    props: None,
                })
                .collect(),
            slave_id: None,
        })
        .collect();
    // 批量注册：逐条 `set_model`/`set_device` 每写都全量重建 effective 缓存，
    // 10 万点夹具要十几分钟（O(n²)），批量写 + 末尾一次 reload 语义等价。
    let bindings =
        common::register_devices_as_models_bulk(&client, "sim2_opcua", "opcuaClient", device_specs)
            .await;

    let shutdown = CancellationToken::new();
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown: shutdown.clone(),
        ctl_registry: CtlRegistry::new(Arc::new(rs_iot::process_metrics::ProcessMetrics::new())),
        bridge_registry: BridgeRegistry::new(),
        metrics: Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let counter = Arc::new(Counter {
        values: AtomicU64::new(0),
        probe: Mutex::new(None),
    });
    let (hub_tx, hub_rx) = tokio::sync::mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(ctx.clone(), hub_tx));
    let pipeline = tokio::spawn(rs_iot::pipeline::run(
        ctx,
        hub_rx,
        counter.clone(),
        1,
        shutdown.child_token(),
    ));

    let inst = InstConfig {
        inst_id: "sim2_opcua".into(),
        inst_name: "it opcua sim2".into(),
        app_code: PluginName::new("opcuaClient"),
        app_type: AppType::South,
        auto_start: false,
        app_config: opcua_app(&endpoint),
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start opcuaClient");

    // 等订阅建立、首批首值到达；再让链路稳定一个发布周期。
    let deadline = Instant::now() + Duration::from_secs(60);
    while counter.values.load(Ordering::Relaxed) < points as u64 {
        assert!(
            Instant::now() < deadline,
            "60s 内未收到首批 {} 个值（endpoint {endpoint}）",
            points
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // 计量窗口：清零后跑 seconds 秒。
    counter.values.store(0, Ordering::Relaxed);
    *counter.probe.lock().unwrap() = None;
    let started = Instant::now();
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    let elapsed = started.elapsed().as_secs_f64();

    let delivered = counter.values.load(Ordering::Relaxed);
    let span = counter
        .probe
        .lock()
        .unwrap()
        .map(|(min, max)| (max - min + 1) as u64)
        .expect("probe point never arrived");
    let expected = span * points as u64;
    let ratio_pct = delivered as f64 / expected as f64 * 100.0;
    println!(
        "OPCUA loss e2e: {devices} devices x {POINTS_PER_DEVICE} points, {seconds}s window ({elapsed:.2}s): \
         probe span {span} ticks, delivered {delivered} / expected {expected} = {ratio_pct:.4}%"
    );
    assert!(
        delivered >= expected * 995 / 1000,
        "订阅链路丢值：{delivered} / {expected} = {ratio_pct:.4}%（<99.5%）； \
         发布节拍又滑拍了（见 simulator-v2 vendor/async-opcua-server/PATCH.md 变更 2）"
    );

    shutdown.cancel();
    let _ = pipeline.await;
    mgr.stop_all().await;
    common::stop_lux(handle).await;
}
