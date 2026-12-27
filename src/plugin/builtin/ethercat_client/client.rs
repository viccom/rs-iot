//! `ethercatClient` 插件主体（T4–T7）。
//!
//! 设计依据：`docs/designs/2026-12-13-ethercat-integration-design.md` §三。
//! 写确认语义（T2.3）：SDO 写以总线应答为确认、PDO 写依赖下一周期刷新；
//! 不走统一 `verify_write` 回读。
//!
//! ## 任务划分
//!
//! - **transport**：Lane B 是独占 `PduTx`/`PduRx` 的阻塞线程（eventfd 唤醒，见
//!   [`super::transport`] 模块头）；Lane A 用上游 `ethercrab::std::tx_rx_task`。两条路径
//!   退出时都尽力把句柄交还——见下「为什么必须走静态池」。
//! - **bus**：一个 tokio task 独占 `MainDevice`。它内部用 `select` + 子令牌并发跑两半：
//!   [`pdi_cycle`]（每 `cycle_ms` 一次 `tx_rx`，只碰过程数据）与
//!   [`publish_and_control`]（抽稀投递 + 写命令 + 邮箱事务）。设计 §三 的硬约束
//!   「节拍循环内不得 await 阻塞型操作」正是这样满足的：邮箱往返吃掉的是另一半的时间，
//!   LRW 照常上线；而 `MainDevice` 始终只有一个持有者（两个 future 只在 await 点交错，
//!   从不并行借用），停机时才能 `release()` 把 `PduLoop` 还回池里（**不是**
//!   `release_all()`：那会连跨代复用的 transport 一起停掉，见 `run_bus_attempt` 注释）。
//! - **控制面**（[`Source::run`]）：`cmd_rx → BusReq → 等回执` 的转发，写回执与停机竞速
//!   在这一层完成（指南 F-2 / 设计 G6），并负责链路故障后的重连（新一代 `MainDevice`）。
//!
//! ## 为什么必须走静态池
//!
//! `PduLoop` 的**唯一**公开来源是 `PduStorage::try_split()`，而它全进程只能成功一次；
//! `PduStorage` 含自引用 `NonNull`，不能作每实例局部变量。所以三件句柄
//! （`PduTx`/`PduRx`/`PduLoop`）必须放进进程级静态池 [`STORAGE_POOL`]，随实例启停流转：
//! 借出 → transport 拿前两件、bus 拿第三件 → 停机时两边都还回来才重新可用。
//! 任何一轮没还全（panic / 超时）就把该槽标死并让给下一槽，**绝不静默复用半截状态**。
//!
//! ## 生命周期前提（编译期锁定）
//!
//! 整条总线流程的 future 必须 `Send`（`InstanceManager` 用多线程 `tokio::spawn`），
//! 三件句柄必须 `Send`。由 `spike::bus_future_is_send` 常驻用例守着；ethercrab 升级若
//! 破坏它，本文件的架构需要重议（代价是「自建专用线程 + IPC」的整层重写）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ethercrab::error::Error as EtherCrabError;
use ethercrab::subdevice_group::{HasPdi, Op, SafeOp};
use ethercrab::{
    DefaultLock, MainDevice, MainDeviceConfig, PduLoop, PduRx, PduStorage, PduTx, RegisterAddress,
    SubDeviceGroup, SubDevicePdi, SubDeviceRef, SubDeviceState, Timeouts,
};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::address::{self, Addr, Direction, Kind, Segment};
use super::config::{self, EcatCfg, ExpectedSlave, Transport};
use super::error::{classify, EcatError};
use super::mailbox;
use super::mapping::{self, PdoEntry};
use super::pdi;

// ============================== G3：SDO 映射表推导 ==============================

/// PDO 条目对象索引区间（ETG.1000.6 / CiA-301）：`0x16xx`/`0x17xx` = RxPDO
/// （主站→从站 = 我方**输出**），`0x1Axx`/`0x1Bxx` = TxPDO（从站→主站 = 我方输入）。
#[must_use]
fn pdo_is_output(pdo_index: u16) -> bool {
    matches!(pdo_index, 0x1600..=0x17FF)
}

/// 按 `Kind` 读一个 SDO（G3 推导与慢速通道轮询共用的取数原语）。
///
/// 两层超时/取消的分工同 [`sdo_write_cancellable`]：`sdo_timeout` 管「对端不回」，
/// `token` 管「实例正在停机」。推导期读不到一律归 `Config`（不可诊断），**不**归链路类
/// ——映射来源缺失是设备形态问题，重连不会变好（§5-G5）。
async fn read_sdo_typed(
    sd: &SdRef<'_>,
    index: u16,
    sub: u8,
    kind: Kind,
    sdo_timeout: Duration,
    token: &CancellationToken,
) -> Result<SampleValue, EcatError> {
    if token.is_cancelled() {
        return Err(EcatError::Config("停机".to_string()));
    }
    match tokio::time::timeout(sdo_timeout, sdo_read_small(sd, index, sub, kind)).await {
        Err(_) => Err(EcatError::Config(format!(
            "SDO 读 0x{index:04X}:{sub} 超时"
        ))),
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(EcatError::Config(e)),
    }
}

/// 读回一个从站被指派的 PDO 列表（扫 SM 指派对象 `0x1C10 + sm`）。
///
/// 为什么不硬编码 `0x1C12`/`0x1C13`：`0x1C1x` 的语义是「SM x 的 PDO 指派」，`x` 由从站
/// 自己排（邮箱也占 SM 号）。方向改由 PDO 索引区间判定（[`pdo_is_output`]），比按 SM 号
/// 猜方向可靠；KickCAT 侧同样是 `0x1C10 + sm_index`（`PDO.cc` `configureMapping`）。
async fn read_assigned_pdos(
    sd: &SdRef<'_>,
    token: &CancellationToken,
    sdo_timeout: Duration,
) -> Result<Vec<u16>, EcatError> {
    let mut pdos = Vec::new();
    for sm in 0..4u16 {
        let assign = 0x1C10 + sm;
        let Ok(SampleValue::UInt(n)) =
            read_sdo_typed(sd, assign, 0, Kind::U8, sdo_timeout, token).await
        else {
            continue; // 该 SM 没有指派对象（常见：邮箱 SM / 无 CoE 从站）
        };
        for i in 1..=u8::try_from(n.min(16)).unwrap_or(16) {
            if let Ok(SampleValue::UInt(v)) =
                read_sdo_typed(sd, assign, i, Kind::U16, sdo_timeout, token).await
            {
                pdos.push(v as u16);
            }
        }
    }
    if pdos.is_empty() {
        return Err(EcatError::Config(
            "该从站没有可读的 SM 指派对象（0x1C10..0x1C13）".to_string(),
        ));
    }
    Ok(pdos)
}

/// 读一个 PDO 的映射条目（`:0` = 条数，`:i` = 32 位映射字）。
///
/// 映射字打包按 ETG.1000.6 表 74/75：`index<<16 | sub<<8 | 位宽`，与对端
/// `CoE::toMappingWord` 一致（KickCAT `protocol.h`）。
async fn read_pdo_entries(
    sd: &SdRef<'_>,
    pdo_index: u16,
    token: &CancellationToken,
    sdo_timeout: Duration,
) -> Result<Vec<PdoEntry>, EcatError> {
    let SampleValue::UInt(count) =
        read_sdo_typed(sd, pdo_index, 0, Kind::U8, sdo_timeout, token).await?
    else {
        return Err(EcatError::Config(format!(
            "PDO {pdo_index:#06x} 的 :0 不是整数"
        )));
    };
    let mut entries = Vec::new();
    for i in 1..=u8::try_from(count.min(32)).unwrap_or(32) {
        let SampleValue::UInt(word) =
            read_sdo_typed(sd, pdo_index, i, Kind::U32, sdo_timeout, token).await?
        else {
            continue;
        };
        let word = word as u32;
        entries.push(PdoEntry {
            index: ((word >> 16) & 0xFFFF) as u16,
            sub: ((word >> 8) & 0xFF) as u8,
            bit_len: (word & 0xFF) as u16,
        });
    }
    Ok(entries)
}

/// 一台从站推导出的两个方向的映射表。
#[derive(Default)]
struct SlaveMapping {
    outputs: Option<mapping::Mapping>,
    inputs: Option<mapping::Mapping>,
}

/// 建一台从站的输入/输出映射表（G3 的产物）。
async fn derive_slave_mapping(
    sd: &SdRef<'_>,
    token: &CancellationToken,
    sdo_timeout: Duration,
) -> Result<SlaveMapping, EcatError> {
    let mut out = SlaveMapping::default();
    for pdo in read_assigned_pdos(sd, token, sdo_timeout).await? {
        let entries = read_pdo_entries(sd, pdo, token, sdo_timeout).await?;
        let table = mapping::Mapping::try_from_entries(&entries).map_err(EcatError::Config)?;
        let slot_ref = if pdo_is_output(pdo) {
            &mut out.outputs
        } else {
            &mut out.inputs
        };
        *slot_ref = Some(match slot_ref.take() {
            Some(prev) => mapping::Mapping::append(prev, &table).map_err(EcatError::Config)?,
            None => table,
        });
    }
    Ok(out)
}

/// OP 后的一次性对象级诊断（G3 的可见落点）。
///
/// 为什么放在 OP **之后**、投递半边之内：映射推导全是 SDO 往返（每从站十几次），挂在
/// ESM 链上会把「进 OP」拖慢一个数量级；挂在节拍半边会撞 PDI 锁的并发纪律（见
/// [`PdiCache`]）。放这里只推迟首次投递几百毫秒，且失败只降级为诊断文本，绝不影响
/// 已经在跑的过程数据。
async fn run_mapping_diagnostics(
    bus: &BusCtx<'_>,
    plan: &Plan,
    sdo_timeout: Duration,
    token: &CancellationToken,
) {
    let inst_id = bus.inst_id;
    for (index, sd) in bus.group.iter(bus.maindevice).enumerate() {
        if token.is_cancelled() {
            return;
        }
        let slave = index as u16;
        let derived = match derive_slave_mapping(&sd, token, sdo_timeout).await {
            Ok(d) => d,
            Err(e) => {
                // 无 CoE / 无指派对象是合法形态（纯 EEPROM 从站）。降级 debug：闸 1/2
                // 用的是 SM 实际长度，不依赖映射表，边界安全没有因此失守。
                tracing::debug!(
                    "[ethercatClient] inst {inst_id} 从站 #{slave} 无 CoE 映射来源（{e}），\
                     跳过对象级诊断"
                );
                continue;
            }
        };
        for dev in &plan.devices {
            for p in &dev.points {
                let Addr::Pdo {
                    slave: ps,
                    dir,
                    byte,
                    bit,
                    kind,
                } = p.addr
                else {
                    continue;
                };
                if ps != slave {
                    continue;
                }
                let table = match dir {
                    Direction::Input => &derived.inputs,
                    Direction::Output => &derived.outputs,
                };
                let Some(table) = table else { continue };
                // 口径与取数共用 mapping 里的那一个函数（含单测），避免两处各写一遍
                // 而后漂移——历史上就因为各写一遍误报过正确的位点。
                let width = mapping::point_bit_width(bit, kind);
                match table.place(byte, bit, width) {
                    mapping::Placement::InObject {
                        index: oi,
                        sub,
                        bit_len,
                        ..
                    } => {
                        // 点表声明的类型与从站映射表里该位置的位宽不一致 = **错值**
                        // （点表按 u16 读，映射说这里只有 8 位有效数据，高位是邻居对象的）。
                        // 闸 2 只比字节长度，拦不住「偏移在段内合法但宽度对不上」这一类。
                        if !mapping::kind_matches_width(kind, bit_len) {
                            tracing::warn!(
                                "[ethercatClient] inst {inst_id} 点 {}.{} ({}) 声明为 {}，\
                                 但从站映射表里该位置是 {bit_len} 位（对象 {oi:#06x}:{sub}）：\
                                 读出的值会错位，请核对点表类型与模块实际映射",
                                dev.devid,
                                p.field,
                                p.raw,
                                kind.as_str()
                            );
                        }
                        tracing::debug!(
                            "[ethercatClient] inst {inst_id} 点 {}.{} ({}) -> 对象 {oi:#06x}:{sub}",
                            dev.devid,
                            p.field,
                            p.raw
                        );
                    }
                    mapping::Placement::Padding => {
                        tracing::warn!(
                            "[ethercatClient] inst {inst_id} 点 {}.{} ({}) 落在从站 #{slave} \
                             映射表的 padding 间隙：读到的是填充位而不是任何对象的数据，\
                             请核对点表偏移与该 SM 的映射条目",
                            dev.devid,
                            p.field,
                            p.raw
                        );
                    }
                    mapping::Placement::Straddle => {
                        tracing::warn!(
                            "[ethercatClient] inst {inst_id} 点 {}.{} ({}) 跨对象边界：\
                             多字节对象从非对象起点开始读，值会混入相邻对象/填充位",
                            dev.devid,
                            p.field,
                            p.raw
                        );
                    }
                    mapping::Placement::Outside => {
                        tracing::warn!(
                            "[ethercatClient] inst {inst_id} 点 {}.{} ({}) 不在从站 #{slave} \
                             映射表覆盖的位范围内",
                            dev.devid,
                            p.field,
                            p.raw
                        );
                    }
                }
            }
        }
    }
}
use super::plan::{self, Plan, WriteIndex};
use super::transport::{run_relay_transport, FrameTrace, RelayStats};
use crate::host::HostContext;
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::stat_tracker::StatTracker;
use crate::plugin::traits::Source;
use crate::types::{CtlMessage, Sample, SampleValue};

/// 总线上最多发现的从站数（ethercrab 要求 2 的幂）。
const MAX_SUBDEVICES: usize = 16;
/// 同时在途的帧数上限。
const MAX_FRAMES: usize = 16;
/// 单帧 PDU 数据区（≈ 满 MTU 载荷 + 协议开销）。
const MAX_PDU_DATA: usize = PduStorage::element_size(1024);
/// 单从站过程数据上限（设计 §8：ESC 侧 16 个 SM，512 B 足够）。
const MAX_PDI: usize = 512;
/// 存储池槽位数 = 本进程可并发的 `ethercatClient` 实例上限。
const POOL_SLOTS: usize = 4;
/// 停机时等待句柄归还的预算（设计 §三：cancel 后 ≤2s 退出）。
const SHUTDOWN_BUDGET: Duration = Duration::from_secs(2);
/// 快照陈旧判定倍数（§4.4：`publish_ms × 3` 无更新 ⇒ 投 Null）。
const STALE_FACTOR: u64 = 3;
/// 链路类故障后的重连退避。
const RECONNECT_BACKOFF: Duration = Duration::from_millis(500);

/// OP 态从站组（bus task 的唯一所有权形态）。
type OpGroup = SubDeviceGroup<MAX_SUBDEVICES, MAX_PDI, DefaultLock, Op>;

/// SAFE-OP 态从站组（进 OP 前的形态，SM 已配置 ⇒ 分段长度可用）。
type SafeGroup = SubDeviceGroup<MAX_SUBDEVICES, MAX_PDI, DefaultLock, SafeOp>;

/// OP 态单从站句柄。
type SdRef<'a> = SubDeviceRef<'a, SubDevicePdi<'a, MAX_PDI, DefaultLock>>;

