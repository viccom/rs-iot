//! 集成测试公共 helper。
//!
//! 所有测试用**独立 data_dir + 端口 0（OS 自动分配）**启动 lux，
//! 保证测试并行不冲突、不污染仓库 `./data/`。
//!
//! 本模块是全部测试 binary 的共享工具箱：各 binary 按需引用部分函数，未引用
//! 方在 dead_code 检测下呈"未使用"（每 binary 独立编译判定——expect 会在
//! 使用方 binary 误报 unused expectation，故文件级 allow；生产代码不适用本
//! 惯例，见 CLAUDE.md 编码约定）。
#![allow(dead_code)]

use rs_iot::config::{AppConfig, LuxConfig};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;

/// 进程内唯一序号：`SystemTime` 分辨率不足时（同微秒内并发调用）仍保证目录名不撞。
/// 曾致 `events_e2e` 偶发 `Resource temporarily unavailable`（同 binary 内多测试
/// 同时起 lux；2026-11-01 修复）。
static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// 为测试创建独立 data_dir（临时目录，按 name 隔离）。
///
/// lux ≥0.37.1 对 data_dir 持排他锁——同名目录并发打开直接 AlreadyExists 拒启。
/// 因此每次调用都拼 pid + 纳秒时钟 + 进程内序号保证唯一（时钟分辨率不足时序号兜底）；
/// 同测试内跨 start/stop 重启复用**同一 PathBuf 变量**（kill 恢复/持久化类用例的既有
/// 惯例），不重复调用本函数。
pub fn test_data_dir(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "rsiot-it-{name}-{}-{nanos}-{seq}",
        std::process::id()
    ))
}
/// [`test_data_dir`] 的别名（master 线测试如 `lua_api_e2e` 的调用名；
/// ours 实现本就每次调用唯一，语义等价直接转发）。
pub fn unique_test_data_dir(name: &str) -> PathBuf {
    test_data_dir(name)
}

