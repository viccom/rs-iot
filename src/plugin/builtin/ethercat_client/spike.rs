//! T1 硬门禁 spike：Lane B relay 能否把一个 KickCAT 从站从 INIT 带到 OP。
//!
//! 设计依据：`docs/designs/2026-12-13-ethercat-integration-design.md` §九 T1、裁决 §12-1
//! ——「**T1 不通即停并重议**，不得改用跳过 e2e 蒙过」。
//!
//! 这条测试同时验证三件在纸面上最容易出错的事：
//! 1. 自建 relay 传输（UDS `SOCK_SEQPACKET`）能承载 ethercrab 的整帧 Ethernet；
//! 2. 从站侧源 MAC 的 U/L 位补齐是对的——不补则主站把全部回帧当自己发的丢掉（静默超时）；
//! 3. `init_single_group` → PRE-OP → SAFE-OP → OP 的状态机能走完，且过程数据真的在动。
//!
//! 工装缺失/未构建时**显式 SKIP 并说明**（对齐 `tests/common::spawn_simulator` 惯例），
//! 不伪造通过。

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use ethercrab::{
    std::ethercat_now, MainDevice, MainDeviceConfig, PduStorage, SubDeviceState, Timeouts,
};
use tokio_util::sync::CancellationToken;

use super::transport::{connect_with_budget, run_relay_loop, run_relay_loop_owned, CONNECT_BUDGET};

/// 与 KickCAT `sim_simple_slave.bin` 一致：32 B 输入 + 32 B 输出。
const PDI_MAX: usize = 128;
const MAX_SUBDEVICES: usize = 16;
const MAX_FRAMES: usize = 16;
const MAX_PDU_DATA: usize = PduStorage::element_size(1024);

/// relay 只能整体跑一次：`PduStorage::try_split` 是一次性的（设计 §三）。
static STORAGE: PduStorage<MAX_FRAMES, MAX_PDU_DATA> = PduStorage::new();

/// 工装运行环境。Drop 时终止进程并清理临时目录。
struct Fixture {
    child: Child,
    endpoint: PathBuf,
    dir: PathBuf,
}