/// 一个槽位的全套句柄。
type SlotHandles = (PduTx<'static>, PduRx<'static>, PduLoop<'static>);

/// 进程级 PDU 存储池。
static STORAGE_POOL: [PduStorage<MAX_FRAMES, MAX_PDU_DATA>; POOL_SLOTS] =
    [const { PduStorage::new() }; POOL_SLOTS];

/// 每槽当前空闲的句柄；`None` = 尚未切分或已被租走。
static SLOT_HANDLES: [Mutex<Option<SlotHandles>>; POOL_SLOTS] =
    [const { Mutex::new(None) }; POOL_SLOTS];

/// 每槽是否被持有（CAS 抢占，避免「查 + 置」竞态）。
static SLOT_TAKEN: [AtomicBool; POOL_SLOTS] = [const { AtomicBool::new(false) }; POOL_SLOTS];

/// 每槽是否永久报废（上一份句柄没还全 / 锁中毒）。
static SLOT_DEAD: [AtomicBool; POOL_SLOTS] = [const { AtomicBool::new(false) }; POOL_SLOTS];

/// 一次实例运行的存储租约；`Drop` 释放「持有」标记，句柄走 [`return_handles`]。
struct StorageLease {
    slot: usize,
    /// `true` = 句柄已完整归还。
    returned: bool,
}

/// 抢占一个槽位并借出全套句柄。
///
/// 只有槽位第一次被用到时才 `try_split()`；之后每轮复用同一批句柄，所以「实例重启几次
/// 就没槽可用」在正常停机路径下不可能发生。失败时逐个 `continue` 到下一槽，只有全部
/// 槽位都不可用才报错。
fn acquire_slot() -> Result<(StorageLease, SlotHandles), EcatError> {
    for slot in 0..POOL_SLOTS {
        if SLOT_DEAD[slot].load(Ordering::Acquire) {
            continue;
        }
        if SLOT_TAKEN[slot]
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            continue;
        }
        let mut guard = match SLOT_HANDLES[slot].lock() {
            Ok(g) => g,
            Err(poisoned) => {
                // 中毒 = 上一个持有者持锁期间 panic，句柄状态可疑：报废本槽。
                SLOT_DEAD[slot].store(true, Ordering::Release);
                SLOT_TAKEN[slot].store(false, Ordering::Release);
                // 命名绑定而不是 `let _ =`：`_` 会立即释放锁（clippy 的
                // `let_underscore_lock` 正是在拦这件事），具名守卫活到本轮迭代结束。
                let _guard = poisoned.into_inner();
                continue;
            }
        };
        let handles = match guard.take() {
            Some(h) => h,
            None => {
                // 只有从未切分过的槽能走到这里；否则说明上一轮句柄没归还。
                let storage: &'static PduStorage<MAX_FRAMES, MAX_PDU_DATA> = &STORAGE_POOL[slot];
                match storage.try_split() {
                    Ok(h) => h,
                    Err(_) => {
                        drop(guard);
                        SLOT_DEAD[slot].store(true, Ordering::Release);
                        SLOT_TAKEN[slot].store(false, Ordering::Release);
                        tracing::error!(
                            "[ethercatClient] 存储槽 {slot} 的句柄未归还（上一次运行异常退出），已报废"
                        );
                        continue;
                    }
                }
            }
        };
        drop(guard);
        return Ok((
            StorageLease {
                slot,
                returned: false,
            },
            handles,
        ));
    }
    Err(EcatError::Config(format!(
        "无可用 EtherCAT 存储槽（本进程最多 {POOL_SLOTS} 个 ethercatClient 实例并发；\
         已报废的槽不会自动恢复，需重启进程）"
    )))
}

impl Drop for StorageLease {
    fn drop(&mut self) {
        if !self.returned {
            // 句柄没走正常归还路径（panic / 提前 return）：内部状态不可信，标死。
            SLOT_DEAD[self.slot].store(true, Ordering::Release);
            tracing::error!(
                "[ethercatClient] 存储槽 {} 未正常归还，已报废（重启进程才能恢复该槽）",
                self.slot
            );
        }
        SLOT_TAKEN[self.slot].store(false, Ordering::Release);
    }
}

/// 三件句柄都到位后归还槽位。
///
/// `PduLoop` 已由 `MainDevice::release` 复位（清在途帧，不动 exit 标志）；
/// `PduTx`/`PduRx::release` 复位 exit 标志，保证下一轮拿到的是干净句柄。
fn return_handles(lease: &mut StorageLease, handles: SlotHandles) {
    if let Ok(mut guard) = SLOT_HANDLES[lease.slot].lock() {
        let (tx, rx, pdu_loop) = handles;
        *guard = Some((tx.release(), rx.release(), pdu_loop));
        lease.returned = true;
    }
}

/// `PduLoop` 的借用凭据。
///
/// 单独一个类型是为了把「上一代有没有把循环还回来」写成 `Option`，而不是在停机路径上
/// 用未初始化变量或假句柄糊过去。取走后必须在这一代结束前放回来，否则 [`StorageLease`]
/// 的 `returned` 保持 `false`，Drop 时标死该槽——这是「绝不静默复用半截状态」的落点。
struct LoopGuard {
    inner: Option<PduLoop<'static>>,
}

impl LoopGuard {
    fn new(pdu_loop: PduLoop<'static>) -> Self {
        Self {
            inner: Some(pdu_loop),
        }
    }

    /// 取走循环交给 bus task。
    fn take(&mut self) -> Option<PduLoop<'static>> {
        self.inner.take()
    }

    /// 收回上一代归还的循环。
    fn put(&mut self, pdu_loop: PduLoop<'static>) {
        self.inner = Some(pdu_loop);
    }
}

/// 已发现的从站身份（用于 `topology_expect` 指纹校验）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FoundSlave {
    index: u16,
    vendor_id: u32,
    product_code: u32,
}