/// 启动测试 lux 实例：端口 0 由 OS 分配（见 lux `ServerConfig::port` 文档），
/// data_dir 指向临时目录。返回 (handle, client)。
pub async fn start_lux(data_dir: &str) -> (lux::ServerHandle, lux::EmbeddedClient) {
    let cfg = AppConfig {
        lux: LuxConfig {
            port: 0,
            data_dir: data_dir.to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    let lux_cfg = rs_iot::db::build_lux_config(&cfg);
    let handle = lux::run_with_config(lux_cfg)
        .await
        .expect("test lux should start");
    let client = handle.client();
    (handle, client)
}

/// 优雅关闭 lux（内部先 SAVE 再 shutdown）。**不清理 data_dir**——临时目录的清理
/// 责任在调用方：复用目录的套件（real_chain 模式）起跑前先整删（见
/// lua_transform_e2e `real_chain` 先例）；且 Windows 上 lux 句柄释放有延迟，关闭后
/// 立即删除也可能失败，故不在本 helper 内顺带删。
pub async fn stop_lux(handle: lux::ServerHandle) {
    let _ = rs_iot::db::shutdown_lux(handle).await;
}

/// M-2 模型驱动建实例 helper：旧形态点表（DeviceSpec）注册为隐式模型 + devreg
/// 设备，返回绑定列表（实例 `devices` 字段直接使用）。
///
/// 内部复用 `model::migrate::convert`（tag 名/地址语义与生产迁移完全一致：
/// 地址类插件[modbus/opcua/s7/eip] addr 原样 + tag 名=label；纯软 addr=None）。
/// 注册后 effective 缓存自动刷新（store 写路径）。
pub async fn register_devices_as_models(
    client: &lux::EmbeddedClient,
    inst_id: &str,
    app_code: &str,
    devices: Vec<rs_iot::types::DeviceSpec>,
) -> Vec<rs_iot::types::DeviceBinding> {
    use rs_iot::model::migrate::{convert, LegacyDevice, LegacyInst};
    let legacy = LegacyInst {
        inst_id: inst_id.to_string(),
        app_code: app_code.to_string(),
        devices: devices
            .into_iter()
            .map(|d| LegacyDevice {
                value: d.value,
                children: d.children,
                slave_id: d.slave_id,
            })
            .collect(),
    };
    let outcome = convert(&legacy);
    for m in &outcome.models {
        rs_iot::model::store::set_model(client, m)
            .await
            .expect("set_model");
    }
    for d in &outcome.devices {
        rs_iot::model::store::set_device(client, d)
            .await
            .expect("set_device");
    }
    outcome.bindings
}

/// 轮询等待 lux Hash field 的值包含 `needle`；超时返回 Err（带最后一次读到的值）。
pub async fn wait_hget_contains(
    client: &lux::EmbeddedClient,
    key: &str,
    field: &str,
    needle: &str,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let last = hget_cell(client, key, field).await;
        if last.contains(needle) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "wait_hget_contains 超时：{key}.{field} 未包含 {needle:?}（最后值 {last:?}）"
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 读 `rtdata:<devid>` 的 `<devid>.<tag>`，返回 `[ts, localTime, value]` 的第三个元素。
///
/// 注意：rtdata 把值存为**字符串**（`db/rtdata.rs` 的 `val_str`），所以返回值通常是
/// `Value::String`；数值/布尔断言请用 [`rtdata_f64`] / [`rtdata_bool`]。
pub async fn rtdata_value(
    client: &lux::EmbeddedClient,
    devid: &str,
    tag: &str,
) -> Option<serde_json::Value> {
    let cell = hget_cell(
        client,
        &format!("rtdata:{devid}"),
        &format!("{devid}.{tag}"),
    )
    .await;
    if cell.is_empty() {
        return None;
    }
    let arr: serde_json::Value = serde_json::from_str(&cell).ok()?;
    arr.get(2).cloned()
}

/// 读 `rtdata:<devid>.<tag>` 的时间戳（cell 的第一个元素，Unix 秒）。
pub async fn rtdata_ts(client: &lux::EmbeddedClient, devid: &str, tag: &str) -> Option<i64> {
    let cell = hget_cell(
        client,
        &format!("rtdata:{devid}"),
        &format!("{devid}.{tag}"),
    )
    .await;
    if cell.is_empty() {
        return None;
    }
    let arr: serde_json::Value = serde_json::from_str(&cell).ok()?;
    arr.get(0)?.as_i64()
}

/// 读 rtdata 并解析为 f64（值不存在/非数值 → None）。
pub async fn rtdata_f64(client: &lux::EmbeddedClient, devid: &str, tag: &str) -> Option<f64> {
    rtdata_value(client, devid, tag)
        .await?
        .as_str()?
        .parse()
        .ok()
}

/// 读 rtdata 并解析为 bool（值不存在/非布尔 → None）。
pub async fn rtdata_bool(client: &lux::EmbeddedClient, devid: &str, tag: &str) -> Option<bool> {
    rtdata_value(client, devid, tag)
        .await?
        .as_str()?
        .parse()
        .ok()
}

pub async fn hget_cell(client: &lux::EmbeddedClient, key: &str, field: &str) -> String {
    use lux::EmbeddedValue;
    match client.execute_value("HGET", &[key, field]).await {
        Ok(EmbeddedValue::Bulk(b)) => String::from_utf8_lossy(&b).to_string(),
        Ok(EmbeddedValue::Simple(s)) => s,
        _ => String::new(),
    }
}

/// simulator 子进程守卫：Drop 时杀进程并清理临时目录（含 panic 路径）。
pub struct SimGuard {
    child: Child,
    dir: PathBuf,
}

impl SimGuard {
    /// 子进程 pid（排障日志用）。
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// 主动杀掉对端并等其退出（重连类用例：确保端口真正释放）。
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// 冻结对端进程（SIGSTOP）：模拟"TCP 仍连着但对端不响应"的最坏情况。
    /// 仅用于 Unix 测试机（本仓库 e2e 已依赖 `/proc/net/tcp`）。
    pub fn pause(&self) {
        self.signal("STOP");
        // kill 只保证信号已发送，不保证进程已经停住；不等状态变 T 会有竞态：
        // 插件可能在冻结生效前拿到响应（曾使"停机中断写"用例回执 Ok）。
        let pid = self.child.id();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
            if status
                .lines()
                .any(|l| l.starts_with("State:") && l.contains("T ("))
            {
                return;
            }
            if Instant::now() > deadline {
                panic!("2s 内未等到 simulator pid={pid} 进入 stopped 状态");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 恢复被 [`Self::pause`] 冻结的进程。
    pub fn resume(&self) {
        self.signal("CONT");
    }

    fn signal(&self, sig: &str) {
        let pid = self.child.id().to_string();
        let status = Command::new("kill")
            .arg(format!("-{sig}"))
            .arg(&pid)
            .status()
            .unwrap_or_else(|e| panic!("kill -{sig} {pid}: {e}"));
        assert!(status.success(), "kill -{sig} {pid} 失败: {status}");
    }
}

impl Drop for SimGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 夹具不可用时的统一出口：严格模式（CI）就地判红，否则打印 SKIP 走原路径。
///
/// 为什么需要：夹具缺失时用例走 `eprintln!("SKIP: …"); return`，而 libtest 把
/// `return` 记成**通过**——日志照样 `test result: ok. 32 passed; 0 failed`，
/// 作业全绿却一条都没测（2026-12-14 的 build.sh 无执行位那轮，若不是恰好在更早
/// 一步炸出红，下游三档就会集体假绿）。
///
/// 判据必须在**进程内**成立，不能靠抓日志：想在日志里 grep SKIP 就得加
/// `--nocapture`，而它会把用例的 `eprintln!` 全灌进 stdout。GitHub runner 上
/// 同一命令实测：不加 197.84s / 32 通过，加了 390.74s / 8 通过——输出管道拖慢
/// 整套，把依赖 `wait_any(12~15s)` 固定窗口的用例集体拖红。本机 stdout 重定向
/// 到文件、零代价，所以这坑本地复现不了（已回退 --nocapture 方案）。
///
/// CI 由 `scripts/ecat-assert-real-run.sh` 设 `RS_IOT_REQUIRE_TEST_FIXTURE=1`；
/// 本地不设则维持 SKIP 语义，不打扰日常开发。
pub fn skip_or_fail(reason: impl AsRef<str>) {
    let reason = reason.as_ref();
    let strict = std::env::var("RS_IOT_REQUIRE_TEST_FIXTURE")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    if strict {
        panic!("夹具不可用（严格模式，CI 必须真跑）：{reason}");
    }
    eprintln!("SKIP: {reason}");
}

/// 起 `../simulator` 子进程并等 TCP 端口就绪；二进制缺失 → 打印 SKIP 并返回 None。
///
/// 二进制查找顺序：环境变量 `SIMULATOR_BIN` → `../simulator/target/release/simulator`。
/// 配置写入独立临时目录，stderr 落同目录 `sim.log`（端口超时时随 panic 打印尾部）。
pub async fn spawn_simulator(name: &str, config_yaml: &str, ready_port: u16) -> Option<SimGuard> {
    let bin = std::env::var("SIMULATOR_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../simulator/target/release/simulator")
        });
    if !bin.is_file() {
        eprintln!(
            "SKIP: simulator 不可用（{bin:?} 不存在；设置 SIMULATOR_BIN 或先构建 ../simulator）"
        );
        return None;
    }

    let dir = test_data_dir(&format!("sim-{name}"));
    std::fs::create_dir_all(&dir).expect("create simulator temp dir");
    let cfg_path = dir.join("config.yaml");
    std::fs::write(&cfg_path, config_yaml).expect("write simulator config");
    let log_path = dir.join("sim.log");
    let log = std::fs::File::create(&log_path).expect("create simulator log");

    let child = match Command::new(&bin)
        .arg(&cfg_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log))
        .spawn()
    {
        Ok(c) => c,
        Err(e) => panic!("spawn simulator {bin:?}: {e}"),
    };
    let guard = SimGuard { child, dir };

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(("127.0.0.1", ready_port)).await.is_ok() {
            return Some(guard);
        }
        if Instant::now() >= deadline {
            let tail = std::fs::read_to_string(&log_path).unwrap_or_default();
            let tail: String = tail.lines().rev().take(8).collect::<Vec<_>>().join("\n");
            panic!(
                "simulator {name} 端口 {ready_port} 5s 内未就绪（配置 {cfg_path:?}）\n--- sim.log 尾部 ---\n{tail}"
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