impl Fixture {
    fn endpoint(&self) -> &Path {
        &self.endpoint
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// KickCAT 研究克隆根目录。
///
/// 优先 `KICKCAT_DIR`，否则回落到本工作区的同级 `../Protocol-Research/KickCAT`
/// （与 IEC60870-5-104-Simulator 同一先例）。回落是必要的：只有显式设过环境变量
/// 才算可用，会让门禁在没设变量的机器上**静默 SKIP**，正是裁决 §12-1 禁止的蒙过。
fn kickcat_dir() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("KICKCAT_DIR") {
        let p = PathBuf::from(raw);
        return p.is_dir().then_some(p);
    }
    let default = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../Protocol-Research/KickCAT")
        .canonicalize()
        .ok()?;
    default.is_dir().then_some(default)
}

/// 定位（必要时构建）relay 工装二进制。
///
/// 顺序：`ECAT_RELAY_BIN` → `/tmp/rs-iot-ecat-sim/rs-ecat-relay` → 调 `tools/ecat-sim/build.sh`。
fn relay_binary() -> Result<PathBuf, String> {
    if let Ok(v) = std::env::var("ECAT_RELAY_BIN") {
        let p = PathBuf::from(v);
        return if p.is_file() {
            Ok(p)
        } else {
            Err(format!("ECAT_RELAY_BIN 指向的文件不存在: {}", p.display()))
        };
    }
    let cached = PathBuf::from("/tmp/rs-iot-ecat-sim/rs-ecat-relay");
    if cached.is_file() {
        return Ok(cached);
    }
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tools/ecat-sim/build.sh");
    let out = Command::new(&script)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法执行 {}: {e}", script.display()))?;
    if !out.status.success() {
        return Err(format!(
            "构建 relay 工装失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    cached
        .is_file()
        .then_some(cached)
        .ok_or_else(|| "构建脚本声称成功但产物缺失".into())
}

/// 起一套「relay + 单个 KickCAT 从站」：夹具目录里放 slave JSON，
/// EEPROM 镜像用 symlink 指向 KickCAT 自带的 `sim_simple_slave.bin`
/// （设计 §6.2 许可纪律：不拷上游数据入库）。
/// `input_iter` = 对端输入区换档周期（帧），与工装 `--iter` 同义。测试用 16，
/// 让「过程数据真的在变」在亚秒级成立。
fn spawn_fixture(name: &str, slaves: usize, input_iter: u32) -> Result<Fixture, String> {
    let kickcat = kickcat_dir().ok_or("KICKCAT_DIR 未设置或目录不存在")?;
    let eeprom = kickcat.join("simulation/sim_simple_slave.bin");
    if !eeprom.is_file() {
        return Err(format!("找不到 KickCAT 中性从站镜像: {}", eeprom.display()));
    }
    let bin = relay_binary()?;

    let dir = std::env::temp_dir().join(format!(
        "rsiot-ecat-spike-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).map_err(|e| format!("create_dir {}: {e}", dir.display()))?;

    let mut args: Vec<std::ffi::OsString> = vec![
        "--endpoint".into(),
        dir.join("relay.sock").to_string_lossy().into_owned().into(),
        "--iter".into(),
        input_iter.to_string().into(),
    ];
    for i in 0..slaves {
        let link = dir.join(format!("eeprom{i}.bin"));
        symlink(&eeprom, &link).map_err(|e| format!("symlink {}: {e}", link.display()))?;
        let cfg = dir.join(format!("slave{i}.json"));
        std::fs::write(&cfg, format!("{{\"eeprom\": \"eeprom{i}.bin\"}}\n"))
            .map_err(|e| format!("write {}: {e}", cfg.display()))?;
        args.push("--slave".into());
        args.push(cfg.to_string_lossy().into_owned().into());
    }

    let child = Command::new(&bin)
        .args(&args)
        .stdin(Stdio::null())
        // 工装日志留在夹具目录，失败时可查（不污染 stdout 的测试汇总）。
        .stdout(Stdio::from(
            std::fs::File::create(dir.join("relay.log")).map_err(|e| format!("log: {e}"))?,
        ))
        .stderr(Stdio::from(
            std::fs::File::create(dir.join("relay.err")).map_err(|e| format!("err: {e}"))?,
        ))
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", bin.display()))?;

    Ok(Fixture {
        child,
        endpoint: dir.join("relay.sock"),
        dir,
    })
}

/// 用仓库内**自研**中性 CoE ESI 起 relay 工装，返回 (endpoint, 清理守卫)。
///
/// ESI 路径以 `CARGO_MANIFEST_DIR` 定位（不在 KickCAT 里），因此这份夹具是**入库的**：
/// 它是我们的产物，许可干净，且 T6 的 e2e 与这条自证用的是同一个文件。
fn coe_fixture(name: &str) -> Option<(PathBuf, Fixture)> {
    let esi = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tools/ecat-sim/fixtures/rsiot_test_coe.xml");
    if !esi.is_file() {
        eprintln!("SKIP: 找不到自研 CoE ESI 夹具 {}", esi.display());
        return None;
    }
    let bin = match relay_binary() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("SKIP: {e}");
            return None;
        }
    };
    let dir = std::env::temp_dir().join(format!(
        "rsiot-ecat-coe-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).ok()?;
    let link = dir.join("esi0.xml");
    symlink(&esi, &link).ok()?;
    let cfg = dir.join("slave0.json");
    std::fs::write(&cfg, "{\"esi\": \"esi0.xml\"}\n").ok()?;
    let endpoint = dir.join("relay.sock");
    let args: Vec<std::ffi::OsString> = vec![
        "--endpoint".into(),
        endpoint.to_string_lossy().into_owned().into(),
        "--slave".into(),
        cfg.to_string_lossy().into_owned().into(),
        "--iter".into(),
        "8".into(),
    ];
    let child = Command::new(&bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(
            std::fs::File::create(dir.join("relay.log")).ok()?,
        ))
        .stderr(Stdio::from(
            std::fs::File::create(dir.join("relay.err")).ok()?,
        ))
        .spawn()
        .ok()?;
    // 先 clone 再移动：元组元素从左到右求值，写成 `(endpoint, ...endpoint.clone())`
    // 会在第一个元素就把 endpoint 移走。
    let returned = endpoint.clone();
    Some((
        returned,
        Fixture {
            child,
            endpoint,
            dir,
        },
    ))
}

#[tokio::test(flavor = "current_thread")]
async fn t1_relay_bring_kickcat_slave_to_op() {
    // 工装不可用时**显式 SKIP**（不是 pass 就算数）：打印原因，并在 CI 里由
    // 独立 job 保证它必被真跑（设计 §12-1：T1 不通即停，不得用跳过蒙过）。
    let _f = match spawn_fixture("op", 1, 16) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("SKIP: EtherCAT Lane B 工装不可用：{e}");
            return;
        }
    };
    let endpoint = _f.endpoint().to_path_buf();
    let cancel = CancellationToken::new();

    let (tx, rx, pdu_loop) = STORAGE
        .try_split()
        .expect("try_split 只能一次：本 binary 只跑一次 EtherCAT spike");

    // transport 跑在独立阻塞线程里：这是调度隔离的取舍（见 transport 模块头），
    // 并非句柄不能交给 tokio——单测 pdu_handles_are_send_and_sync 锁住了这点。
    let cancel_tx = cancel.clone();
    let handle = tokio::task::spawn_blocking(move || {
        let conn = connect_with_budget(&endpoint, CONNECT_BUDGET, &cancel_tx)?;
        Ok::<_, super::transport::RelayError>(run_relay_loop(tx, rx, &conn, &cancel_tx))
    });
    // 连接建立本身就在阻塞线程里；先确认它没立刻失败。
    assert!(!handle.is_finished(), "relay 连接线程不应在启动瞬间退出");

    let maindevice = MainDevice::new(
        pdu_loop,
        Timeouts {
            state_transition: Duration::from_secs(10),
            pdu: Duration::from_millis(200),
            wait_loop_delay: Duration::from_millis(2),
            mailbox_response: Duration::from_secs(2),
            ..Default::default()
        },
        MainDeviceConfig::default(),
    );

    let t_start = std::time::Instant::now();
    let group = maindevice
        .init_single_group::<MAX_SUBDEVICES, PDI_MAX>(ethercat_now)
        .await
        .expect(
            "init_single_group 应发现 1 个 KickCAT 从站（到不了这一步=relay 或 MAC U/L 位有问题）",
        );
    assert_eq!(group.len(), 1, "应恰好发现 1 个从站");
    let t_init = t_start.elapsed();

    // §6.3.1：逐段断言，不接受「只断言到了 OP」。
    let group = group
        .into_safe_op(&maindevice)
        .await
        .expect("PRE-OP -> SAFE-OP");
    let t_safeop = t_start.elapsed();
    for sd in group.iter(&maindevice) {
        let (state, code) = sd
            .status()
            .await
            .expect("读 AL 状态应成功（读不到=链路已死）");
        assert_eq!(state, SubDeviceState::SafeOp, "SAFE-OP 段状态不符");
        assert_eq!(
            code,
            ethercrab::AlStatusCode::NoError,
            "SAFE-OP 段不应带 AL 错误码，实际 {code:?}"
        );
    }

    let group = group.into_op(&maindevice).await.expect("SAFE-OP -> OP");
    let t_op = t_start.elapsed();

    let mut saw_change = false;
    let mut cycles = 0usize;
    let mut first_pattern: Option<Vec<u8>> = None;
    for _ in 0..256 {
        cycles += 1;
        let resp = group.tx_rx(&maindevice).await.expect("tx_rx 周期交换");
        assert!(
            resp.working_counter > 0,
            "LRW 必须让至少一个从站命中（WKC=0 说明 FMMU/PDI 没通）"
        );
        for sd in group.iter(&maindevice) {
            let io = sd.io_raw();
            let inp = io.inputs();
            if let Some(want) = &first_pattern {
                if want != inp {
                    saw_change = true;
                }
            } else {
                first_pattern = Some(inp.to_vec());
            }
        }
        if saw_change {
            break;
        }
    }
    let t_data = t_start.elapsed();
    eprintln!(
        "[T1 计时] init {t_init:?} | ->SAFE-OP {:.?} | ->OP {:.?} | 过程数据 {} 拍 {:#?}",
        t_safeop - t_init,
        t_op - t_safeop,
        cycles,
        t_data - t_op
    );

    // 句柄可跨任务共享的运行时侧证；编译期断言见 bus_future_is_send。
    {
        fn need<T: Sync + Send>(_: &T) {}
        need(&maindevice);
        need(&group);
        for sd in group.iter(&maindevice) {
            need(&sd);
            need(&sd.io_raw());
            need(&sd.outputs_raw_mut());
        }
    }

    let final_state = {
        let mut last = None;
        for sd in group.iter(&maindevice) {
            last = Some(sd.status().await.expect("OP 后仍应能读 AL 状态"));
        }
        last.expect("至少有一个从站")
    };
    assert_eq!(final_state.0, SubDeviceState::Op, "终态必须是 OP");
    assert!(
        saw_change,
        "过程数据必须真的在动：工装每 16 帧换一档滚动模式，256 拍内没变化=读的是死值"
    );

    // 停机：取消传输线程，确认它能在有界时间内退出（G6 的最早信号）。
    cancel.cancel();
    let stats = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("relay 线程必须在 5s 内随取消退出")
        .expect("relay 线程不应 panic")
        .expect("relay 循环不应以错误结束");
    eprintln!(
        "[T1 relay] sent {} recv {} idle {}",
        stats.frames_sent, stats.frames_received, stats.idle_ticks
    );
    assert!(stats.cancelled, "应以取消退出，实际 {stats:?}");
    assert!(
        stats.frames_sent > 0 && stats.frames_received > 0,
        "必须有双向流量，实际 {stats:?}"
    );
}

/// 架构前提（编译期 + 常驻，不依赖工装）：整条总线流程的 future 必须 `Send`。
///
/// `InstanceManager::start_source` 用 `tokio::spawn`（多线程运行时）跑 `Source::run`，
/// 因此 `client.rs` 里的 `MainDevice` + `SubDeviceGroup` 全流程必须能被 `tokio::spawn`
/// 接受。ethercrab 的 `tx_rx` / `into_op` / `sdo_read` / `sdo_write` / `status` 是否
/// `Send` 完全由上游内部实现决定（`spin::Yield` 锁、`heapless` 缓冲都可能让它变成
/// `!Send`），一次小版本升级就能悄悄把插件架构打回「自建专用线程 + IPC」——那代价是
/// 整个 client 层重写。所以这条用例写成常驻测试而不是临时探针：**升级 ethercrab 时
/// 它必须继续通过，不通过就说明架构要重议**（设计 §三）。
///
/// 只构造 future、不 await，因此无需工装/对端，任何机器都会真跑（不会像 T1 那样 SKIP）。
#[test]
#[allow(clippy::needless_pass_by_value)]
fn bus_future_is_send() {
    fn need_send<T: Send>(_: T) {}
    fn need_sync<T: Sync + ?Sized>(_: &T) {}

    static ARCH_STORAGE: PduStorage<8, 128> = PduStorage::new();

    async fn bus(maindevice: &MainDevice<'_>) {
        let group = maindevice
            .init_single_group::<8, 64>(ethercat_now)
            .await
            .unwrap();
        // PRE-OP 无 PDI（ethercrab 的 `HasPdi` 约束），故不在此调 tx_rx。
        let group = group.into_safe_op(maindevice).await.unwrap();
        need_send(group.tx_rx(maindevice));
        let group = group.into_op(maindevice).await.unwrap();
        need_send(group.tx_rx(maindevice));
        // 同一份 group 能否被两个 task 共享（决定「PDO 循环与 SDO 分 task」是否可行）。
        let shared = std::sync::Arc::new(group);
        need_sync(&shared);
        let group = std::sync::Arc::clone(&shared);
        let sd = group.subdevice(maindevice, 0).unwrap();
        need_sync(&sd);

        let sd = group.subdevice(maindevice, 0).unwrap();
        need_send(sd.sdo_read::<u32>(0x1018, 1));

        need_send(sd.sdo_write::<u32>(0x2000, 0, 1u32));
        need_send(sd.status());

        // 过程数据句柄在循环内取用，必须 Sync + Send。
        let io = sd.io_raw();
        need_sync(&io);
        need_send(&io);
        drop(io);
        let out = sd.outputs_raw_mut();
        need_sync(&out);
        need_send(&out);
    }

    fn need_send_only<T: Send>(_: T) {}
    let (_tx, _rx, pdu_loop) = ARCH_STORAGE.try_split().expect("only splits once");
    need_send_only(&_tx);
    need_send_only(&_rx);
    need_send_only(_tx);
    need_send_only(_rx);
    let maindevice = MainDevice::new(pdu_loop, Timeouts::default(), MainDeviceConfig::default());
    need_sync(&maindevice);
    need_send(bus(&maindevice));
}

/// T6 前置探针：Lane B relay 能否承载**邮箱**（SDO）。
///
/// 为什么单独一条：`sim_simple_slave.bin` 不声明 CoE 邮箱，所以 T1 通不代表 SDO 通。
/// 邮箱走 SM 缓冲 + 轮询，涉及 `wait_for_mailboxes` 的 SM 状态寄存器读——这条如果不通，
/// T6（SDO + G2 分段）就得换对端或换通道，得在写插件代码**之前**知道。
///
/// 夹具用 KickCAT 自带的 `unit/kickcat_esi_test_basic.xml`（其单元测试的中性测试设备，
/// vendor 0x0CAFE / product 0x5678，非在售设备），按 §6.2 许可纪律以 symlink 引用、不入库。
#[tokio::test(flavor = "current_thread")]
async fn t6_spike_sdo_over_relay() {
    let Some(kickcat) = kickcat_dir() else {
        eprintln!("SKIP: EtherCAT Lane B 工装不可用（KICKCAT_DIR 未设置）");
        return;
    };
    let esi = kickcat.join("unit/kickcat_esi_test_basic.xml");
    if !esi.is_file() {
        eprintln!("SKIP: 找不到 KickCAT 中性 ESI 夹具 {}", esi.display());
        return;
    }
    let bin = match relay_binary() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("SKIP: {e}");
            return;
        }
    };
    let dir = std::env::temp_dir().join(format!("rsiot-ecat-spike-sdo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let link = dir.join("basic.xml");
    symlink(&esi, &link).expect("symlink esi");
    let cfg = dir.join("slave0.json");
    std::fs::write(&cfg, "{\"esi\": \"basic.xml\"}\n").expect("slave json");

    let endpoint = dir.join("relay.sock");
    let child = std::process::Command::new(&bin)
        .args([
            "--endpoint".as_ref(),
            endpoint.as_os_str(),
            "--slave".as_ref(),
            cfg.as_os_str(),
            "--iter".as_ref(),
            "8".as_ref(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(
            std::fs::File::create(dir.join("relay.log")).expect("log"),
        ))
        .stderr(std::process::Stdio::from(
            std::fs::File::create(dir.join("relay.err")).expect("err"),
        ))
        .spawn()
        .expect("spawn relay");
    struct Cleanup(Option<std::process::Child>, std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Some(mut c) = self.0.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }
    let _guard = Cleanup(Some(child), dir.clone());

    let cancel = CancellationToken::new();
    static SDO_STORAGE: PduStorage<MAX_FRAMES, MAX_PDU_DATA> = PduStorage::new();
    let (tx, rx, pdu_loop) = SDO_STORAGE.try_split().expect("spike sdo split once");
    let cancel_tx = cancel.clone();
    let handle = tokio::task::spawn_blocking(move || {
        let conn = connect_with_budget(&endpoint, CONNECT_BUDGET, &cancel_tx)?;
        Ok::<_, super::transport::RelayError>(run_relay_loop(tx, rx, &conn, &cancel_tx))
    });

    let maindevice = MainDevice::new(
        pdu_loop,
        Timeouts {
            state_transition: Duration::from_secs(10),
            pdu: Duration::from_millis(200),
            wait_loop_delay: Duration::from_millis(1),
            mailbox_response: Duration::from_secs(2),
            ..Default::default()
        },
        MainDeviceConfig::default(),
    );
    let group = maindevice
        .init_single_group::<MAX_SUBDEVICES, PDI_MAX>(ethercrab::std::ethercat_now)
        .await
        .expect("ESI 从站应被发现并进入 PRE-OP（失败=邮箱型从站在 relay 上带不起来）");
    let sd = group.subdevice(&maindevice, 0).expect("one slave");

    // Device Type（0x1000:0, UDINT, expedited 读）
    let dtype: u32 = sd
        .sdo_read(0x1000, 0)
        .await
        .expect("expedited SDO 读必须走通（失败=relay 不支持邮箱）");
    assert_eq!(
        dtype, 0x1389,
        "basic.xml 的 0x1000 默认值是 89130000(LE) = 0x1389"
    );

    // 名称（0x1008:0, STRING(8)）——**8 字节**的读：>4B ⇒ 走 normal/segmented 读路径，
    // 顺带验证「读侧不需要我们补，只有写侧要补 G2」。用 [u8; 8] 而不是 heapless::String：
    // 后者会为此给主 crate 增加一个直接依赖，而这里只关心 8 个字节本身。
    let name: [u8; 8] = sd
        .sdo_read(0x1008, 0)
        .await
        .expect("8 字节字符串 SDO 读应走通（>4B 读路径）");
    assert_eq!(&name, b"KickCAT!", "实际读到 {name:?}");

    // 未知对象 ⇒ 必须拿到真实 abort 码（G5 的地基）
    let err = sd
        .sdo_read::<u32>(0x5FFF, 0)
        .await
        .expect_err("不存在的对象必须报错");
    let text = err.to_string();
    eprintln!("[T6 探针] abort 文本: {text}");
    assert!(
        text.contains("0x06020000") || text.contains("not exist"),
        "{text}"
    );

    cancel.cancel();
    let stats = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("relay 线程应随取消退出")
        .expect("no panic")
        .expect("relay ok");
    assert!(
        stats.frames_sent > 0 && stats.frames_received > 0,
        "{stats:?}"
    );
}

/// CoE 夹具自证：我们**自研**的中性 ESI 必须能被 KickCAT 解析、被 ethercrab 配置，
/// 并且邮箱真的能收发。
///
/// 为什么单独一条（而不是等 T6 用例顺带发现）：T6 的 SDO 断言一旦红了，需要立刻分清
/// 「插件的 SDO 实现错了」还是「对端夹具压根没建起来」。这条把后者单独钉死——它不碰
/// 插件代码，只走工装 + ethercrab 原生 SDO，所以它红了就是夹具/工装的问题。
#[tokio::test(flavor = "current_thread")]
async fn coe_fixture_comes_up_and_answers_sdo() {
    let Some((endpoint, _guard)) = coe_fixture("esifix") else {
        eprintln!("SKIP: CoE 夹具不可用");
        return;
    };
    static COE_STORAGE: PduStorage<MAX_FRAMES, MAX_PDU_DATA> = PduStorage::new();
    let (tx, rx, pdu_loop) = COE_STORAGE.try_split().expect("coe fixture split once");
    let cancel = CancellationToken::new();
    let cancel_tx = cancel.clone();
    let handle = tokio::task::spawn_blocking(move || {
        let conn = connect_with_budget(&endpoint, CONNECT_BUDGET, &cancel_tx).unwrap();
        let (h, stats) = run_relay_loop_owned(tx, rx, &conn, &cancel_tx, None);
        (h, stats)
    });

    let maindevice = MainDevice::new(
        pdu_loop,
        Timeouts {
            state_transition: Duration::from_secs(10),
            pdu: Duration::from_millis(500),
            wait_loop_delay: Duration::from_millis(1),
            mailbox_response: Duration::from_secs(3),
            ..Default::default()
        },
        MainDeviceConfig::default(),
    );
    let group = maindevice
        .init_single_group::<MAX_SUBDEVICES, PDI_MAX>(ethercrab::std::ethercat_now)
        .await
        .expect("自研 CoE ESI 从站必须被发现并进 PRE-OP（失败=ESI 解析或邮箱声明有问题）");
    assert_eq!(group.len(), 1);
    let sd = group.subdevice(&maindevice, 0).expect("one slave");

    // 身份必须是我们写进 ESI 的测试专用 id（不是厂商 id）。
    let id = sd.identity();
    assert_eq!(
        (id.vendor_id, id.product_id),
        (0x0000_d5ea, 0x0000_0ec4),
        "{id:?}"
    );

    // expedited 读
    let dtype: u32 = sd.sdo_read(0x1000, 0).await.expect("0x1000 expedited 读");
    assert_eq!(dtype, 0x1305, "ESI 里 DefaultData 05130000(LE) = 0x1305");
    // 8 字节（>4B）读：走 normal/segmented
    let name: [u8; 8] = sd.sdo_read(0x1008, 0).await.expect("0x1008 八字节读");
    assert_eq!(&name, b"rsioteca", "实际 {name:?}");
    // 4 字节写 + 回读
    sd.sdo_write(0x2000, 0, 0x1234_u32)
        .await
        .expect("0x2000 expedited 写");
    let back: u32 = sd.sdo_read(0x2000, 0).await.expect("回读");
    assert_eq!(back, 0x1234);
    // 不存在的对象 ⇒ 真实 abort 码
    let e = sd
        .sdo_read::<u32>(0x5FFF, 0)
        .await
        .expect_err("0x5FFF 不存在");
    assert!(e.to_string().contains("0x06020000"), "{e}");
    // 只写对象被读 ⇒ 真实 abort 码 0x06010001
    let e2 = sd
        .sdo_read::<u16>(0x2001, 0)
        .await
        .expect_err("0x2001 是 wo");
    assert!(e2.to_string().contains("0x06010001"), "{e2}");
    // 64 位对象读（G2 的落点存在性）
    let ts: u64 = sd.sdo_read(0x10F8, 0).await.expect("0x10F8 八字节读");
    assert_eq!(ts, 0);

    // SAFE-OP 之后过程数据长度必须与 ESI 的 SM 声明一致（3B 输入 + 3B 输出）——
    // 这条钉住「ESI 里的 PDO 映射位宽和 SM 长度自洽」，T6 的点表偏移全押在这上面。
    let safe = group.into_safe_op(&maindevice).await.expect("into SAFE-OP");
    let sd2 = safe.subdevice(&maindevice, 0).expect("sd");
    let io = sd2.io_raw();
    assert_eq!(io.inputs().len(), 3, "SM3 输入应为 3 字节");
    assert_eq!(io.outputs().len(), 3, "SM2 输出应为 3 字节");
    drop(io);

    cancel.cancel();
    let ((tx2, rx2), stats) = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("relay 线程应随取消退出")
        .expect("no panic");
    let _ = (tx2.release(), rx2.release());
    assert!(
        stats.frames_sent > 0 && stats.frames_received > 0,
        "{stats:?}"
    );
}

/// G2 边界实测：ethercrab 0.7.1 对 **>4 字节 SDO 写**到底支持到什么程度。
///
/// 为什么必须先跑这条再决定 G2 的实现量：设计 §5-G2 说「`sdo_write` 仅 expedited，
/// >4B 直接 `Error::Internal`」，那是读源码得到的结论（`mailbox/coe/mod.rs:383-388`）。
/// 但同一个 API 对**读**侧是支持 normal + segmented 的，所以「写不行」到底是硬限制还是
/// 只是 expedited 分支的 shortcut，得用真对端量一次——G2 的补齐是本插件里最贵的一块
/// （自己实现分段下载 = 手写字节级 ETG.1000.6 帧 + SM 握手），如果是白工就省掉了。
#[tokio::test(flavor = "current_thread")]
async fn g2_boundary_what_does_ethercrab_support_for_writes() {
    let Some((endpoint, _guard)) = coe_fixture("g2bound") else {
        eprintln!("SKIP: CoE 夹具不可用");
        return;
    };
    static G2_STORAGE: PduStorage<MAX_FRAMES, MAX_PDU_DATA> = PduStorage::new();
    let (tx, rx, pdu_loop) = G2_STORAGE.try_split().expect("g2 split once");
    let cancel = CancellationToken::new();
    let cancel_tx = cancel.clone();
    let handle = tokio::task::spawn_blocking(move || {
        let conn = connect_with_budget(&endpoint, CONNECT_BUDGET, &cancel_tx).unwrap();
        let (h, stats) = run_relay_loop_owned(tx, rx, &conn, &cancel_tx, None);
        (h, stats)
    });
    let maindevice = MainDevice::new(
        pdu_loop,
        Timeouts {
            state_transition: Duration::from_secs(10),
            pdu: Duration::from_millis(500),
            wait_loop_delay: Duration::from_millis(1),
            mailbox_response: Duration::from_secs(3),
            ..Default::default()
        },
        MainDeviceConfig::default(),
    );
    let group = maindevice
        .init_single_group::<MAX_SUBDEVICES, PDI_MAX>(ethercrab::std::ethercat_now)
        .await
        .expect("g2 fixture init");
    let sd = group.subdevice(&maindevice, 0).expect("one slave");

    // (a) 4 字节 expedited 写：应当成功（对照组）。
    let four = sd.sdo_write(0x2000, 0, 0x1234_u32).await;
    eprintln!(
        "[G2 实测] u32 写 0x2000 => {:?}",
        four.as_ref().err().map(ToString::to_string)
    );
    assert!(
        four.is_ok(),
        "4 字节 expedited 写必须可用（它是 G2 的对照基线）: {four:?}"
    );

    // (b) 8 字节写：G2 的判定点。
    let eight = sd.sdo_write(0x10F8, 0, 0x0011_2233_4455_6677_u64).await;
    eprintln!(
        "[G2 实测] u64 写 0x10F8 => {:?}",
        eight.as_ref().err().map(|e| format!("{e:?} / {e}"))
    );

    // (c) 8 字节回读（读侧已确认支持；这里再钉一次，作为 (b) 的对照）。
    let back: Result<u64, _> = sd.sdo_read(0x10F8, 0).await;
    eprintln!("[G2 实测] u64 读 0x10F8 => {back:?}");

    // (d) 定长字节数组写（>4B 的另一种形态：5..8 字节的 RECORD/OCTET-STRING）。
    let arr = sd.sdo_write(0x10F8, 0, [0xAAu8; 8]).await;
    eprintln!(
        "[G2 实测] [u8;8] 写 0x10F8 => {:?}",
        arr.as_ref().err().map(|e| format!("{e:?} / {e}"))
    );

    cancel.cancel();
    let ((tx2, rx2), _stats) = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("relay 退出")
        .expect("no panic");
    let _ = (tx2.release(), rx2.release());
    // 不断言 (b)/(d) 的成败：这条用例的**产出就是那四行实测文本**。
    // 结论确定后再把断言补成正式的（避免先入为主地把「不支持」写成期望）。
}