/// 校验 `topology_expect` 指纹（设计 §4.1：不符 ⇒ 实例 Failed，**不按位序静默映射**）。
///
/// 只比 `vendor_id` / `product_code`，不比 revision/serial：现场常见同型号不同批次，
/// 把批次信息写进指纹会让点表在换批次时整片不可用。
fn check_fingerprint(expect: &[ExpectedSlave], found: &[FoundSlave]) -> Result<(), String> {
    if expect.is_empty() {
        return Ok(());
    }
    if expect.len() != found.len() {
        return Err(format!(
            "拓扑从站数不符：配置声明 {} 台，总线发现 {} 台",
            expect.len(),
            found.len()
        ));
    }
    for e in expect {
        match found.iter().find(|f| f.index == e.index) {
            None => return Err(format!("总线上缺少配置声明的从站 #{}", e.index)),
            Some(f) if (f.vendor_id, f.product_code) != (e.vendor_id, e.product_code) => {
                return Err(format!(
                    "从站 #{} 身份不符：期望 vendor {:#010x} product {:#010x}，\
                     实际 vendor {:#010x} product {:#010x}",
                    e.index, e.vendor_id, e.product_code, f.vendor_id, f.product_code
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// 看门狗时间换算（ETG.1000.4 §6.3）：`t = (divider + 2) × 40ns × value`。
///
/// 返回 `(divider_reg, ticks)`（写 ESC 0x0400 与 0x0410/0x0420）。从小 divider 往上试，
/// 取第一个能让 ticks 落进 `u16` 的组合——divider 越小分辨率越细；宁可报错也不静默把
/// 3000 ms 写成 655 ms。`Ok(None)` = `watchdog_ms == 0`（显式关闭，不写寄存器）。
///
/// ethercrab 0.7.1 **自己不配看门狗**（全仓无 Watchdog 寄存器写入），这是设计 §5 之外
/// 新发现的缺口 G7：不配 = 对端 PDO 看门狗停在复位值，主站停拍后从站不会掉 OUT。
fn watchdog_regs(watchdog_ms: u64) -> Result<Option<(u16, u16)>, String> {
    if watchdog_ms == 0 {
        return Ok(None);
    }
    for &div in &[0u16, 24, 249, 2_499, 24_999] {
        let step_ns = u64::from(div)
            .checked_add(2)
            .and_then(|k| k.checked_mul(40))
            .ok_or_else(|| "EtherCAT 看门狗 divider 换算溢出".to_string())?;
        let ticks = watchdog_ms.saturating_mul(1_000_000) / step_ns;
        if (1..=u64::from(u16::MAX)).contains(&ticks) {
            return Ok(Some((div, ticks as u16)));
        }
    }
    Err(format!(
        "watchdog_ms={watchdog_ms} 超出可表达范围（约 1ms..65s）；填 0 表示显式关闭看门狗"
    ))
}

/// 写命令目标（§4.2 双契约：原生地址形态 + HMI `{tag,value}` 形态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteTarget {
    /// 过程数据输出点（写影子缓冲，下一拍随 LRW 上线）。
    Pdo {
        slave: u16,
        byte: usize,
        bit: Option<u8>,
        kind: Kind,
    },
    /// CoE 对象（慢速通道，立即下发并等从站 ack）。
    Sdo {
        slave: u16,
        index: u16,
        sub: u8,
        kind: Kind,
        read_only: bool,
    },
}

/// 由点表原文解析写目标（含「输入点不可写」判定）。
fn target_from_raw(raw: &str) -> Result<WriteTarget, String> {
    match address::parse(raw) {
        Ok(Addr::Pdo {
            dir: Direction::Output,
            slave,
            byte,
            bit,
            kind,
        }) => Ok(WriteTarget::Pdo {
            slave,
            byte,
            bit,
            kind,
        }),
        Ok(Addr::Pdo {
            dir: Direction::Input,
            ..
        }) => Err(format!("EtherCAT 点位 {raw} 方向为 i（从站→主站），不可写")),
        Ok(Addr::Sdo {
            slave,
            index,
            sub,
            kind,
            read_only,
        }) => Ok(WriteTarget::Sdo {
            slave,
            index,
            sub,
            kind,
            read_only,
        }),
        Err(e) => Err(e),
    }
}

/// 解析写命令载荷 → 目标点位 + 值。
///
/// 契约与 `finsClient`/`iec104Client` 一致：`{"address":"..."} | {"tag":"..."}` + `value`。
/// `address` 形态自带类型段，直接 [`address::parse`]；`tag` 形态经 [`WriteIndex`] 反查，
/// 重名报错不猜（§4.6）。
fn resolve_write<'a>(
    req: &'a Value,
    devid: &str,
    index: &WriteIndex,
) -> Result<(WriteTarget, &'a Value), String> {
    let value = req
        .get("value")
        .ok_or_else(|| "写命令缺少 value".to_string())?;
    let raw: &str = match (req.get("address"), req.get("tag")) {
        (Some(Value::String(a)), _) => {
            index.check_raw(a)?;
            a.as_str()
        }
        (None | Some(Value::Null), Some(Value::String(t))) => {
            // tag 形态必须能在点表里唯一定位；反查到的原文再走一遍 parse，保证两条
            // 契约的语义完全一致（包括「输入点不可写」）。
            index.resolve_tag(devid, t)?.raw.as_str()
        }
        (None | Some(Value::Null), Some(other)) => {
            return Err(format!("写命令 tag 段必须是字符串，收到 {other}"));
        }
        (None | Some(Value::Null), None) => {
            return Err("写命令缺少 address 或 tag（两者至少给一个）".to_string());
        }
        (Some(other), _) => return Err(format!("写命令 address 段必须是字符串，收到 {other}")),
    };
    Ok((target_from_raw(raw)?, value))
}

/// 总线累计计数（`run` 侧 flush ticker 读取 → stat 表 / `/metrics`）。
#[derive(Default)]
struct BusCounters {
    /// 完成的 `tx_rx` 拍数。
    cycles: AtomicU64,
    /// WKC=0 的拍数（对端没接住过程数据）。
    wkc_zero: AtomicU64,
    /// 有从站掉出 OP 的拍数。
    not_op: AtomicU64,
    /// 坏值点数（读失败投 Null，§8.1）。
    bad: AtomicU64,
    /// 陈旧置 Null 的点数（§4.4）。
    stale: AtomicU64,
    /// 抽稀后一台都没投出去的拍数（`dropped_samples`）。
    dropped: AtomicU64,
    /// SDO 事务成功数。
    sdo_ok: AtomicU64,
    /// SDO 事务失败数（abort / 超时）。
    sdo_fail: AtomicU64,
    /// 被拒的写命令数（值域/越界/只读，业务类，不拆链）。
    rejects: AtomicU64,
    /// DC 系统时间读取失败数。
    dc_miss: AtomicU64,
    /// 重连次数（链路类故障后重建主站的次数）。
    reconnects: AtomicU64,
}

/// 过程数据缓存。
///
/// # 并发纪律（本插件最容易写错的地方）
///
/// 两半循环跑在同一个 bus task 内，任一时刻只有一半在被 poll。ethercrab 的 `tx_rx`
/// 会**跨 `.await` 持有 group PDI 写锁**，而 PDI 锁是 `spin::RwLock<Yield>`——`Yield`
/// 让出的是**线程**而不是 task。于是「控制半边直接写 PDI」会自旋等一把被同 task 另一半
/// 持有的锁，而那一半边永远等不到 poll ⇒ **同 task 死锁**。
///
/// 因此用影子缓冲划清所有权：
/// - `outputs`：控制半边**只写这里**（`std::sync::Mutex`，临界区永不跨 await）；
/// - `inputs`：节拍半边独占 PDI 锁的取用，读到的输入刷进来；
/// - 节拍半边每拍先把 `outputs` 推进 PDI（仅当 `outputs_dirty`），再 `tx_rx`，
///   于是控制半边的写「下一拍随 LRW 上线」——这正是设计 §4.2 承诺的语义。
///
/// 这条划分是协议层约束而非风格偏好，写在这里是为了让下一个想直接调
/// `outputs_raw_mut()` 的人不再踩同一个死锁。
#[derive(Default)]
struct PdiCache {
    /// 从站数（拓扑变化时重建）。
    slaves: usize,
    /// 每从站最新输入区（节拍半边写、投递半边读）。
    inputs: Vec<Vec<u8>>,
    /// 每从站输出影子（控制半边写、节拍半边读并推上总线）。
    outputs: Vec<Vec<u8>>,
    /// 输出影子有未上线的改动。
    outputs_dirty: bool,
    /// 写序号：每次成功落入影子的 PDO 写 +1（写回执的「已上线」判据）。
    write_seq: u64,
    /// 已随成功 tx_rx 上线的最大写序号。
    flushed_seq: u64,
    /// 最近一次「WKC>0 且全部从站在 OP」的时刻（陈旧判定，§4.4）。
    last_good: Option<Instant>,
    /// 最近一次 `tx_rx` 的 WKC（诊断）。
    wkc: u16,
    /// 最近一次 DC 系统时间（ns）；`dc=false` 或未同步时 `None`。
    dc_time_ns: Option<u64>,
}

impl PdiCache {
    /// 新建缓存并按各从站输出段长度预置影子。
    ///
    /// 影子初值必须是 0 而不是 `0xFF`：进 OP 的第一拍就要发输出，全 1 会把现场执行器
    /// 直接点满（真事故），全 0 是「不动作」。
    fn new(output_lens: &[usize]) -> Self {
        let slaves = output_lens.len();
        Self {
            slaves,
            inputs: vec![Vec::new(); slaves],
            outputs: output_lens.iter().map(|&n| vec![0u8; n]).collect(),
            outputs_dirty: false,
            write_seq: 0,
            flushed_seq: 0,
            last_good: None,
            wkc: 0,
            dc_time_ns: None,
        }
    }

    /// 过程数据是否陈旧：从没成功过，或超过 `stale_after` 没有成功拍。
    ///
    /// 「从没成功过」也算陈旧——刚进 OP 时输入缓存是空壳，此时投 `Null` 比投 0 诚实
    /// （0 是合法值，投出去就是假数据）。
    fn is_stale(&self, stale_after: Duration) -> bool {
        match self.last_good {
            None => true,
            Some(t) => t.elapsed() > stale_after,
        }
    }
}

/// bus task 的输入事件（控制面 → `MainDevice` 的唯一持有者）。
enum BusReq {
    /// PDO 输出点写入（写影子缓冲，下一拍随 LRW 上线）。
    PdoWrite {
        slave: u16,
        byte: usize,
        bit: Option<u8>,
        kind: Kind,
        value: Value,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// SDO 写（邮箱事务，立即下发并等从站 ack）。
    SdoWrite {
        slave: u16,
        index: u16,
        sub: u8,
        kind: Kind,
        value: Value,
        ack: oneshot::Sender<Result<(), String>>,
    },
}

impl BusReq {
    /// 用给定原因拒绝本请求（指南 F-2：任何路径都不让调用方空等）。
    fn abort(self, reason: &str) {
        match self {
            Self::SdoWrite {
                index, sub, ack, ..
            } => {
                let _ = ack.send(Err(format!("{reason}（0x{index:04X}:{sub} 未下发）")));
            }
            Self::PdoWrite { ack, .. } => {
                let _ = ack.send(Err(reason.to_string()));
            }
        }
    }
}

/// bus task 的退出原因。
enum BusExit {
    /// 主动停机 / 控制通道关闭（不算故障）。
    Stopping,
    /// 链路类故障：上层按退避重连（新一代 `MainDevice`）。
    Link(EcatError),
    /// 配置/点表/指纹类故障：重连也不会变，实例直接停止。
    Fatal(EcatError),
}

/// 按错误分类决定 bus 的退出方式。
fn classify_exit(e: EcatError) -> BusExit {
    if e.is_link() {
        BusExit::Link(e)
    } else {
        BusExit::Fatal(e)
    }
}

/// 两半循环共享的运行态（一次「代」内不变的东西）。
///
/// 为什么要这个结构：`pdi_cycle` / `publish_and_control` / `handle_req` 原本各带 8–11
/// 个参数，且参数表几乎重复——每次加一个观测点就得改三处签名（clippy 的
/// `too_many_arguments` 正是在报这件事，而不是嫌打字多）。这里的字段全是**共享不可变
/// 借用**（缓存与计数走内部可变），因此它同时把「两半到底共享了什么」写成一处可读的
/// 清单：只有 `cache`/`counters` 是跨半边的通信面，其余都是配置与总线句柄。
struct BusCtx<'a> {
    /// OP 态从站组（两半共用的唯一所有权对象）。
    group: &'a OpGroup,
    /// 主站（`tx_rx` / `subdevice` 都要它）。
    maindevice: &'a MainDevice<'a>,
    /// 实例配置。
    cfg: &'a EcatCfg,
    /// 实例 ID（日志前缀）。
    inst_id: &'a str,
    /// 过程数据影子/缓存（唯一跨半边通信面）。
    cache: &'a Arc<Mutex<PdiCache>>,
    /// 累计计数（第二处跨半边通信面，全原子）。
    counters: &'a Arc<BusCounters>,
}

// # 邮箱事务为什么**直接 await**（不留「在途 future」）
//
// 我一开始按「控制半边也要与 SDO 并发」的思路写了
// `Inflight { fut: Pin<Box<dyn …>> }` 来跨迭代存住邮箱 future。那是**过度设计，而且
// 需要 `unsafe`**：future 借用 `SdRef<'maindevice, SubDevicePdi<'group, …>>`（两个独立
// 生命周期），存进局部变量要么抬 lifetime（一段 `transmute` + 一条「靠调用点保证 drop
// 顺序」的隐式不变式），要么写自引用结构（Pin/Unpin 地狱）。
//
// 而本文件的并发单位是「两半并发」（见 [`bus_body`]）：控制半边 `.await` 一个 SDO 时，
// 节拍半边照样被 poll——1 ms 的 LRW 不受影响，这正是设计 §三 要守的约束。控制半边在
// SDO 期间只是暂时不投递 Sample、不消费 cmd 通道，而这两件事本来就是串行的（从站邮箱
// 单缓冲），排队是固有语义而不是缺陷。
//
// 结论：这里直接 await，并用 `select!` 与 `token` 竞速来满足设计 §5-G6（停机不得被
// 在途 SDO 拖住）。少一个 `unsafe`、少一条隐式不变式。

/// 一次 SDO 写的执行：与 `token` 和 `sdo_timeout_ms` 双重竞速。
///
/// 两层超时各有分工：`sdo_timeout_ms` 管「从站不回邮箱」（业务/单从站问题，只回执
/// 失败），`token` 管「实例正在停机」（G6：不得让 REST 侧等到 HTTP 超时）。
/// 取消时返回的文本必须说明**结果未知**——SDO 可能已经落到对端只是没等到回复，谎报
/// 「已取消、未生效」会让运维以为可以安全重发。
#[allow(clippy::too_many_arguments)] // 8 个入参都是邮箱事务的必要坐标：砍掉 slave 会丢从站号（现场无法定位哪台）
async fn sdo_write_cancellable<'a>(
    sd: &SdRef<'a>,
    maindevice: &'a MainDevice<'a>,
    slave: u16,
    index: u16,
    sub: u8,
    kind: Kind,
    value: &Value,
    sdo_timeout: Duration,
    token: &CancellationToken,
) -> Result<(), String> {
    let label = format!("SDO 写 0x{index:04X}:{sub}:{}", kind.as_str());
    let fut = sdo_write_now(sd, maindevice, index, sub, kind, value);
    tokio::pin!(fut);
    tokio::select! {
        biased;
        () = token.cancelled() =>
            Err(format!("{label} 被停机中断（从站 #{slave} 可能已生效，结果未知）")),
        r = tokio::time::timeout(sdo_timeout, &mut fut) => match r {
            Err(_) => Err(format!(
                "{label} 超时（{}ms）：从站 #{slave} 未回复邮箱",
                sdo_timeout.as_millis()
            )),
            Ok(inner) => inner,
        },
    }
}

/// 按 `Kind` 下发一次 SDO 写（值先过校验闸 5，再进邮箱）。
///
/// 分派写成显式 `match` 而不是泛型辅助：`Kind` → Rust 类型的映射只有这一处，展开后
/// 每个分支的 `T` 一目了然，将来接 64 位类型时编译器会点名漏掉的分支。
async fn sdo_write_now<'a>(
    sd: &SdRef<'a>,
    maindevice: &'a MainDevice<'a>,
    index: u16,
    sub: u8,
    kind: Kind,
    value: &Value,
) -> Result<(), String> {
    address::check_write_value(kind, value)?;
    let bad = |e: EtherCrabError| classify(&e).to_string();
    match kind {
        Kind::Bool => sd
            .sdo_write(index, sub, value.as_bool().unwrap_or(false))
            .await
            .map_err(bad),
        Kind::U8 => sd
            .sdo_write(index, sub, value.as_u64().unwrap_or(0) as u8)
            .await
            .map_err(bad),
        Kind::I8 => sd
            .sdo_write(index, sub, value.as_i64().unwrap_or(0) as i8)
            .await
            .map_err(bad),
        Kind::U16 => sd
            .sdo_write(index, sub, value.as_u64().unwrap_or(0) as u16)
            .await
            .map_err(bad),
        Kind::I16 => sd
            .sdo_write(index, sub, value.as_i64().unwrap_or(0) as i16)
            .await
            .map_err(bad),
        Kind::U32 => sd
            .sdo_write(index, sub, value.as_u64().unwrap_or(0) as u32)
            .await
            .map_err(bad),
        Kind::I32 => sd
            .sdo_write(index, sub, value.as_i64().unwrap_or(0) as i32)
            .await
            .map_err(bad),
        Kind::F32 => sd
            .sdo_write(index, sub, value.as_f64().unwrap_or(0.0) as f32)
            .await
            .map_err(bad),
        Kind::U64 => {
            let v = value.as_u64().unwrap_or(0).to_le_bytes();
            sdo_write_large(sd, maindevice, index, sub, &v).await
        }
        Kind::I64 => {
            let v = value.as_i64().unwrap_or(0).to_le_bytes();
            sdo_write_large(sd, maindevice, index, sub, &v).await
        }
        Kind::Str64 => {
            let text = value.as_str().unwrap_or_default().as_bytes();
            let mut v = [0u8; 64];
            v[..text.len()].copy_from_slice(text);
            sdo_write_large(sd, maindevice, index, sub, &v).await
        }
    }
}

/// >4B SDO 下载：按写邮箱容量自动选 normal / segmented（G2）。
///
/// 邮箱布局每次写都从 SII + SM 寄存器恢复，而不是缓存在实例里：布局是从站的静态
/// 属性，但重连到不同批次模块时可能变化；一次写多读二十来个寄存器，换来的是不会
/// 用上一代布局去写新一代从站。写是低频通道，这笔开销可接受。
async fn sdo_write_large<'a>(
    sd: &SdRef<'a>,
    maindevice: &'a MainDevice<'a>,
    index: u16,
    sub: u8,
    data: &[u8],
) -> Result<(), String> {
    let layout = mailbox::discover(sd, maindevice).await?;
    mailbox::download(sd, maindevice, layout, index, sub, data).await
}

/// 读回各从站的过程数据分段长度（闸 1/2 的事实来源）。
///
/// 走 `io_raw()` 而不是 `SubDevice::io_segments()`：后者是 `pub(crate)`；且分段长度
/// 只有在 SM 配置完（SAFE-OP 起）才是真值，PRE-OP 读到的是 0。
fn segments_of<S: HasPdi>(
    group: &SubDeviceGroup<MAX_SUBDEVICES, MAX_PDI, DefaultLock, S>,
    maindevice: &MainDevice<'_>,
) -> Vec<Segment> {
    let mut segs = Vec::with_capacity(group.len());
    for sd in group.iter(maindevice) {
        let io = sd.io_raw();
        segs.push(Segment {
            input_len: io.inputs().len(),
            output_len: io.outputs().len(),
        });
    }
    segs
}

/// 读回从站身份指纹（`topology_expect` 的对照侧）。
fn identities<S: HasPdi>(
    group: &SubDeviceGroup<MAX_SUBDEVICES, MAX_PDI, DefaultLock, S>,
    maindevice: &MainDevice<'_>,
) -> Vec<FoundSlave> {
    group
        .iter(maindevice)
        .enumerate()
        .map(|(index, sd)| {
            let id = sd.identity();
            FoundSlave {
                index: u16::try_from(index).unwrap_or(u16::MAX),
                vendor_id: id.vendor_id,
                product_code: id.product_id,
            }
        })
        .collect()
}

/// 按 `Kind` 读一个 CoE 对象（§5-G4 的实测支持集内）。
///
/// 与写侧同样是显式 `match`：每个分支的 `T` 不同 ⇒ future 具体类型不同，展开后
/// 加类型时编译器会点名漏掉的分支。
async fn sdo_read_small(
    sd: &SdRef<'_>,
    index: u16,
    sub: u8,
    kind: Kind,
) -> Result<SampleValue, String> {
    let bad = |e: EtherCrabError| classify(&e).to_string();
    match kind {
        Kind::Bool => sd
            .sdo_read::<bool>(index, sub)
            .await
            .map(SampleValue::Bool)
            .map_err(bad),
        Kind::U8 => sd
            .sdo_read::<u8>(index, sub)
            .await
            .map(|v| SampleValue::UInt(u64::from(v)))
            .map_err(bad),
        Kind::I8 => sd
            .sdo_read::<i8>(index, sub)
            .await
            .map(|v| SampleValue::Int(i64::from(v)))
            .map_err(bad),
        Kind::U16 => sd
            .sdo_read::<u16>(index, sub)
            .await
            .map(|v| SampleValue::UInt(u64::from(v)))
            .map_err(bad),
        Kind::I16 => sd
            .sdo_read::<i16>(index, sub)
            .await
            .map(|v| SampleValue::Int(i64::from(v)))
            .map_err(bad),
        Kind::U32 => sd
            .sdo_read::<u32>(index, sub)
            .await
            .map(|v| SampleValue::UInt(u64::from(v)))
            .map_err(bad),
        Kind::I32 => sd
            .sdo_read::<i32>(index, sub)
            .await
            .map(|v| SampleValue::Int(i64::from(v)))
            .map_err(bad),
        Kind::F32 => sd
            .sdo_read::<f32>(index, sub)
            .await
            .map(|v| SampleValue::Float(f64::from(v)))
            .map_err(bad),
        Kind::U64 | Kind::I64 | Kind::Str64 => {
            unreachable!(">4B 类型由 sdo_read_now 走 raw upload")
        }
    }
}

/// 按 `Kind` 读一个 CoE 对象；>4B 类型走插件自己的 raw upload。
async fn sdo_read_now(
    sd: &SdRef<'_>,
    maindevice: &MainDevice<'_>,
    index: u16,
    sub: u8,
    kind: Kind,
) -> Result<SampleValue, String> {
    match kind {
        Kind::U64 => {
            let bytes = sdo_read_large(sd, maindevice, index, sub).await?;
            let raw: [u8; 8] = bytes
                .try_into()
                .map_err(|_| format!("SDO 0x{index:04X}:{sub} u64 读回长度不符"))?;
            Ok(SampleValue::UInt(u64::from_le_bytes(raw)))
        }
        Kind::I64 => {
            let bytes = sdo_read_large(sd, maindevice, index, sub).await?;
            let raw: [u8; 8] = bytes
                .try_into()
                .map_err(|_| format!("SDO 0x{index:04X}:{sub} i64 读回长度不符"))?;
            Ok(SampleValue::Int(i64::from_le_bytes(raw)))
        }
        Kind::Str64 => {
            let v = sdo_read_large(sd, maindevice, index, sub).await?;
            let end = v.iter().position(|&b| b == 0).unwrap_or(v.len());
            Ok(SampleValue::Str(
                String::from_utf8_lossy(&v[..end]).into_owned(),
            ))
        }
        _ => sdo_read_small(sd, index, sub, kind).await,
    }
}

/// >4B SDO 读：邮箱布局从 SII 恢复，走插件自己的 normal/segmented upload。
async fn sdo_read_large(
    sd: &SdRef<'_>,
    maindevice: &MainDevice<'_>,
    index: u16,
    sub: u8,
) -> Result<Vec<u8>, String> {
    let layout = mailbox::discover(sd, maindevice).await?;
    mailbox::upload(sd, maindevice, layout, index, sub).await
}

/// 一次 SDO 读：与 `token` 和 `sdo_timeout_ms` 双重竞速（分工同 [`sdo_write_cancellable`]）。
///
/// 读也要可中断 ——轮询是持续行为，停机时若卡在某个不回复的从站上，同样会把
/// 实例拖到 `sdo_timeout` 之外。
#[allow(clippy::too_many_arguments)] // 同上：从站号是错误文本的必要信息
async fn sdo_read_cancellable<'a>(
    sd: &SdRef<'a>,
    maindevice: &'a MainDevice<'a>,
    slave: u16,
    index: u16,
    sub: u8,
    kind: Kind,
    sdo_timeout: Duration,
    token: &CancellationToken,
) -> Result<SampleValue, String> {
    let label = format!("SDO 读 0x{index:04X}:{sub}:{}", kind.as_str());
    let fut = sdo_read_now(sd, maindevice, index, sub, kind);
    tokio::pin!(fut);
    tokio::select! {
        biased;
        () = token.cancelled() => Err(format!("{label} 被停机中断（从站 #{slave} 未确认）")),
        r = tokio::time::timeout(sdo_timeout, &mut fut) => match r {
            Err(_) => Err(format!(
                "{label} 超时（{}ms）：从站 #{slave} 未回复邮箱",
                sdo_timeout.as_millis()
            )),
            Ok(inner) => inner,
        },
    }
}

/// 取一个过程数据点的值（坏值 → `Null` + 计数，指南 §8.1）。
fn read_point(
    bytes: &[u8],
    byte: usize,
    bit: Option<u8>,
    kind: Kind,
    dev: &str,
    raw: &str,
    bad: &mut u64,
) -> SampleValue {
    match pdi::read_pdu(bytes, byte, bit, kind) {
        Ok(v) => v,
        Err(e) => {
            // 坏值必须可见：投 Null + 计数，不静默跳过、不用旧值冒充。
            tracing::warn!("[ethercatClient] dev {dev} 点 {raw} 取值失败: {e}");
            *bad += 1;
            SampleValue::Null
        }
    }
}

/// 从输入缓存聚合一台设备的 values。
///
/// `dead = true` ⇒ 过程数据陈旧，整片投 `Null`（设计 §4.4），而不是继续投最后一次好值。
/// SDO 点不在此取值：慢速通道只在写/显式读时访问（§4.1 `sdo_poll_ms` 首版为 0 = 不轮询）。
fn read_device(
    dev: &plan::DevPoints,
    inputs: &[Vec<u8>],
    dead: bool,
    bad: &mut u64,
    stale: &mut u64,
) -> BTreeMap<String, SampleValue> {
    let mut out = BTreeMap::new();
    for p in &dev.points {
        let Addr::Pdo {
            slave,
            byte,
            bit,
            kind,
            ..
        } = p.addr
        else {
            continue;
        };
        if dead {
            *stale += 1;
            out.insert(p.field.clone(), SampleValue::Null);
            continue;
        }
        let bytes = inputs
            .get(usize::from(slave))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        out.insert(
            p.field.clone(),
            read_point(bytes, byte, bit, kind, &dev.devid, &p.raw, bad),
        );
    }
    out
}

/// 组装一条 Sample；`values` 为空 ⇒ `None`（指南 F-9：空样本不投递）。
fn build_sample(
    hwid: &crate::types::Hwid,
    devid: &str,
    values: BTreeMap<String, SampleValue>,
) -> Option<Sample> {
    if values.is_empty() {
        return None;
    }
    Some(Sample {
        hwid: hwid.clone(),
        devid: devid.to_string(),
        values,
        timestamp: chrono::Local::now().timestamp(),
        quality: BTreeMap::new(),
    })
}

/// 发现从站、推进到 SAFE-OP，并跑完需要拓扑的校验闸（闸 1/2 + 指纹）。
async fn discover(
    inst_id: &str,
    maindevice: &MainDevice<'_>,
    cfg: &EcatCfg,
    plan: &mut Plan,
) -> Result<SafeGroup, EcatError> {
    let group = maindevice
        .init_single_group::<MAX_SUBDEVICES, MAX_PDI>(ethercrab::std::ethercat_now)
        .await
        .map_err(|e| classify(&e))?;
    if group.is_empty() {
        return Err(EcatError::Link(
            "总线上没有从站（对端未启动 / relay 未连通 / 网卡无 EtherCAT 流量）".to_string(),
        ));
    }
    tracing::info!(
        "[ethercatClient] inst {inst_id} 发现 {} 台从站（transport={:?}）",
        group.len(),
        cfg.resolved_transport()
    );
    let group = group
        .into_safe_op(maindevice)
        .await
        .map_err(|e| classify(&e))?;
    let segments = segments_of(&group, maindevice);
    let found = identities(&group, maindevice);
    plan::check_topology(plan, &segments);
    if !plan.rejected.is_empty() {
        tracing::warn!(
            "[ethercatClient] inst {inst_id} 拓扑校验拒绝 {} 个点（首个：{}）",
            plan.rejected.len(),
            plan.rejected[0].1
        );
    }
    if plan.devices.is_empty() {
        return Err(EcatError::Config(
            "全部点位都被拓扑校验拒绝（点表与从站分段不符），实例不进入 OP".to_string(),
        ));
    }
    check_fingerprint(&cfg.topology_expect, &found).map_err(EcatError::Config)?;
    Ok(group)
}

/// 给每个从站配置看门狗（缺口 G7：ethercrab 自己不写这些寄存器）。
///
/// divider 全 ESC 只有一份（0x0400）；PDI 与 SM/PDO 两类看门狗用同一时长——现场只想配
/// 一个数，而对端两类看门狗监控的是不同的死法（PDI 侧不读 / 主站侧不停拍）。
async fn apply_watchdogs(
    group: &SafeGroup,
    maindevice: &MainDevice<'_>,
    cfg: &EcatCfg,
    inst_id: &str,
) -> Result<(), EcatError> {
    let Some((divider, ticks)) = watchdog_regs(cfg.watchdog_ms).map_err(EcatError::Config)? else {
        tracing::debug!("[ethercatClient] inst {inst_id} watchdog_ms=0，显式不配看门狗");
        return Ok(());
    };
    for sd in group.iter(maindevice) {
        sd.register_write(RegisterAddress::WatchdogDivider, divider)
            .await
            .map_err(|e| classify(&e))?;
        sd.register_write(RegisterAddress::PdiWatchdog, ticks)
            .await
            .map_err(|e| classify(&e))?;
        sd.register_write(RegisterAddress::SyncManagerWatchdog, ticks)
            .await
            .map_err(|e| classify(&e))?;
    }
    tracing::debug!(
        "[ethercatClient] inst {inst_id} 看门狗 {}ms → divider={divider} ticks={ticks}",
        cfg.watchdog_ms
    );
    Ok(())
}

/// 一拍交换完成后的收尾：刷输入缓存、更新陈旧基线、计 WKC/AL 状态。
///
/// 独立成函数是因为 DC 与非 DC 走两个不同的上游方法（返回 `TxRxResponse<_, T>` 的 `T`
/// 不同），而收尾逻辑必须完全一致——两份拷贝迟早漂移。
fn record_beat(bus: &BusCtx<'_>, wkc: u16, states: &[SubDeviceState], dc_ns: Option<u64>) -> bool {
    let group = bus.group;
    let maindevice = bus.maindevice;
    let cache = bus.cache;
    let counters = bus.counters;
    counters.cycles.fetch_add(1, Ordering::Relaxed);
    let mut op_count = 0usize;
    for st in states {
        if *st == SubDeviceState::Op {
            op_count += 1;
        }
    }
    if wkc == 0 {
        counters.wkc_zero.fetch_add(1, Ordering::Relaxed);
    }
    if op_count != states.len() {
        counters.not_op.fetch_add(1, Ordering::Relaxed);
    }
    let mut c = cache.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(ns) = dc_ns {
        c.dc_time_ns = Some(ns);
    }
    let n = group.len();
    if c.slaves != n {
        // 运行中从站数变了（真机上意味着掉线后重扫）：重建输入与影子。影子清零而不是
        // 沿用旧宽度——旧偏移在新拓扑下可能指向别的从站的数据，那是静默的错值。
        c.slaves = n;
        c.inputs = vec![Vec::new(); n];
        c.outputs = vec![Vec::new(); n];
        c.outputs_dirty = false;
    }
    for (index, sd) in group.iter(maindevice).enumerate() {
        let io = sd.io_raw();
        if let Some(slot) = c.inputs.get_mut(index) {
            slot.clear();
            slot.extend_from_slice(io.inputs());
        }
    }
    c.wkc = wkc;
    // 「好拍」= WKC 非 0 且全部从站在 OP。任一不满足就**不**刷新 last_good，
    // 否则陈旧检测永远不触发（对端半死时我们会一直投上一次的残留值）。
    let good = wkc > 0 && op_count == states.len();
    if good {
        c.last_good = Some(Instant::now());
    }
    good
}

/// 过程数据节拍半边：每 `cycle_ms` 一次「推输出 → `tx_rx` → 收输入」。
///
/// 本函数是**唯一**触碰 group PDI 锁的地方（见 [`PdiCache`] 的并发纪律）。
async fn pdi_cycle(bus: &BusCtx<'_>, token: &CancellationToken) -> Result<(), EcatError> {
    let group = bus.group;
    let maindevice = bus.maindevice;
    let cfg = bus.cfg;
    let inst_id = bus.inst_id;
    let cache = bus.cache;
    let counters = bus.counters;
    let cycle = Duration::from_millis(cfg.cycle_ms);
    let mut ticker = tokio::time::interval(cycle);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // 静默上界：超过它就**拆掉这一代**去重连。见下面循环末尾的说明。
    let silent_limit = reconnect_after(cfg);
    let entered_at = Instant::now();
    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return Ok(()),
            _ = ticker.tick() => {}
        }
        let started = Instant::now();

        // 1) 有改动才推输出：`io_raw_mut().outputs()` 直接给出**该从站**的输出切片
        //    （ethercrab 内部按 IoRanges 切），不必自算组内偏移。写锁每次迭代即释放。
        let shadow = {
            let mut c = cache.lock().unwrap_or_else(|p| p.into_inner());
            if c.outputs_dirty {
                c.outputs_dirty = false;
                Some((c.outputs.clone(), c.write_seq))
            } else {
                None
            }
        };
        let mut pending_flush: Option<u64> = None;
        if let Some((shadow, seq)) = shadow {
            tracing::debug!(
                "[ethercatClient] inst {inst_id} 推输出影子：{} 台从站 seq={seq}",
                shadow.len()
            );
            for (index, bytes) in shadow.iter().enumerate() {
                let Ok(sd) = group.subdevice(maindevice, index) else {
                    continue;
                };
                let mut io = sd.io_raw_mut();
                let slot = io.outputs();
                let n = slot.len().min(bytes.len());
                tracing::debug!(
                    "[ethercatClient] inst {inst_id} 从站 #{index} 输出段 {} 字节，影子 {} 字节，复制 {n}",
                    slot.len(),
                    bytes.len()
                );
                slot[..n].copy_from_slice(&bytes[..n]);
            }
            pending_flush = Some(seq);
        }

        // 2) 交换过程数据。
        //
        // **必须与 `token` 竞速**——这条是 e2e 用一次 2.01s 的停机超时逼出来的：
        // `tx_rx` 等帧回复的上界是 `Timeouts::pdu` = `io_timeout_ms`（可配到 120s）。
        // 不竞速的话停机延迟就由点表里的超时决定，而设计 §三 承诺的是「cancel 后
        // ≤2s 退出」，那个 2s 不该跟着 `io_timeout_ms` 漂。
        // 被取消时直接返回 Ok：本代的组与主站随后整体丢弃重建，不存在半途状态。
        if cfg.dc {
            // DC 只做只读观测（设计 §8：不做同步控制环）。用 `tx_rx_sync_system_time`
            // 顺带带回 ESC 系统时间，不额外占一帧；`extra=None` 表示对端不支持 DC。
            let fut = group.tx_rx_sync_system_time(maindevice);
            tokio::pin!(fut);
            let r = tokio::select! {
                biased;
                () = token.cancelled() => return Ok(()),
                r = &mut fut => r.map_err(|e| {
                    let c = classify(&e);
                    tracing::warn!("[ethercatClient] inst {inst_id} DC 拍交换失败: {c}");
                    c
                })?,
            };
            if r.extra.is_none() {
                counters.dc_miss.fetch_add(1, Ordering::Relaxed);
            }
            let good = record_beat(bus, r.working_counter, &r.subdevice_states, r.extra);
            if good {
                if let Some(seq) = pending_flush.take() {
                    let mut c = cache.lock().unwrap_or_else(|p| p.into_inner());
                    c.flushed_seq = c.flushed_seq.max(seq);
                }
            }
        } else {
            let fut = group.tx_rx(maindevice);
            tokio::pin!(fut);
            let r = tokio::select! {
                biased;
                () = token.cancelled() => return Ok(()),
                r = &mut fut => r.map_err(|e| {
                    let c = classify(&e);
                    if c.is_link() {
                        tracing::warn!("[ethercatClient] inst {inst_id} 过程数据交换失败: {c}");
                    }
                    c
                })?,
            };
            let good = record_beat(bus, r.working_counter, &r.subdevice_states, None);
            if good {
                if let Some(seq) = pending_flush.take() {
                    let mut c = cache.lock().unwrap_or_else(|p| p.into_inner());
                    c.flushed_seq = c.flushed_seq.max(seq);
                }
            }
        }

        // 节拍 overrun 可见化：4 ms 循环里一次 200 ms 的邮箱/调度抖动必须留痕，
        // 否则性能退化在测试与现场都只能靠猜。
        let elapsed = started.elapsed();
        if elapsed > cycle.saturating_mul(2) {
            tracing::debug!(
                "[ethercatClient] inst {inst_id} 节拍 overrun: 本拍 {elapsed:?} > 2×{cycle:?}"
            );
        }

        // **过程数据静默 ⇒ 拆代重连**（T7 恢复 e2e 逼出来的真实缺陷）。
        //
        // 现象：对端进程重启（从站掉电再上电）后，`tx_rx` 依然**每拍返回 Ok**，只是
        // WKC=0、从站状态回到 INIT。上游没有任何「OP 期间自动重新扫描/重新配置」的
        // 语义，于是本代循环会在一条实际已死的总线上永远转下去：投递侧只能持续投
        // Null（rtdata 按 F-3/F-4 保留旧值不覆盖 ⇒ 时间戳冻结），现场看到的就是
        // 「实例活着、日志没报错、数据永远不动」。
        //
        // 判据用「距离上一次好拍静默多久」而不是「连续多少拍 WKC=0」：后者在慢循环
        // （cycle_ms=1000）下要等 30s，在前者（cycle_ms=1）下几拍就误拆——静默时长
        // 才是与业务无关的统一量。
        let silent = {
            let c = cache.lock().unwrap_or_else(|p| p.into_inner());
            match c.last_good {
                Some(t) => t.elapsed(),
                // 从未成功过：从进入 OP 起算（否则建组耗时也会被算成静默）。
                None => entered_at.elapsed(),
            }
        };
        if silent > silent_limit {
            tracing::warn!(
                "[ethercatClient] inst {inst_id} 过程数据静默 {silent:?} 无成功拍，超过 {silent_limit:?} ⇒ 拆本代重新配置（对端重启/从站掉电？）"
            );
            return Err(EcatError::Link(format!(
                "过程数据静默 {silent:?}（WKC=0 或从站不在 OP）"
            )));
        }
    }
}

/// 静默多久就重建这一代。
///
/// 下界 1s 是刻意的：比任何合理的 `publish_ms×3` 都长，避免「对端刚好慢一拍」就把
/// 总线拆了（重配的代价是几十毫秒到秒级的数据空窗 + 从站状态机重跑）。上界跟着
/// 陈旧窗口走，保证「投 Null」和「拆代重连」这两个动作的先后是：先降质量、再重连。
fn reconnect_after(cfg: &EcatCfg) -> Duration {
    Duration::from_millis(cfg.publish_ms.saturating_mul(STALE_FACTOR)).max(Duration::from_secs(1))
}

/// 把一条写命令落到输出影子。
///
/// 值域校验由 [`pdi::write_pdu`] 内部先行（越界/非有限一律在改动缓冲之前失败）。
fn apply_shadow_write(
    cache: &Arc<Mutex<PdiCache>>,
    slave: u16,
    byte: usize,
    bit: Option<u8>,
    kind: Kind,
    value: &Value,
) -> Result<u64, String> {
    let mut c = cache.lock().unwrap_or_else(|p| p.into_inner());
    let idx = usize::from(slave);
    let need = byte
        .checked_add(kind.width())
        .ok_or_else(|| format!("EtherCAT 偏移溢出: byte={byte}"))?;
    let slot = shadow_slot(&mut c, idx, byte, need)?;
    let out = pdi::write_pdu(slot, byte, bit, kind, value);
    if out.is_ok() {
        c.outputs_dirty = true;
        c.write_seq = c.write_seq.wrapping_add(1);
    }
    out.map(|()| c.write_seq)
}

/// 取某从站的输出影子切片，并把三种「写不进去」分开报（每种都要现场读得懂）。
///
/// 判定顺序是刻意的：先拓扑内 → 再有无输出段 → 最后长度。反了会把「这个从站压根
/// 没有输出」说成「偏移越界」，运维会去改点表偏移，而真因是选错了从站/模块。
fn shadow_slot(
    c: &mut PdiCache,
    slave: usize,
    byte: usize,
    need: usize,
) -> Result<&mut [u8], String> {
    if slave >= c.slaves {
        return Err(format!(
            "EtherCAT 写目标从站 #{slave} 不在拓扑内（当前 {} 台）",
            c.slaves
        ));
    }
    let len = c.outputs.get(slave).map_or(0, Vec::len);
    if len == 0 {
        return Err(format!("从站 #{slave} 无输出段（该从站不接收过程数据）"));
    }
    if len < need {
        return Err(format!(
            "EtherCAT 写越界: 从站 #{slave} 输出段 {len} 字节, 偏移 {byte} 起需要 {need}"
        ));
    }
    Ok(&mut c.outputs[slave])
}

/// 停机/通道关闭时把通道里剩余的命令全部拒掉（指南 F-2：任何路径都不让调用方空等）。
fn drain_and_abort(req_rx: &mut mpsc::Receiver<BusReq>, reason: &str) {
    let mut n = 0usize;
    while let Ok(m) = req_rx.try_recv() {
        m.abort(reason);
        n += 1;
    }
    if n > 0 {
        tracing::debug!("[ethercatClient] 停止窗口拒掉 {n} 条未处理写命令");
    }
}

/// 轮询一遍全部慢速通道点，返回 `devid -> (field -> 值)`。
///
/// 为什么串行、且为什么放在投递半边：从站邮箱是单缓冲的串行通道（见
/// 「邮箱事务为什么直接 await」一节），并行发只会互相踩；而这条半边与 [`pdi_cycle`]
/// 并发，所以秒级的邮箱往返不会吃掉毫秒级的过程数据节拍。
///
/// 读失败**不**拆链：abort / 超时只让该点投 `Null`（坏值可见，§8.1），其余点继续。
/// 一台不支持某对象的从站不该让整条总线重连（§5-G5）。
async fn poll_sdo_points(
    bus: &BusCtx<'_>,
    points: &[plan::SdoPoint],
    sdo_timeout: Duration,
    token: &CancellationToken,
) -> BTreeMap<String, BTreeMap<String, SampleValue>> {
    let mut out: BTreeMap<String, BTreeMap<String, SampleValue>> = BTreeMap::new();
    for point in points {
        if token.is_cancelled() {
            return out;
        }
        let sd = match bus
            .group
            .subdevice(bus.maindevice, usize::from(point.slave))
        {
            Ok(sd) => sd,
            Err(e) => {
                // 轮询中途拓扑变了（从站掉线）：该点给 Null，继续下一个。
                tracing::debug!(
                    "[ethercatClient] inst {} 点 {} 的从站 #{} 暂不可达: {}",
                    bus.inst_id,
                    point.field,
                    point.slave,
                    classify(&e)
                );
                out.entry(point.devid.clone())
                    .or_default()
                    .insert(point.field.clone(), SampleValue::Null);
                continue;
            }
        };
        let result = sdo_read_cancellable(
            &sd,
            bus.maindevice,
            point.slave,
            point.index,
            point.sub,
            point.kind,
            sdo_timeout,
            token,
        )
        .await;
        let value = match result {
            Ok(v) => {
                bus.counters.sdo_ok.fetch_add(1, Ordering::Relaxed);
                v
            }
            Err(e) => {
                bus.counters.sdo_fail.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    "[ethercatClient] inst {} 轮询失败：点 {} 0x{:04X}:{} {}: {e}",
                    bus.inst_id,
                    point.field,
                    point.index,
                    point.sub,
                    point.kind.as_str()
                );
                SampleValue::Null
            }
        };
        out.entry(point.devid.clone())
            .or_default()
            .insert(point.field.clone(), value);
    }
    out
}

/// 把慢速通道的值并进一台设备的过程数据 values。
///
/// §4.4 的一致性要求：过程数据被判陈旧（`dead`）时，同一台设备的 SDO 点也必须投
/// `Null`——否则一条 Sample 里一半写着「质量不好」、另一半还在投上一次缓存的
/// 「好值」，下游无法据此判断。从没轮询过的点同样投 `Null`（不投 0 冒充）。
fn merge_values(
    mut pdo: BTreeMap<String, SampleValue>,
    sdo: Option<&BTreeMap<String, SampleValue>>,
    points: &[&plan::SdoPoint],
    dead: bool,
) -> BTreeMap<String, SampleValue> {
    for point in points {
        let value = match (dead, sdo.and_then(|m| m.get(&point.field)).cloned()) {
            (false, Some(v)) => v,
            _ => SampleValue::Null,
        };
        pdo.insert(point.field.clone(), value);
    }
    pdo
}

/// 投递 + 控制半边：抽稀投 Sample、消费写命令、串行执行邮箱事务。
///
/// 并发纪律同 [`pdi_cycle`]：本半边**绝不**碰 group PDI 锁（PDO 写落到 [`PdiCache`] 的
/// 输出影子，由节拍半边下一拍推上总线）。SDO 直接 await——见「邮箱事务为什么直接 await」。
#[allow(clippy::too_many_arguments)] // 剩下的确实都是独立入参：宿主/出口/点表/通道/令牌
async fn publish_and_control(
    ctx: &HostContext,
    tx: &SampleSender,
    bus: &BusCtx<'_>,
    plan: &Plan,
    req_rx: &mut mpsc::Receiver<BusReq>,
    token: &CancellationToken,
) -> Result<(), EcatError> {
    let cfg = bus.cfg;
    let inst_id = bus.inst_id;
    let cache = bus.cache;
    let counters = bus.counters;
    let publish = Duration::from_millis(cfg.publish_ms);
    let stale_after = publish.saturating_mul(u32::try_from(STALE_FACTOR).unwrap_or(3));
    let mut ticker = tokio::time::interval(publish);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let sdo_timeout = Duration::from_millis(cfg.sdo_timeout_ms);
    // 慢速通道点的轮询节律（§4.1：`sdo_poll_ms = 0` ⇒ 不轮询）。
    //
    // 缓存上一轮的值是刻意的：`publish_ms` 常小于 `sdo_poll_ms`，若每拍都去敲邮箱，
    // 1 ms 节拍的实例会把从站邮箱打满；只按 `sdo_poll_ms` 取数、中间几拍复用最近一次
    // 结果，才是 §4.1 那个字段的本意。
    let sdo_points = plan::sdo_points(plan);
    let poll = Duration::from_millis(cfg.sdo_poll_ms);
    let mut next_poll = if poll.is_zero() || sdo_points.is_empty() {
        None
    } else {
        Some(Instant::now())
    };
    let mut sdo_cache: BTreeMap<String, BTreeMap<String, SampleValue>> = BTreeMap::new();
    let mut bad: u64 = 0;
    let mut stale: u64 = 0;

    // G3 的对象级诊断：一次性、只读、失败只降级为日志（见函数注释）。
    run_mapping_diagnostics(bus, plan, sdo_timeout, token).await;

    loop {
        let snapshot = cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .inputs
            .clone();
        let dead = cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_stale(stale_after);
        // `select!` 只做「取事件」，副作用在下面的 match 里做：停机时才能一次把通道里
        // 剩下的命令全部拒掉，而不是留一条在 buffer 里等一个不会来的处理者。
        enum Ev {
            Cancelled,
            Closed,
            Req(BusReq),
            Publish,
        }
        let ev = tokio::select! {
            biased;
            () = token.cancelled() => Ev::Cancelled,
            m = req_rx.recv() => match m { Some(x) => Ev::Req(x), None => Ev::Closed },
            _ = ticker.tick() => Ev::Publish,
        };
        match ev {
            Ev::Cancelled => {
                drain_and_abort(req_rx, "实例停止");
                return Ok(());
            }
            Ev::Closed => {
                drain_and_abort(req_rx, "控制通道已关闭");
                return Ok(());
            }
            Ev::Req(req) => {
                handle_req(req, bus, token, sdo_timeout).await;
            }
            Ev::Publish => {
                // 到点就先轮询：这样同一拍投出去的值是刚取到的，而不是上一轮的残留。
                if let Some(at) = next_poll {
                    if Instant::now() >= at {
                        sdo_cache = poll_sdo_points(bus, &sdo_points, sdo_timeout, token).await;
                        // 落后超过一个周期就按 now 重排（Skip 语义）：邮箱慢就少轮几次，
                        // 不追补欠账，否则一轮慢轮询会引发后面连环立刻再轮。
                        next_poll = Some(Instant::now() + poll);
                    }
                }
                let mut published = 0usize;
                for dev in &plan.devices {
                    let owned: Vec<&plan::SdoPoint> =
                        sdo_points.iter().filter(|p| p.devid == dev.devid).collect();
                    let pdo = read_device(dev, &snapshot, dead, &mut bad, &mut stale);
                    if pdo.is_empty() && owned.is_empty() {
                        continue;
                    }
                    let values = merge_values(pdo, sdo_cache.get(&dev.devid), &owned, dead);
                    let Some(sample) = build_sample(&ctx.hwid, &dev.devid, values) else {
                        continue;
                    };
                    if tx.send(sample).await.is_err() {
                        tracing::warn!("[ethercatClient] inst {inst_id} hub 已关闭，停止采集");
                        return Ok(());
                    }
                    published += 1;
                }
                if published == 0 {
                    // 一台都没投出去（点位全是 SDO / 全被拒）⇒ 抽稀丢弃计数，让
                    // 「静默不产数」在 /metrics 上可见（§4.4）。
                    counters.dropped.fetch_add(1, Ordering::Relaxed);
                }
                if bad > 0 {
                    counters
                        .bad
                        .fetch_add(std::mem::take(&mut bad), Ordering::Relaxed);
                }
                if stale > 0 {
                    counters
                        .stale
                        .fetch_add(std::mem::take(&mut stale), Ordering::Relaxed);
                }
            }
        }
    }
}

/// 处理一条写命令（PDO 落影子 / SDO 走邮箱）。
async fn handle_req(
    req: BusReq,
    bus: &BusCtx<'_>,
    token: &CancellationToken,
    sdo_timeout: Duration,
) {
    let group = bus.group;
    let maindevice = bus.maindevice;
    let inst_id = bus.inst_id;
    let cache = bus.cache;
    let counters = bus.counters;
    match req {
        BusReq::PdoWrite {
            slave,
            byte,
            bit,
            kind,
            value,
            ack,
        } => {
            let outcome = apply_shadow_write(cache, slave, byte, bit, kind, &value);
            let outcome = match outcome {
                Ok(target) => {
                    // 回执语义：不是「影子已改」，而是「至少一个成功 tx_rx 已把这个
                    // 写序号带上总线」。代际切换/链路坏掉时宁可回错，也不静默丢写。
                    let wait = Duration::from_millis(bus.cfg.cycle_ms.saturating_mul(5).max(50));
                    let deadline = Instant::now() + wait;
                    loop {
                        {
                            let c = cache.lock().unwrap_or_else(|p| p.into_inner());
                            if c.flushed_seq >= target {
                                tracing::debug!(
                                    "[ethercatClient] inst {inst_id} PDO 写 slave={slave} byte={byte}                                      bit={bit:?} kind={} target_seq={target} flushed_seq={}",
                                    kind.as_str(),
                                    c.flushed_seq
                                );
                                break Ok(());
                            }
                        }
                        if Instant::now() >= deadline {
                            break Err(format!(
                                "PDO 写已入影子但未在 {wait:?} 内确认上线（链路/代际切换中，结果未知）"
                            ));
                        }
                        tokio::select! {
                            biased;
                            () = token.cancelled() => break Err(
                                "PDO 写被停机中断（影子已改，结果未知）".to_string()
                            ),
                            () = tokio::time::sleep(Duration::from_millis(1)) => {}
                        }
                    }
                }
                Err(e) => Err(e),
            };
            {
                let c = cache.lock().unwrap_or_else(|p| p.into_inner());
                tracing::debug!(
                    "[ethercatClient] inst {inst_id} PDO 写 slave={slave} byte={byte} bit={bit:?}                      kind={} outcome={:?} cache_slaves={} output_len={} dirty={}",
                    kind.as_str(),
                    outcome.as_ref().err(),
                    c.slaves,
                    c.outputs.get(usize::from(slave)).map_or(0, Vec::len),
                    c.outputs_dirty
                );
            }
            if let Err(e) = &outcome {
                // 值域/越界 = 业务失败：回执报错，链路保持。
                counters.rejects.fetch_add(1, Ordering::Relaxed);
                tracing::warn!("[ethercatClient] inst {inst_id} PDO 写被拒: {e}");
            }
            let _ = ack.send(outcome);
        }
        BusReq::SdoWrite {
            slave,
            index,
            sub,
            kind,
            value,
            ack,
        } => {
            // 值域闸在下发**之前**：非法载荷不该占邮箱窗口，也不该让 REST 侧等一个
            // 必然失败的往返。
            if let Err(e) = address::check_write_value(kind, &value) {
                counters.rejects.fetch_add(1, Ordering::Relaxed);
                tracing::warn!("[ethercatClient] inst {inst_id} SDO 写被拒: {e}");
                let _ = ack.send(Err(e));
                return;
            }
            let sd = match group.subdevice(maindevice, usize::from(slave)) {
                Ok(sd) => sd,
                Err(e) => {
                    counters.rejects.fetch_add(1, Ordering::Relaxed);
                    let _ = ack.send(Err(format!("从站 #{slave} 不在组内: {}", classify(&e))));
                    return;
                }
            };
            let outcome = sdo_write_cancellable(
                &sd,
                bus.maindevice,
                slave,
                index,
                sub,
                kind,
                &value,
                sdo_timeout,
                token,
            )
            .await;
            match &outcome {
                Ok(()) => {
                    counters.sdo_ok.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => {
                    counters.sdo_fail.fetch_add(1, Ordering::Relaxed);
                    // abort（对端明确拒）/ 超时（对端没回）都只回执，**不拆链**：
                    // 过程数据还在动就说明链路是好的，把一次误配升级成整条总线重连
                    // 是过度反应（设计 §5-G5）。
                    tracing::warn!("[ethercatClient] inst {inst_id} {e}");
                }
            }
            let _ = ack.send(outcome);
        }
    }
}

/// 一次「建组 → 校验 → OP → 两半并发循环」的尝试（一代）。
///
/// 返回前一定把 `PduLoop` 交回 `loop_tx`，否则存储槽报废（见 [`StorageLease`]）。
#[allow(clippy::too_many_arguments)]
async fn run_bus_attempt(
    ctx: HostContext,
    inst_id: String,
    cfg: EcatCfg,
    mut plan: Plan,
    tx: SampleSender,
    pdu_loop: PduLoop<'static>,
    mut req_rx: mpsc::Receiver<BusReq>,
    loop_tx: oneshot::Sender<PduLoop<'static>>,
    counters: Arc<BusCounters>,
    token: CancellationToken,
) -> BusExit {
    let maindevice = MainDevice::new(
        pdu_loop,
        Timeouts {
            // 状态机迁移要等对端 ESC 走完（KickCAT 从站 PRE-OP→SAFE-OP 需 SM 校验），给 10s；
            // 单次帧交换与 io_timeout_ms 同量级；邮箱回复等 sdo_timeout_ms。
            state_transition: Duration::from_secs(10),
            pdu: Duration::from_millis(cfg.io_timeout_ms.min(20_000)),
            wait_loop_delay: Duration::from_millis(1),
            mailbox_response: Duration::from_millis(cfg.sdo_timeout_ms),
            ..Default::default()
        },
        MainDeviceConfig::default(),
    );

    let exit = bus_body(
        &ctx,
        &inst_id,
        &cfg,
        &mut plan,
        &tx,
        &maindevice,
        &mut req_rx,
        &counters,
        &token,
    )
    .await;

    // 只用 `release()`，**不用** `release_all()`——这条是恢复 e2e 用真故障换来的结论：
    // `release_all()` 会置存储级 `exit_flag`（上游语义：告诉 TX/RX 循环「收摊」），而本
    // 插件的 transport 线程是**整个实例一份**、跨代复用的。用 `release_all()` 的结果是
    // 第 1 代结束时 transport 就永久退出，第 2 代（重连）发出去的帧没人搬，快照文件
    // 停更、时间戳不再前进——对端明明回来了却永远恢复不了。transport 的停止只由
    // 取消令牌驱动（见 `Source::run` 末尾），这里只交回 PduLoop。
    //
    // SAFETY: `bus_body` 返回时组已 drop，不存在仍在使用本 `MainDevice` 配出的组句柄的
    // 代码路径（上游 examples/release.rs 的同一前提）。
    let freed = unsafe { maindevice.release() };
    // 接收端可能在停机路径已放弃（run 侧超时）——发送失败不是错误。
    let _ = loop_tx.send(freed);
    exit
}

/// 建组 → 看门狗 → OP → 「节拍 ∥ 投递/控制」。
#[allow(clippy::too_many_arguments)]
async fn bus_body(
    ctx: &HostContext,
    inst_id: &str,
    cfg: &EcatCfg,
    plan: &mut Plan,
    tx: &SampleSender,
    maindevice: &MainDevice<'_>,
    req_rx: &mut mpsc::Receiver<BusReq>,
    counters: &Arc<BusCounters>,
    token: &CancellationToken,
) -> BusExit {
    // `plan` 先借给 discover 过闸；两半循环只读它，故之后转成不可变引用。
    let safe = match discover(inst_id, maindevice, cfg, plan).await {
        Ok(g) => g,
        Err(e) => return classify_exit(e),
    };
    if let Err(e) = apply_watchdogs(&safe, maindevice, cfg, inst_id).await {
        return classify_exit(e);
    }
    let out_lens: Vec<usize> = safe
        .iter(maindevice)
        .map(|sd| sd.io_raw().outputs().len())
        .collect();
    let group = match safe.into_op(maindevice).await {
        Ok(g) => g,
        Err(e) => {
            let c = classify(&e);
            tracing::warn!("[ethercatClient] inst {inst_id} 进入 OP 失败: {c}");
            return classify_exit(c);
        }
    };
    tracing::info!(
        "[ethercatClient] inst {inst_id} 已进入 OP：{} 台从站 / cycle {}ms / publish {}ms",
        group.len(),
        cfg.cycle_ms,
        cfg.publish_ms
    );

    let cache = Arc::new(Mutex::new(PdiCache::new(&out_lens)));

    // 两半并发跑，但**任一半先返回就必须收摊**：它们是同一条总线的两个视角，一半死了
    // 另一半继续跑只会产生「假活」（例如 hub 已关闭、投递侧退出，而节拍侧还在刷缓存）。
    // 所以不是裸 `join`，而是「先完成的那个决定退出，另一个用子令牌叫醒后再等它收尾」。
    // 子令牌只影响本代的两半——外层 token 归 `run` 管（它还要用它关 transport 线程），
    // 这里不能擅自 cancel 外层。
    let half = token.child_token();
    let bus = BusCtx {
        group: &group,
        maindevice,
        cfg,
        inst_id,
        cache: &cache,
        counters,
    };
    let pdi = pdi_cycle(&bus, &half);
    let ctl = publish_and_control(ctx, tx, &bus, plan, req_rx, &half);
    tokio::pin!(pdi);
    tokio::pin!(ctl);

    // 两半各自记「是否已完成」。这不是可有可无的样板：`select!` poll 一个**已经返回
    // Ready 的** `&mut future` 会直接 panic（`async fn resumed after completion`），
    // 所以第二个 select 绝不能把已完成的那半再放进去。e2e 第一跑就把这条炸出来了。
    let mut pdi_done: Option<Result<(), EcatError>> = None;
    let mut ctl_done: Option<Result<(), EcatError>> = None;

    tokio::select! {
        biased;
        r = &mut pdi, if pdi_done.is_none() => pdi_done = Some(r),
        r = &mut ctl, if ctl_done.is_none() => ctl_done = Some(r),
    }
    // 一半退出 ⇒ 收摊：cancel 子令牌叫醒另一半。
    half.cancel();
    // 另一半看到子令牌取消后最迟一个周期内返回；这里必须等它——两半都借用 `group`，
    // `MainDevice::release` 的前提是借用全部结束。
    while pdi_done.is_none() || ctl_done.is_none() {
        tokio::select! {
            biased;
            r = &mut pdi, if pdi_done.is_none() => pdi_done = Some(r),
            r = &mut ctl, if ctl_done.is_none() => ctl_done = Some(r),
        }
    }

    // 两半的错误都要看见（吞任何一个都会把「邮箱半边挂了」伪装成正常停机）。
    let mut outcome: Result<(), EcatError> = Ok(());
    for done in [pdi_done, ctl_done].into_iter().flatten() {
        if outcome.is_ok() {
            outcome = done;
        }
    }
    // 这里**不**显式 `drop(group)`：两半 future 借用着它，显式 drop 会撞上借用检查
    // （E0505）。Rust 的局部变量按声明逆序析构——`ctl`/`pdi`/`cache`/`half` 都先于
    // `group` 消失，因此本函数返回时借用已全部结束，调用方可以安全 `release`。
    match outcome {
        Ok(()) => BusExit::Stopping,
        Err(e) => classify_exit(e),
    }
}

/// `ethercatClient`：EtherCAT 主站南向采集插件。
///
/// 无状态：全部运行态在 `run` 内构造，实例之间只共享 [`STORAGE_POOL`]。
#[derive(Debug)]
pub struct EthercatClient;

/// transport 线程的产出：句柄能否回收 + 运行统计。
enum TransportEnd {
    /// 句柄已交还，可放回存储池。
    Returned((PduTx<'static>, PduRx<'static>), RelayStats),
    /// 句柄不可回收（例如 Lane A 传输出错），本槽必须报废。
    Lost(String),
}

/// 起 transport 线程（Lane A / Lane B 各自的形态）。
fn spawn_transport(
    resolved: Transport,
    cfg: &EcatCfg,
    ctx: &HostContext,
    inst_id: &str,
    ptx: PduTx<'static>,
    prx: PduRx<'static>,
    token: &CancellationToken,
) -> tokio::task::JoinHandle<TransportEnd> {
    let cancel = token.clone();
    let trace = FrameTrace {
        registry: ctx.trace_registry.clone(),
        inst_id: inst_id.to_string(),
    };
    match resolved {
        Transport::Relay => {
            let endpoint = PathBuf::from(&cfg.relay_endpoint);
            tokio::task::spawn_blocking(move || {
                let (handles, stats) =
                    run_relay_transport(ptx, prx, &endpoint, &cancel, Some(&trace));
                TransportEnd::Returned(handles, stats)
            })
        }
        _ => {
            let iface = cfg.interface.clone();
            tokio::task::spawn_blocking(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    tracing::error!("[ethercatClient] Lane A runtime 创建失败");
                    // 没碰过句柄，release 后归还即可。
                    return TransportEnd::Returned(
                        (ptx.release(), prx.release()),
                        RelayStats::default(),
                    );
                };
                rt.block_on(async move {
                    // `tx_rx_task` 先返回 `io::Result<impl Future>`：建 socket 就失败的
                    // 常见原因是网卡名不对 / 没有 CAP_NET_RAW。这一层必须在 select 之外
                    // 处理掉，否则 `Result` 不是 future，编译不过（更糟的是会被误当成
                    // 「传输已启动」而让主站对着空气等超时）。
                    let fut = match ethercrab::std::tx_rx_task(&iface, ptx, prx) {
                        Ok(f) => f,
                        Err(e) => {
                            tracing::error!(
                                "[ethercatClient] Lane A 打开网卡 {iface} 失败: {e}（检查网卡名与 CAP_NET_RAW；无 root 请改用 transport=relay）"
                            );
                            return TransportEnd::Lost(format!("Lane A 打开网卡失败: {e}"));
                        }
                    };
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => TransportEnd::Lost(
                            "停机取消，Lane A 传输句柄不可回收".to_string(),
                        ),
                        r = fut => match r {
                            Ok(h) => TransportEnd::Returned(h, RelayStats::default()),
                            Err(e) => {
                                tracing::warn!("[ethercatClient] Lane A 传输退出: {e}");
                                TransportEnd::Lost(format!("Lane A 传输错误: {e}"))
                            }
                        },
                    }
                })
            })
        }
    }
}

#[async_trait::async_trait]
impl Source for EthercatClient {
    fn name(&self) -> &'static str {
        "ethercatClient"
    }

    async fn run(
        &self,
        ctx: HostContext,
        inst: crate::types::InstConfig,
        tx: SampleSender,
        mut cmd_rx: mpsc::Receiver<CtlMessage>,
        token: CancellationToken,
    ) {
        // 内部一律用**子令牌**：停机要能叫醒 transport 与两半循环，但绝不能去
        // cancel 管理器给的那把。supervisor 的判据是「管理器令牌未被取消 = 实例不是
        // 被主动停的」，据此把异常退出标成 Failed（M3 自愈可信）。
        //
        // 先前在末尾直接 `token.cancel()`：配置/设备类致命错误（点表全被拒、从站
        // 拒绝进 OP、存储槽耗尽）也走这一行，于是实例明明已经死了、/inststatus
        // 却永远显示 Running，运维看不到任何异常。子令牌随父令牌取消而自动取消，
        // 所以 stop 路径的唤醒语义完全不变。
        // 回归锁：`tests/ecat_client_relay_e2e.rs::ecat_stays_failed_when_slave_refuses_op`。
        let token = token.child_token();
        let inst_id = inst.inst_id.as_str().to_string();
        let cfg = match config::parse_cfg(&inst.app_config) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("[ethercatClient] inst {inst_id} bad config: {e}");
                return;
            }
        };
        let resolved = cfg.resolved_transport();
        if resolved == Transport::Xdp {
            // 设计 §8：AF_XDP 配置项接受但首版不接线（性能不作承诺）。静默降级成 raw
            // 会让运维以为跑的是 XDP，因此这里拒绝启动并说清楚。
            tracing::error!(
                "[ethercatClient] inst {inst_id} transport=xdp 首版未接线，请改用 raw 或 relay"
            );
            return;
        }
        let (expanded, acl) =
            match crate::model::expand::expand_with_acl(&ctx.lux, &inst.devices).await {
                Ok(d) => d,
                Err(e) => {
                    tracing::error!(
                        "[ethercatClient] inst {inst_id} 绑定展开失败（设备未注册？）: {e}"
                    );
                    return;
                }
            };
        let base_plan = plan::parse_points(&expanded, &inst_id);
        if !base_plan.rejected.is_empty() {
            tracing::warn!(
                "[ethercatClient] inst {inst_id} 点表有 {} 个点被语法闸拒绝（首个：{}）",
                base_plan.rejected.len(),
                base_plan.rejected[0].1
            );
        }
        if base_plan.devices.is_empty() {
            tracing::error!("[ethercatClient] inst {inst_id} 无可用点位，实例不启动采集循环");
            return;
        }
        let write_index = WriteIndex::build(&base_plan, &acl);
        ctx.ctl_registry.declare_write_ack(inst_id.as_str());

        // --- 存储租约（整个实例一份）---
        let (mut lease, (ptx, prx, first_loop)) = match acquire_slot() {
            Ok(v) => v,
            Err(e) => {
                tracing::error!("[ethercatClient] inst {inst_id} {e}");
                return;
            }
        };

        // --- transport：整个实例生命周期独占 PduTx/PduRx ---
        //
        // 与 bus 的「代」分开是有意的：重连只重建 `MainDevice`/`PduLoop` 侧，传输侧句柄
        // 不能反复交还重取（`try_split` 一次性）。工装/网卡在 bus 重启窗口里断开，也不会
        // 让这个实例报废存储槽。
        let transport = spawn_transport(resolved, &cfg, &ctx, &inst_id, ptx, prx, &token);

        let mut tracker = StatTracker::new(inst_id.to_string(), ctx.lux.clone());
        tracker.flush().await;
        let mut flush_ticker = crate::plugin::stat_tracker::flush_ticker(inst_id.as_str());
        // 周期运行摘要（§4.8.1）：60s、首拍在 60s 后、按 inst_id 散相；跨总线重连存续。
        let mut status_log_ticker =
            crate::plugin::stat_tracker::status_log_ticker(inst_id.as_str());
        let counters = Arc::new(BusCounters::default());
        let mut exit_reason = String::new();
        let mut loop_guard = LoopGuard::new(first_loop);

        // --- 每「代」一次建组到停机；链路类故障重开一代 ---
        loop {
            if token.is_cancelled() {
                break;
            }
            let Some(pdu_loop) = loop_guard.take() else {
                tracing::error!(
                    "[ethercatClient] inst {inst_id} PduLoop 未归还（存储槽 {} 报废），实例停止",
                    lease.slot
                );
                exit_reason = "PduLoop 未归还".to_string();
                break;
            };
            let (req_tx, req_rx) = mpsc::channel::<BusReq>(64);
            let (loop_tx, loop_rx) = oneshot::channel::<PduLoop<'static>>();
            let bus = tokio::spawn(run_bus_attempt(
                ctx.clone(),
                inst_id.clone(),
                cfg.clone(),
                // 每代拿一份干净点表：上一代被拓扑闸拒掉的点，在这一代（对端可能已换模块
                // 或重烧 EEPROM）重新评估，不做跨代永久丢弃。
                base_plan.clone(),
                tx.clone(),
                pdu_loop,
                req_rx,
                loop_tx,
                Arc::clone(&counters),
                token.clone(),
            ));

            let outcome = control_plane(
                &ctx,
                &inst_id,
                &mut cmd_rx,
                &req_tx,
                &write_index,
                &token,
                bus,
                &mut tracker,
                &mut flush_ticker,
                &mut status_log_ticker,
                &counters,
            )
            .await;
            let link_err = match outcome {
                BusExit::Stopping => {
                    exit_reason.clear();
                    false
                }
                BusExit::Fatal(e) => {
                    tracing::error!("[ethercatClient] inst {inst_id} 配置/点表错误，实例停止: {e}");
                    exit_reason = e.to_string();
                    false
                }
                BusExit::Link(e) => {
                    tracing::warn!(
                        "[ethercatClient] inst {inst_id} 链路故障，{RECONNECT_BACKOFF:?} 后重连: {e}"
                    );
                    counters.reconnects.fetch_add(1, Ordering::Relaxed);
                    exit_reason = e.to_string();
                    true
                }
            };
            match tokio::time::timeout(SHUTDOWN_BUDGET, loop_rx).await {
                Ok(Ok(l)) => loop_guard.put(l),
                Ok(Err(_)) | Err(_) => {
                    tracing::error!(
                        "[ethercatClient] inst {inst_id} 未在 {SHUTDOWN_BUDGET:?} 内收回 PduLoop"
                    );
                }
            }
            if !link_err || token.is_cancelled() {
                break;
            }
            tokio::select! {
                () = tokio::time::sleep(RECONNECT_BACKOFF) => {}
                () = token.cancelled() => {}
            }
        }

        // --- 停机 ---
        token.cancel();
        // 停止窗口里残留的命令一律给否回执，否则 REST 侧要等到 HTTP 超时。
        drain_commands(&ctx, &inst_id, &mut cmd_rx, "实例已停止");
        match tokio::time::timeout(SHUTDOWN_BUDGET, transport).await {
            Ok(Ok(TransportEnd::Returned((t, r), stats))) => match loop_guard.take() {
                Some(pdu_loop) => {
                    return_handles(&mut lease, (t, r, pdu_loop));
                    tracing::debug!(
                        "[ethercatClient] inst {inst_id} transport 已退出：\
                             sent {} recv {} idle {}",
                        stats.frames_sent,
                        stats.frames_received,
                        stats.idle_ticks
                    );
                }
                None => tracing::error!(
                    "[ethercatClient] inst {inst_id} 归还时缺 PduLoop，存储槽 {} 报废",
                    lease.slot
                ),
            },
            Ok(Ok(TransportEnd::Lost(why))) => tracing::warn!(
                "[ethercatClient] inst {inst_id} 传输句柄不可回收（{why}），存储槽 {} 报废",
                lease.slot
            ),
            Ok(Err(e)) => {
                tracing::warn!("[ethercatClient] inst {inst_id} transport 线程 join 失败: {e}")
            }
            Err(_) => tracing::warn!(
                "[ethercatClient] inst {inst_id} transport 未在 {SHUTDOWN_BUDGET:?} 内退出，\
                 存储槽 {} 报废",
                lease.slot
            ),
        }
        tracker.set_status("stopped");
        push_counter_extras(&mut tracker, &counters);
        tracker.flush().await;
        if exit_reason.is_empty() {
            tracing::info!("[ethercatClient] inst {inst_id} exited");
        } else {
            tracing::info!("[ethercatClient] inst {inst_id} exited（末次故障：{exit_reason}）");
        }
        let _ = flush_ticker.tick().await;
    }
}

/// 控制面：把 `CtlMessage` 翻译成 `BusReq` 并等回执（写回执 F-2 + 停机中断 G6）。
///
/// `bus` 按值接管：`JoinHandle` 的 `Future` impl 只存在于owned 上（`&Handle` 不实现
/// `Future`），而 select 结束后我们要把它的 `BusExit` 结果带出去，所以在这里 move 进来。
#[expect(
    clippy::too_many_arguments,
    reason = "控制面需要同时持有命令/请求通道、写索引与观测句柄"
)]
async fn control_plane(
    ctx: &HostContext,
    inst_id: &str,
    cmd_rx: &mut mpsc::Receiver<CtlMessage>,
    req_tx: &mpsc::Sender<BusReq>,
    write_index: &WriteIndex,
    token: &CancellationToken,
    mut bus: tokio::task::JoinHandle<BusExit>,
    tracker: &mut StatTracker,
    flush_ticker: &mut tokio::time::Interval,
    status_log_ticker: &mut tokio::time::Interval,
    counters: &BusCounters,
) -> BusExit {
    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => {
                // 停机：让 bus 自己按 token 收摊；先拒掉通道里的命令，再等 join。
                drain_commands(ctx, inst_id, cmd_rx, "实例停止");
                return match tokio::time::timeout(SHUTDOWN_BUDGET, &mut bus).await {
                    Ok(Ok(exit)) => exit,
                    Ok(Err(e)) => {
                        tracing::error!("[ethercatClient] inst {inst_id} bus task 异常退出: {e}");
                        BusExit::Stopping
                    }
                    Err(_) => {
                        tracing::error!(
                            "[ethercatClient] inst {inst_id} bus task 未在 {SHUTDOWN_BUDGET:?} 内退出"
                        );
                        BusExit::Stopping
                    }
                };
            }
            r = &mut bus => {
                // bus 提前退出（含 panic）：立即结束本代，不让控制面在死总线上假活。
                return match r {
                    Ok(exit) => exit,
                    Err(e) => {
                        tracing::error!("[ethercatClient] inst {inst_id} bus task 异常退出: {e}");
                        BusExit::Link(EcatError::Link(format!("采集 task 异常退出: {e}")))
                    }
                };
            }
            m = cmd_rx.recv() => {
                let Some(m) = m else {
                    return BusExit::Stopping;
                };
                let result = if m.cmd == "write" {
                    forward_write(req_tx, &m, write_index, token).await
                } else {
                    Err(format!("实例不支持命令 '{}'（仅 write）", m.cmd))
                };
                if let Err(e) = &result {
                    tracing::warn!(
                        "[ethercatClient] inst {inst_id} cmd {} devid {} 失败: {e}",
                        m.cmd, m.devid
                    );
                }
                ctx.ctl_registry.finish_write(m.request_id.as_deref(), result);
            }
            _ = status_log_ticker.tick() => {
                // 摘要只在总线运行期间（本代未退出）被轮询，session 恒为 up。
                tracing::info!(
                    "[ethercatClient] inst {inst_id} 运行状态: session=up health={} cycles={} wkc_zero={} not_op={} bad={} stale={} dropped={} sdo_fail={} dc_miss={} reconnects={}",
                    tracker.status(),
                    counters.cycles.load(Ordering::Relaxed),
                    counters.wkc_zero.load(Ordering::Relaxed),
                    counters.not_op.load(Ordering::Relaxed),
                    counters.bad.load(Ordering::Relaxed),
                    counters.stale.load(Ordering::Relaxed),
                    counters.dropped.load(Ordering::Relaxed),
                    counters.sdo_fail.load(Ordering::Relaxed),
                    counters.dc_miss.load(Ordering::Relaxed),
                    counters.reconnects.load(Ordering::Relaxed),
                );
            }
            _ = flush_ticker.tick() => {
                // 稳态周期落 stat——`BusCounters` 文档约定的「run 侧 flush ticker 读取」。
                // 此前 flush_ticker 只在停机后 tick 一次，运行期 extra 计数从不落盘
                //（2026-12-27 审查补齐摘要时发现并一并修复）。
                push_counter_extras(tracker, counters);
                tracker.flush_if_due().await;
            }
        }
    }
}

/// 一条写命令的转发：解析双契约 → 投递 bus → 等回执（与停机竞速）。
async fn forward_write(
    req_tx: &mpsc::Sender<BusReq>,
    m: &CtlMessage,
    write_index: &WriteIndex,
    token: &CancellationToken,
) -> Result<(), String> {
    let req: Value =
        serde_json::from_str(&m.data).map_err(|e| format!("写命令 data 非 JSON: {e}"))?;
    let (target, value) = resolve_write(&req, &m.devid, write_index)?;
    let (ack_tx, ack_rx) = oneshot::channel();
    let bus_req = match target {
        WriteTarget::Pdo {
            slave,
            byte,
            bit,
            kind,
        } => BusReq::PdoWrite {
            slave,
            byte,
            bit,
            kind,
            value: value.clone(),
            ack: ack_tx,
        },
        WriteTarget::Sdo {
            slave,
            index,
            sub,
            kind,
            read_only,
        } => {
            if read_only {
                return Err(format!(
                    "EtherCAT 点位 {} 声明为 :ro（只读），拒绝写入",
                    m.devid
                ));
            }
            BusReq::SdoWrite {
                slave,
                index,
                sub,
                kind,
                value: value.clone(),
                ack: ack_tx,
            }
        }
    };
    req_tx
        .send(bus_req)
        .await
        .map_err(|_| "采集循环已退出，写命令未下发".to_string())?;
    tokio::select! {
        biased;
        () = token.cancelled() => Err("实例停止，写命令已中断（结果未知）".to_string()),
        r = ack_rx => r.map_err(|_| "采集循环已退出，写命令回执丢失".to_string())?,
    }
}

/// 把命令通道里剩余的写命令全部给否回执（指南 F-2：任何路径都不让调用方空等）。
fn drain_commands(
    ctx: &HostContext,
    inst_id: &str,
    cmd_rx: &mut mpsc::Receiver<CtlMessage>,
    reason: &str,
) {
    let mut n = 0usize;
    while let Ok(m) = cmd_rx.try_recv() {
        ctx.ctl_registry.finish_write(
            m.request_id.as_deref(),
            Err(format!("实例 {inst_id} {reason}，命令未执行")),
        );
        n += 1;
    }
    if n > 0 {
        tracing::debug!("[ethercatClient] inst {inst_id} {reason}，拒掉 {n} 条写命令");
    }
}

/// 把累计计数写进 stat 表（真相仍走 `/metrics`，这里做实例级可观测）。
fn push_counter_extras(tracker: &mut StatTracker, c: &BusCounters) {
    tracker.extra_insert(
        "ecat_cycles",
        serde_json::json!(c.cycles.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_wkc_zero",
        serde_json::json!(c.wkc_zero.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_not_op",
        serde_json::json!(c.not_op.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_bad_values",
        serde_json::json!(c.bad.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_stale_values",
        serde_json::json!(c.stale.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_dropped_samples",
        serde_json::json!(c.dropped.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_sdo_ok",
        serde_json::json!(c.sdo_ok.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_sdo_fail",
        serde_json::json!(c.sdo_fail.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_write_rejects",
        serde_json::json!(c.rejects.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_reconnects",
        serde_json::json!(c.reconnects.load(Ordering::Relaxed)),
    );
    tracker.extra_insert(
        "ecat_dc_miss",
        serde_json::json!(c.dc_miss.load(Ordering::Relaxed)),
    );
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "ethercatClient",
        create: || Box::new(EthercatClient),
        trace: crate::plugin::registry::TraceKind::Raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ChildSpec, DeviceSpec};
    use serde_json::json;

    fn seg(input_len: usize, output_len: usize) -> Segment {
        Segment {
            input_len,
            output_len,
        }
    }

    fn found(index: u16, vendor: u32, product: u32) -> FoundSlave {
        FoundSlave {
            index,
            vendor_id: vendor,
            product_code: product,
        }
    }

    fn expect_slave(index: u16, vendor: u32, product: u32) -> ExpectedSlave {
        ExpectedSlave {
            index,
            vendor_id: vendor,
            product_code: product,
        }
    }

    fn point(raw: &str, ty: &str) -> ChildSpec {
        ChildSpec {
            label: String::new(),
            value: raw.into(),
            r#type: ty.into(),
            props: None,
        }
    }

    fn dev(devid: &str, points: Vec<ChildSpec>) -> DeviceSpec {
        DeviceSpec {
            label: String::new(),
            value: devid.into(),
            children: points,
            slave_id: None,
        }
    }

    // ---------- 指纹校验（设计 §4.1 topology_expect）----------

    #[test]
    fn empty_fingerprint_skips_check() {
        // 不声明就不校验：现场大量设备没有稳定 revision，强制声明会让插件不可用。
        assert_eq!(check_fingerprint(&[], &[found(0, 1, 2)]), Ok(()));
        assert_eq!(check_fingerprint(&[], &[]), Ok(()));
    }

    #[test]
    fn fingerprint_count_mismatch_is_named() {
        let e = check_fingerprint(
            &[expect_slave(0, 1, 2), expect_slave(1, 3, 4)],
            &[found(0, 1, 2)],
        )
        .unwrap_err();
        assert!(e.contains("从站数不符"), "{e}");
        assert!(e.contains("声明 2") && e.contains("发现 1"), "{e}");
    }

    #[test]
    fn fingerprint_identity_mismatch_names_the_slave_and_both_ids() {
        let e = check_fingerprint(
            &[expect_slave(0, 0x0000_06A5, 0x00DE_FEDE)],
            &[found(0, 0x0CAFE, 0x5678)],
        )
        .unwrap_err();
        assert!(e.contains("从站 #0 身份不符"), "{e}");
        // 两侧 id 都要出现在文本里，否则现场只能靠猜是哪个环节不对。
        assert!(e.contains("0x000006a5") && e.contains("0x0000cafe"), "{e}");
    }

    #[test]
    fn fingerprint_matches_regardless_of_revision_or_serial() {
        // 只比 vendor+product：同型号不同批次是常态（函数文档已说明取舍）。
        let e = check_fingerprint(&[expect_slave(0, 7, 9)], &[found(0, 7, 9)]);
        assert_eq!(e, Ok(()));
    }

    #[test]
    fn fingerprint_missing_position_is_reported() {
        // 数量对得上但位置索引缺失（例如点表把第二台写成了 index 5）。
        let e = check_fingerprint(&[expect_slave(5, 1, 2)], &[found(0, 1, 2)]).unwrap_err();
        assert!(e.contains("缺少配置声明的从站 #5"), "{e}");
    }

    // ---------- 看门狗换算（缺口 G7）----------

    #[test]
    fn watchdog_zero_means_explicitly_disabled() {
        assert_eq!(watchdog_regs(0), Ok(None));
    }

    #[test]
    fn watchdog_regs_round_trip_the_requested_time() {
        // 核心判据：换算后的 (divider, ticks) 必须真的表达 watchdog_ms，
        // 而不是「写进去一个数就算配好了」。对端（KickCAT EmulatedESC）用的
        // 是同一公式 t=(divider+2)*40ns*ticks（EmulatedESC.cc:932-936），
        // 所以这里复算一遍就是与对端核对。
        for ms in [1u64, 5, 100, 375, 1000, 3000, 60_000] {
            let (div, ticks) = watchdog_regs(ms).unwrap().unwrap();
            let actual_ns = u64::from(div)
                .checked_add(2)
                .unwrap()
                .checked_mul(40)
                .unwrap()
                .checked_mul(u64::from(ticks))
                .unwrap();
            // 允许向下取整损失一个 tick（不向上取整：宁可早触发也不迟触发）。
            let wanted = ms * 1_000_000;
            assert!(
                actual_ns <= wanted,
                "{ms}ms 被配成 {}ns（超过请求值）",
                actual_ns
            );
            assert!(
                wanted - actual_ns <= u64::from(div) * 40 + 80,
                "{ms}ms 换算误差过大：{actual_ns}ns"
            );
        }
    }

    #[test]
    fn watchdog_rejects_unrepresentable_time_instead_of_saturating() {
        // 静默把 3000s 写成 65s 是典型的「配置说谎」，必须报错。
        let e = watchdog_regs(10_000_000_000).unwrap_err();
        assert!(e.contains("超出可表达范围"), "{e}");
        assert!(e.contains("填 0 表示显式关闭"), "{e}");
    }

    #[test]
    fn watchdog_prefers_the_smallest_divider() {
        // 100 ms 逐档复算：divider=0（step=80ns）需 1_250_000 ticks，divider=24
        // （step=1.04us）需 96_153 ticks——两档都 > u16::MAX=65_535 ⇒ 必须退到
        // divider=249（step=10.04us → 9_960 ticks）。选错档的表现是「看门狗时长静默
        // 翻倍/缩水」，所以这里断言具体档位与 ticks，而不是只断言成功。
        assert_eq!(watchdog_regs(100).unwrap().unwrap(), (249, 9_960));
        // 落在最细档量级内（<= 65_535*80ns ≈ 5.2ms）的必须停在 divider=0。
        assert_eq!(watchdog_regs(1).unwrap().unwrap(), (0, 12_500));
    }

    // ---------- 写目标解析（§4.2 双契约）----------

    fn idx_with(points: &[(&str, &str, &str)]) -> WriteIndex {
        let specs: Vec<DeviceSpec> = {
            let mut by_dev: BTreeMap<String, Vec<ChildSpec>> = BTreeMap::new();
            for (devid, raw, ty) in points {
                by_dev
                    .entry((*devid).to_string())
                    .or_default()
                    .push(point(raw, ty));
            }
            by_dev.into_iter().map(|(d, c)| dev(&d, c)).collect()
        };
        let plan = plan::parse_points(&specs, "t");
        WriteIndex::build(&plan, &crate::model::expand::WriteAcl::default())
    }

    #[test]
    fn write_address_form_carries_its_own_type() {
        let index = idx_with(&[]);
        let req = json!({"address": "ecat:1:o:0:f32", "value": 12.5});
        let (target, value) = resolve_write(&req, "dev1", &index).unwrap();
        assert_eq!(
            target,
            WriteTarget::Pdo {
                slave: 1,
                byte: 0,
                bit: None,
                kind: Kind::F32
            }
        );
        assert_eq!(value.as_f64(), Some(12.5));
    }

    /// 带 label 的点（HMI 的 `{tag,value}` 契约里 tag 就是 label）。
    fn tagged(label: &str, raw: &str, ty: &str) -> ChildSpec {
        ChildSpec {
            label: label.into(),
            value: raw.into(),
            r#type: ty.into(),
            props: None,
        }
    }

    /// 按 label 建写索引（tag 契约的正面路径）。
    fn idx_tagged(devs: &[(&str, Vec<ChildSpec>)]) -> WriteIndex {
        let specs: Vec<DeviceSpec> = devs.iter().map(|(d, c)| dev(d, c.clone())).collect();
        WriteIndex::build(
            &plan::parse_points(&specs, "t"),
            &crate::model::expand::WriteAcl::default(),
        )
    }

    #[test]
    fn write_tag_form_is_resolved_through_the_index() {
        let index = idx_tagged(&[("dev1", vec![tagged("设定", "ecat:2:o:4:u16", "u16")])]);
        let req = json!({"tag": "设定", "value": 7});
        let (target, value) = resolve_write(&req, "dev1", &index).unwrap();
        assert_eq!(
            target,
            WriteTarget::Pdo {
                slave: 2,
                byte: 4,
                bit: None,
                kind: Kind::U16
            }
        );
        assert_eq!(value.as_u64(), Some(7));
    }

    #[test]
    fn globally_unique_tag_falls_back_across_devices() {
        // 本仓既有约定（`melsecClient::resolve_tag`，测试更多的一侧）： devid 内查不到
        // 但**全表唯一**时允许跨设备命中——HMI 画面常只带 tag 不带准确 devid。
        // 这里把它写成用例而不是留给注释：这条回退是「放宽」，最容易被后人当 bug 删掉。
        let index = idx_tagged(&[
            ("dev1", vec![tagged("设定", "ecat:2:o:4:u16", "u16")]),
            ("dev2", vec![tagged("转速", "ecat:3:i:0:u16", "u16")]),
        ]);
        let req = json!({"tag": "设定", "value": 1});
        let (target, _) = resolve_write(&req, "dev2", &index).unwrap();
        assert_eq!(
            target,
            WriteTarget::Pdo {
                slave: 2,
                byte: 4,
                bit: None,
                kind: Kind::U16
            }
        );
    }

    #[test]
    fn ambiguous_tag_never_picks_one() {
        // 两台设备同名 ⇒ 必须报错点名 devid（§4.6「重名报错不猜」）。
        let index = idx_tagged(&[
            ("dev1", vec![tagged("设定", "ecat:2:o:0:u16", "u16")]),
            ("dev2", vec![tagged("设定", "ecat:3:o:0:u16", "u16")]),
        ]);
        let e = resolve_write(&json!({"tag": "设定", "value": 1}), "dev3", &index).unwrap_err();
        assert!(e.contains("无法确定目标"), "{e}");
    }

    #[test]
    fn write_tag_on_input_point_is_refused_after_resolution() {
        // tag 形态也要过「输入不可写」这条：反查拿到原文后必须重走同一判定。
        let index = idx_tagged(&[("dev1", vec![tagged("读回", "ecat:0:i:0:u16", "u16")])]);
        let e = resolve_write(&json!({"tag": "读回", "value": 1}), "dev1", &index).unwrap_err();
        assert!(e.contains("不可写"), "{e}");
    }

    #[test]
    fn write_to_input_point_is_refused() {
        let index = idx_with(&[]);
        let req = json!({"address": "ecat:0:i:0:u16", "value": 1});
        let e = resolve_write(&req, "dev1", &index).unwrap_err();
        assert!(e.contains("不可写"), "{e}");
        assert!(e.contains("方向为 i"), "{e}");
    }

    #[test]
    fn write_payload_without_value_or_target_has_deterministic_text() {
        let index = idx_with(&[]);
        assert!(
            resolve_write(&json!({"address": "ecat:0:o:0:u16"}), "d", &index)
                .unwrap_err()
                .contains("缺少 value")
        );
        assert!(resolve_write(&json!({"value": 1}), "d", &index)
            .unwrap_err()
            .contains("缺少 address 或 tag"));
        assert!(
            resolve_write(&json!({"address": 5, "value": 1}), "d", &index)
                .unwrap_err()
                .contains("address 段必须是字符串")
        );
    }

    #[test]
    fn sdo_target_keeps_read_only_flag() {
        let index = idx_with(&[]);
        let (target, _) = resolve_write(
            &json!({"address": "ecat:0:sdo:0x607A:0:i32:ro", "value": 1}),
            "d",
            &index,
        )
        .unwrap();
        assert_eq!(
            target,
            WriteTarget::Sdo {
                slave: 0,
                index: 0x607A,
                sub: 0,
                kind: Kind::I32,
                read_only: true
            }
        );
    }

    // ---------- 输出影子写入（§4.2「下拍生效」的实现面）----------

    fn cache_with(outputs: &[usize]) -> Arc<Mutex<PdiCache>> {
        Arc::new(Mutex::new(PdiCache::new(outputs)))
    }

    #[test]
    fn shadow_write_primes_all_zero_and_marks_dirty() {
        let cache = cache_with(&[4, 2]);
        {
            let c = cache.lock().unwrap();
            assert_eq!(c.slaves, 2);
            // 初值必须是 0（不是 0xFF）：全 1 会在第一拍把执行器点满。
            assert_eq!(c.outputs[0], vec![0u8; 4]);
            assert!(!c.outputs_dirty);
        }
        apply_shadow_write(&cache, 0, 0, None, Kind::U16, &json!(0x1234)).unwrap();
        let c = cache.lock().unwrap();
        assert_eq!(c.outputs[0], vec![0x34, 0x12, 0x00, 0x00]);
        assert!(
            c.outputs_dirty,
            "写影子必须置脏，否则节拍半边不会把它推上总线"
        );
    }

    #[test]
    fn shadow_write_keeps_neighbour_bits() {
        let cache = cache_with(&[1]);
        apply_shadow_write(&cache, 0, 0, Some(1), Kind::Bool, &json!(true)).unwrap();
        apply_shadow_write(&cache, 0, 0, Some(4), Kind::Bool, &json!(true)).unwrap();
        assert_eq!(cache.lock().unwrap().outputs[0][0], 0b0001_0010);
    }

    #[test]
    fn shadow_write_rejects_out_of_range_without_touching_shadow() {
        let cache = cache_with(&[2]);
        let before = cache.lock().unwrap().outputs.clone();
        // 越界（byte+width 超出该从站输出段）
        assert!(apply_shadow_write(&cache, 0, 1, None, Kind::U16, &json!(1)).is_err());
        // 从站号越界
        assert!(apply_shadow_write(&cache, 5, 0, None, Kind::U8, &json!(1)).is_err());
        // 值域（u16 塞 70000）
        assert!(apply_shadow_write(&cache, 0, 0, None, Kind::U16, &json!(70000)).is_err());
        let c = cache.lock().unwrap();
        assert_eq!(c.outputs, before, "任何失败都不得留下半截改动");
        assert!(!c.outputs_dirty, "失败写不得置脏（否则会把脏影子推上线）");
    }

    #[test]
    fn shadow_write_reports_missing_output_segment() {
        let cache = cache_with(&[0]);
        let e = apply_shadow_write(&cache, 0, 0, None, Kind::U8, &json!(1)).unwrap_err();
        assert!(e.contains("无输出段"), "{e}");
    }

    // ---------- 陈旧判定与投递（§4.4）----------

    #[test]
    fn cache_is_stale_until_the_first_good_beat() {
        // 刚建组时不能把空缓存当好值投出去。
        let c = PdiCache::new(&[4]);
        assert!(c.is_stale(Duration::from_millis(600)));
    }

    #[test]
    fn cache_freshness_expires_after_the_window() {
        let mut c = PdiCache::new(&[4]);
        c.last_good = Some(Instant::now());
        assert!(!c.is_stale(Duration::from_secs(5)));
        assert!(c.is_stale(Duration::ZERO));
    }

    #[test]
    fn stale_snapshot_yields_all_null() {
        let specs = vec![dev("d1", vec![point("ecat:0:i:0:f32", "f32")])];
        let p = plan::parse_points(&specs, "t");
        let inputs = vec![vec![0u8; 4]];
        let mut bad = 0;
        let mut stale = 0;
        let values = read_device(&p.devices[0], &inputs, true, &mut bad, &mut stale);
        assert_eq!(values.get("ecat:0:i:0:f32"), Some(&SampleValue::Null));
        assert_eq!(stale, 1, "陈旧点数必须计数（§4.4 抽稀丢弃必须可见）");
        assert_eq!(bad, 0);
    }

    #[test]
    fn out_of_range_input_segment_yields_null_and_counts_bad() {
        // 从站存在但缓存比点表短（拓扑中途变化）：读越界 ⇒ Null + bad 计数，不 panic。
        let specs = vec![dev("d1", vec![point("ecat:0:i:8:u16", "u16")])];
        let p = plan::parse_points(&specs, "t");
        let inputs = vec![vec![0u8; 4]];
        let mut bad = 0;
        let mut stale = 0;
        let values = read_device(&p.devices[0], &inputs, false, &mut bad, &mut stale);
        assert_eq!(values.get("ecat:0:i:8:u16"), Some(&SampleValue::Null));
        assert_eq!(bad, 1);
    }

    #[test]
    fn sdo_points_are_not_read_from_the_pdo_snapshot() {
        // SDO 属慢速通道，不参与每拍抽稀（否则一次邮箱往返就会拖死节拍）。
        let specs = vec![dev("d1", vec![point("ecat:0:sdo:0x607A:0:i32", "i32")])];
        let p = plan::parse_points(&specs, "t");
        let mut bad = 0;
        let mut stale = 0;
        let values = read_device(&p.devices[0], &[vec![0u8; 8]], false, &mut bad, &mut stale);
        assert!(values.is_empty(), "SDO 点不得进 PDO 快照：{values:?}");
    }

    #[test]
    fn empty_values_produce_no_sample() {
        // 指南 F-9：空 values 的 Sample 不投递。
        let hwid = crate::types::Hwid::new("edge-1");
        assert!(build_sample(&hwid, "d1", BTreeMap::new()).is_none());
        let mut m = BTreeMap::new();
        m.insert("t".to_string(), SampleValue::UInt(1));
        let s = build_sample(&hwid, "d1", m).unwrap();
        assert_eq!(s.devid, "d1");
        assert_eq!(s.values.len(), 1);
    }

    // ---------- 停机/关闭回执（G6 / F-2）----------

    #[tokio::test]
    async fn drain_and_abort_replies_every_queued_request() {
        let (tx, mut rx) = mpsc::channel::<BusReq>(8);
        let (a1, mut r1) = oneshot::channel();
        let (a2, mut r2) = oneshot::channel();
        tx.send(BusReq::PdoWrite {
            slave: 0,
            byte: 0,
            bit: None,
            kind: Kind::U8,
            value: json!(1),
            ack: a1,
        })
        .await
        .unwrap();
        tx.send(BusReq::SdoWrite {
            slave: 0,
            index: 0x2000,
            sub: 0,
            kind: Kind::U8,
            value: json!(1),
            ack: a2,
        })
        .await
        .unwrap();
        let first = rx.recv().await.unwrap();
        drain_and_abort(&mut rx, "实例停止");
        // 第一条已取出交给处理者的不算在内（由处理者自己回执），第二条必须被拒。
        first.abort("实例停止");
        assert!(r1.try_recv().unwrap().unwrap_err().contains("实例停止"));
        let e = r2.try_recv().unwrap().unwrap_err();
        assert!(e.contains("实例停止") && e.contains("0x2000"), "{e}");
    }

    #[test]
    fn lease_marks_slot_dead_when_handles_are_not_returned() {
        // 归还纪律的直接验证：没还句柄就 drop ⇒ 该槽必须报废（绝不静默复用半截状态）。
        let (lease, (tx, rx, pdu_loop)) = acquire_slot().expect("首槽可用");
        let slot = lease.slot;
        assert!(!SLOT_DEAD[slot].load(Ordering::Acquire));
        // 故意不 return_handles：句柄在这里随作用域结束被丢弃（它们不实现 Drop，
        // 丢弃只是释放对静态存储的借用）。
        let _ = (pdu_loop, tx, rx);
        drop(lease);
        assert!(
            SLOT_DEAD[slot].load(Ordering::Acquire),
            "未归还句柄的槽必须标死"
        );
    }

    #[test]
    fn returned_lease_keeps_slot_alive_and_reusable() {
        // 与上一条对照：正常归还后同一槽必须能再次借出（实例重启不报废槽位）。
        let (mut lease, handles) = acquire_slot().expect("acquire");
        let slot = lease.slot;
        return_handles(&mut lease, handles);
        assert!(lease.returned);
        drop(lease);
        assert!(!SLOT_DEAD[slot].load(Ordering::Acquire));
        let (lease2, _h2) = acquire_slot().expect("re-acquire");
        // 不保证拿回同一槽（可能有更低的空槽），但必须能拿到。
        assert!(lease2.slot < POOL_SLOTS);
        drop(lease2);
    }

    // ---------- BusReq::abort 的 SDO 文本要带对象号 ----------

    #[test]
    fn abort_text_names_the_object() {
        let (a, mut r) = oneshot::channel();
        BusReq::SdoWrite {
            slave: 3,
            index: 0x1C12,
            sub: 1,
            kind: Kind::U16,
            value: json!(1),
            ack: a,
        }
        .abort("实例停止");
        let e = r.try_recv().unwrap().unwrap_err();
        assert!(e.contains("0x1C12:1") && e.contains("未下发"), "{e}");
    }

    // ---------- 点表跨代重评（重连语义）----------

    #[test]
    fn plan_can_be_recloned_for_a_new_attempt() {
        // 每代拿一份干净点表：上一代的拓扑拒绝不能污染新一代。
        let specs = vec![dev("d1", vec![point("ecat:0:i:0:u16", "u16")])];
        let base = plan::parse_points(&specs, "t");
        let mut generation2 = base.clone();
        plan::check_topology(&mut generation2, &[seg(0, 0)]);
        assert!(!generation2.rejected.is_empty(), "0 字节分段必须拒掉该点");
        // 原表不受影响：下一代仍能在全新的拓扑下通过。
        let mut generation3 = base.clone();
        plan::check_topology(&mut generation3, &[seg(4, 4)]);
        assert!(generation3.rejected.is_empty());
        assert_eq!(generation3.devices.len(), 1);
    }
}
