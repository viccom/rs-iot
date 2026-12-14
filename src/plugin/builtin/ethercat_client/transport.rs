//! Lane B relay 传输：把 ethercrab 的 PDU 循环接到 UDS `SOCK_SEQPACKET` 对端。
//!
//! 设计依据：`docs/designs/2026-12-13-ethercat-integration-design.md` §6.1 Lane B、
//! 裁决 §12-1（relay 为默认 e2e 基座，T1 硬门禁）。
//!
//! 为什么需要它：ethercrab 自带的 `std::tx_rx_task` 走 `AF_PACKET` raw socket，需要
//! `CAP_NET_RAW`（本机无 passwordless sudo，设计 §2.1）。但它的帧收发口是公开的
//! （`PduTx::next_sendable_frame` / `SendableFrame::send_blocking` / `PduRx::receive_frame`），
//! 因此可以自己搬「整帧 Ethernet」而不碰任何 EtherCAT 语义——这正是 Lane B 的契约。
//!
//! 搬运规则（刻意保持零语义）：
//! - **一帧一消息**：`SOCK_SEQPACKET` 自动保边界，无长度前缀、无分片重组。这也是不能用
//!   `std::os::unix::net::UnixStream` 的原因——它是 `SOCK_STREAM`，多帧会粘连、
//!   且一次 `recv` 可能只给出半帧；
//! - 不携带 FCS（对端 KickCAT 的 `TapSocket::write` 同样 `//TODO: compute FCS!`）；
//! - 不改帧内容：从站侧源 MAC 的 U/L 位由对端工装翻转（见 `tools/ecat-sim/`）。
//!
//! ## 为什么是「专用线程 + eventfd」而不是 tokio 异步 IO
//!
//! 句柄其实**可以**交给 tokio：上游给 `PduStorageRef` 同时写了 `unsafe impl Send`
//! 与 `unsafe impl Sync`（`storage.rs:300-301`），`MainDevice` 亦然
//! （`maindevice.rs:49`）。这一事实由单测 `pdu_handles_are_send_and_sync` 锁住，
//! 免得日后把「取舍」讲成「编译器约束」。
//!
//! 仍选专用线程，理由是**调度隔离**：过程数据循环要亚毫秒抖动，而 tokio worker 会
//! 把任务在多线程间迁移、与其他插件/HTTP 处理争抢同一线程；独立线程只跑这一件事，
//! 取消与超时也更可控（停机 ≤2 s 是硬门禁）。
//!
//! 该线程不能靠轮询推进：T1 第一版用 1 ms `SO_RCVTIMEO` 轮询，实测把 `init_single_group`
//! 从亚秒拖到 20 s——每个 PDU 都要等下一次轮询才上线（10837 帧 × ~2 ms）。
//! 现在改为 [`PduTx::replace_waker`] + eventfd：主站产生 PDU 时写 eventfd，
//! 线程在 `poll(2)` 上被即时唤醒，套接字本身非阻塞、一次拍次排空所有已到达帧。
//! 取消检查仍由 `POLL_SLACK` 超时兜底，因此停机延迟有界（≤ 10 ms），不依赖信号。

use std::ffi::c_void;
use std::os::unix::io::RawFd;
use std::path::Path;
use std::sync::Arc;
use std::task::{Wake, Waker};
use std::time::Duration;

use ethercrab::error::Error as EtherCrabError;
use ethercrab::{PduRx, PduTx};
use tokio_util::sync::CancellationToken;

/// 单个 Ethernet 帧上限（14 B 头 + 1500 B MTU + 4 B FCS 位）——与 KickCAT
/// `ETH_MAX_SIZE`（`lib/include/kickcat/protocol.h`）一致，relay 缓冲按此设定。
pub const MAX_FRAME_LEN: usize = 1518;

/// `sockaddr_un::sun_path` 容量（Linux 固定 108 B，含结尾 NUL）⇒ 可用 107 B。
const SUN_PATH_MAX: usize = 107;

/// 阻塞等待「有帧 / 有唤醒 / 超时」的上界：只用于兜底检查取消，
/// 正常推进由 eventfd 即时唤醒，不靠它计时。
pub const POLL_SLACK: Duration = Duration::from_millis(10);

/// 连接到 relay 对端的默认总预算（工装进程启动有先后，需容忍短暂 `ECONNREFUSED`）。
pub const CONNECT_BUDGET: Duration = Duration::from_secs(10);

/// 传输层重连/重试点之间的退避。
pub const TRANSPORT_RETRY_BACKOFF: Duration = Duration::from_millis(200);

/// 连接重试间隔。
const CONNECT_RETRY: Duration = Duration::from_millis(20);

/// 重试睡眠的分片粒度：决定停机时最坏多等多久才退出连接循环。
const CANCEL_GRANULARITY: Duration = Duration::from_millis(5);

/// 本拍最多排空多少帧：防对端洪泛时本线程饿死主站的取消检查。
const MAX_RX_PER_STEP: usize = 64;

/// `eventfd(2)` 计数器，作为 ethercrab waker → 阻塞线程的跨边界唤醒通道。
#[derive(Debug)]
pub(crate) struct EventFd {
    fd: RawFd,
}

impl EventFd {
    fn new() -> Result<Self, RelayError> {
        // EFD_NONBLOCK：notify 不可阻塞唤醒方（它在 ethercrab 的 poll 路径上）。
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(last_error("eventfd"));
        }
        Ok(Self { fd })
    }

    /// 累加 1；计数器溢出（`EAGAIN`）说明已有待处理唤醒，无需再写。
    fn notify(&self) {
        let one: u64 = 1;
        let n = unsafe {
            libc::write(
                self.fd,
                std::ptr::from_ref(&one).cast::<c_void>(),
                std::mem::size_of::<u64>(),
            )
        };
        let _ = n; // 失败只能靠 POLL_SLACK 兜底，绝不 panic（waker 路径上）。
    }

    /// 读空计数。`EAGAIN` = 本来就没有待处理唤醒。
    fn drain(&self) {
        let mut buf = [0u8; 8];
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Drop for EventFd {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

/// 把「唤醒 ethercrab 的 Waker」落到 eventfd 上：`wake` 由主站线程调用，
/// 本线程在 `poll(2)` 上等这个 fd。
#[derive(Debug)]
struct WakerSignal {
    event: EventFd,
}

impl Wake for WakerSignal {
    fn wake(self: Arc<Self>) {
        self.event.notify();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.event.notify();
    }
}

/// `SOCK_SEQPACKET` Unix 数据报套接字（RAII：`Drop` 关 fd）。非阻塞。
#[derive(Debug)]
pub struct Seqpacket {
    fd: RawFd,
}

impl Seqpacket {
    /// 连到已 listen 的对端。不重试——重试由 [`connect_with_budget`] 负责。
    pub fn connect(endpoint: &Path) -> Result<Self, RelayError> {
        let (path, path_len) = to_sun_path(endpoint)?;
        // SAFETY: AF_UNIX + SOCK_SEQPACKET 是受支持的组合；fd 失败时不入结构体。
        let fd =
            unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0) };
        if fd < 0 {
            return Err(last_error("socket(AF_UNIX, SOCK_SEQPACKET)"));
        }

        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        addr.sun_path[..path_len].copy_from_slice(&path[..path_len]);
        // 地址长度必须只覆盖「family + 实际路径 + 结尾 NUL」。用整个 sun_path 数组长度
        // 会让内核认为请求越界，connect 直接 EINVAL（实测踩过）。
        let len = std::mem::size_of::<libc::sa_family_t>() + path_len + 1;

        // SAFETY: addr 是零初始化 sockaddr_un，len 覆盖 family + 非空路径 + NUL。
        let rc = unsafe {
            libc::connect(
                fd,
                std::ptr::from_ref(&addr).cast::<libc::sockaddr>(),
                len as libc::socklen_t,
            )
        };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            // SAFETY: fd 是本函数刚成功创建的描述符。
            unsafe { libc::close(fd) };
            return Err(RelayError::Io {
                op: "connect",
                err: e,
            });
        }

        let me = Self { fd };
        // 连上之后才转非阻塞：非阻塞的 AF_UNIX connect 在 backlog 满时会 EAGAIN，
        // 那是重试逻辑要处理的形态，不该混进数据面。
        me.set_nonblocking(true)?;
        Ok(me)
    }

    fn set_nonblocking(&self, on: bool) -> Result<(), RelayError> {
        // SAFETY: F_GETFL 无参；F_SETFL 传 int 值。
        let flags = unsafe { libc::fcntl(self.fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(last_error("fcntl(F_GETFL)"));
        }
        let want = if on {
            flags | libc::O_NONBLOCK
        } else {
            flags & !libc::O_NONBLOCK
        };
        if unsafe { libc::fcntl(self.fd, libc::F_SETFL, want) } < 0 {
            return Err(last_error("fcntl(F_SETFL)"));
        }
        Ok(())
    }

    /// 原始 fd，供 `poll(2)` 使用。
    #[must_use]
    pub fn fd(&self) -> RawFd {
        self.fd
    }

    /// 发送整帧。SEQPACKET 下要么整帧写入要么失败，不存在部分写。
    pub fn send(&self, data: &[u8]) -> Result<usize, RelayError> {
        // SAFETY: data 切片有效；MSG_NOSIGNAL 避免 SIGPIPE。
        let n = unsafe {
            libc::send(
                self.fd,
                data.as_ptr().cast::<c_void>(),
                data.len(),
                libc::MSG_NOSIGNAL,
            )
        };
        if n < 0 {
            return Err(last_error("send"));
        }
        Ok(n as usize)
    }

    /// 收一帧。`Ok(None)` = 当前无帧（非阻塞，不是错误）。
    ///
    /// `recv(2)` 返回 0 表示对端已关闭连接。SEQPACKET 下合法 Ethernet 帧恒 ≥ 14 B，
    /// 零长消息不可能是有效帧，因此在此直接判定为 [`RelayError::PeerClosed`]，
    /// 不留给调用方漏判——否则工装退出会被当成空拍，主站无限等待。
    pub fn recv(&self, buf: &mut [u8]) -> Result<Option<usize>, RelayError> {
        loop {
            // SAFETY: buf 是可写切片，长度已传入。
            let n = unsafe { libc::recv(self.fd, buf.as_mut_ptr().cast::<c_void>(), buf.len(), 0) };
            if n == 0 {
                return Err(RelayError::PeerClosed);
            }
            if n > 0 {
                return Ok(Some(n as usize));
            }
            let err = std::io::Error::last_os_error();
            // 非阻塞下无数据：本拍收完。WouldBlock 覆盖 EAGAIN/EWOULDBLOCK
            // （Linux 上两者同值，逐值列举会被判成 unreachable pattern）。
            if err.kind() == std::io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            match err.raw_os_error() {
                Some(libc::ETIMEDOUT) => return Ok(None),
                // 信号打断：重试（停机走 cancel，不依赖信号）。
                Some(libc::EINTR) => continue,
                _ => return Err(RelayError::Io { op: "recv", err }),
            }
        }
    }

    /// 等「socket 可读」或「eventfd 有唤醒」，最长 `timeout`。
    ///
    /// 返回 `true` = 至少一个 fd 就绪；`false` = 超时（调用方应检查取消令牌后重试）。
    pub(crate) fn wait_readable(
        &self,
        event: &EventFd,
        timeout: Duration,
    ) -> Result<bool, RelayError> {
        let mut fds = [
            libc::pollfd {
                fd: self.fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: event.fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: fds 是栈上数组，nfds 与长度一致。
            let rc = unsafe {
                libc::poll(
                    fds.as_mut_ptr(),
                    fds.len() as libc::nfds_t,
                    timeout.as_millis().max(1) as libc::c_int,
                )
            };
            if rc > 0 {
                return Ok(true);
            }
            if rc == 0 {
                return Ok(false);
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(RelayError::Io { op: "poll", err });
        }
    }
}

impl Drop for Seqpacket {
    fn drop(&mut self) {
        // SAFETY: fd 由本结构体独占，Drop 时不再有其他使用者。
        unsafe { libc::close(self.fd) };
    }
}

fn last_error(op: &'static str) -> RelayError {
    RelayError::Io {
        op,
        err: std::io::Error::last_os_error(),
    }
}

/// 带总预算与取消竞速的连接。
///
/// 对端（工装进程）可能比本进程晚 bind 完成，因此 `ECONNREFUSED`/`ENOENT` 一律重试，
/// 其余错误立即返回。**必须**在预算内完成，否则视为对端不可用（设计 §三：建连全程有界）。
pub fn connect_with_budget(
    endpoint: &Path,
    budget: Duration,
    cancel: &CancellationToken,
) -> Result<Seqpacket, RelayError> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        if cancel.is_cancelled() {
            return Err(RelayError::Cancelled);
        }
        match Seqpacket::connect(endpoint) {
            Ok(conn) => return Ok(conn),
            Err(RelayError::Io { err, .. }) if is_retryable(&err) => {
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(RelayError::ConnectTimeout {
                        endpoint: endpoint.display().to_string(),
                        budget,
                        last: err.to_string(),
                    });
                }
                // 睡眠按取消粒度分片：停机最坏多等一个 CANCEL_GRANULARITY，
                // 而不是整段重试间隔（设计 §三：建连与 token.cancelled() 竞速）。
                let nap = CONNECT_RETRY.min(deadline - now);
                let mut slept = Duration::ZERO;
                while slept < nap && !cancel.is_cancelled() {
                    let slice = CANCEL_GRANULARITY.min(nap - slept);
                    std::thread::sleep(slice);
                    slept += slice;
                }
                if cancel.is_cancelled() {
                    return Err(RelayError::Cancelled);
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// 对端尚未 listen 时的两种表现：路径不存在（`ENOENT`）与拒绝连接（`ECONNREFUSED`）。
fn is_retryable(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::ECONNREFUSED) | Some(libc::ENOENT)
    )
}

/// 校验并转换 `sun_path`，返回（定长缓冲, 实际字节数）——长度必须单独给出，
/// 定长数组本身的 `len()` 是容量而非内容长度。
fn to_sun_path(endpoint: &Path) -> Result<([libc::c_char; SUN_PATH_MAX + 1], usize), RelayError> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = endpoint.as_os_str().as_bytes();
    if bytes.is_empty() {
        return Err(RelayError::BadEndpoint("empty endpoint path".into()));
    }
    if bytes.len() > SUN_PATH_MAX || bytes.contains(&0) {
        return Err(RelayError::BadEndpoint(format!(
            "{}: unix socket path must be 1..={SUN_PATH_MAX} bytes without NUL",
            endpoint.display()
        )));
    }
    let mut path = [0 as libc::c_char; SUN_PATH_MAX + 1];
    for (dst, &src) in path.iter_mut().zip(bytes) {
        *dst = src as libc::c_char;
    }
    Ok((path, bytes.len()))
}

/// 一次 relay 推进的结果，供调用方与 e2e 断言观测。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StepOutcome {
    /// 本拍发往对端的帧数。
    pub sent: usize,
    /// 本拍收到并交给 `PduRx` 的帧数。
    pub received: usize,
    /// `true` = 主站已请求退出（`PduLoop::reset_all` 置位 `exit_flag`）。
    pub exit: bool,
}

impl StepOutcome {
    /// 本拍是否完全空转（用于统计与「该睡了」判定）。
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.sent == 0 && self.received == 0
    }
}

/// 帧长校验（纯函数）：超过缓冲必须显式失败，绝不截断发送。
///
/// 单独成函数是为了可测——真帧要等主站循环产出，而「截断 = 静默破坏协议」这条
/// 红线不能只靠注释。
pub fn check_frame_len(len: usize, cap: usize) -> Result<(), RelayError> {
    if len > cap {
        return Err(RelayError::OversizedFrame { len, cap });
    }
    Ok(())
}

/// 推进一次协议循环：清空待发帧 → 排空已到达帧并交给 `PduRx`。
///
/// 与 ethercrab 自带 `tx_rx_task` 的 poll 顺序一致（先 TX 后 RX），保证同一拍内新产生的
/// PDU 不会晚一拍上线。套接字非阻塞：无帧时立刻返回，不产生等待——等待由调用方的
/// [`Seqpacket::wait_readable`] 负责（事件驱动，见模块头「为什么是 eventfd」）。
///
/// 每拍最多收 `MAX_RX_PER_STEP` 帧：对端洪泛时也要留出检查取消的窗口。
pub fn relay_step(
    tx: &mut PduTx<'_>,
    rx: &mut PduRx<'_>,
    conn: &Seqpacket,
    buf: &mut [u8],
) -> Result<StepOutcome, RelayError> {
    relay_step_hooked(tx, rx, conn, buf, &mut |_, _| {})
}

/// 每帧原文的观察者（报文 trace 用）：`Dir::Tx` = 发往对端，`Dir::Rx` = 从对端收到。
type FrameHook<'a> = dyn FnMut(crate::io_trace::Dir, &[u8]) + 'a;

/// [`relay_step`] 的带 hook 实现。
///
/// 为什么不另写一份循环：TX/RX 的泵送顺序、`should_exit` 短路、每拍收帧上限都是
/// 协议正确性的一部分，两份实现迟早漂移（漂移的表现是「trace 开与不开行为不同」，
/// 那是最难查的一类 bug）。因此这里只把「每帧原文」作为回调暴露出去。
fn relay_step_hooked(
    tx: &mut PduTx<'_>,
    rx: &mut PduRx<'_>,
    conn: &Seqpacket,
    buf: &mut [u8],
    hook: &mut FrameHook<'_>,
) -> Result<StepOutcome, RelayError> {
    let mut out = StepOutcome::default();

    if tx.should_exit() {
        out.exit = true;
        return Ok(out);
    }

    // TX：逐帧发出。发送失败时 ethercrab 会自行 release_sending_claim，
    // 不会泄漏槽位（`SendableFrame::send_blocking` 的错误分支）。
    while let Some(frame) = tx.next_sendable_frame() {
        let len = frame.len();
        check_frame_len(len, buf.len())?;
        frame
            .send_blocking(|data| {
                hook(crate::io_trace::Dir::Tx, data);
                conn.send(data).map_err(|_| EtherCrabError::SendFrame)
            })
            .map_err(RelayError::Send)?;
        out.sent += 1;
    }

    // RX：排空已到达的帧。SEQPACKET 保证 buf[..n] 恰为对端 send 的那一整帧。
    for _ in 0..MAX_RX_PER_STEP {
        let Some(n) = conn.recv(buf)? else { break };
        hook(crate::io_trace::Dir::Rx, &buf[..n]);
        rx.receive_frame(&buf[..n]).map_err(RelayError::Receive)?;
        out.received += 1;
    }

    Ok(out)
}

/// 独占两端句柄跑完整 relay 循环，直到主站请求退出、取消令牌触发或链路故障。
///
/// 在 `spawn_blocking` 中调用。返回时 `tx`/`rx` 句柄被丢弃——其 `'sto` 生命周期由
/// 调用方持有的 `static PduStorage` 保证覆盖到本次运行结束（设计 §三：每实例一份）。
///
/// 唤醒机制：每拍先把 `conn` 侧的 Waker 交回 `PduTx`（与上游 `tx_rx_task` 同构），
/// 主站排入新 PDU 时经 [`WakerSignal`] 写 eventfd，本线程从 `poll(2)` 立即醒来。
/// `POLL_SLACK` 只是取消检查的兜底上界，不是节拍来源。
#[must_use]
pub fn run_relay_loop(
    tx: PduTx<'_>,
    rx: PduRx<'_>,
    conn: &Seqpacket,
    cancel: &CancellationToken,
) -> RelayStats {
    run_relay_loop_owned(tx, rx, conn, cancel, None).1
}

/// 报文 trace 句柄（指南 §4.12：裸报文协议插件的底层 IO 必须可 dump）。
///
/// 用 `Option<&FrameTrace>` 而不是直接传 `HostContext`：transport 是纯协议层，只想知道
/// 「往哪写」，不该认识宿主；未启用 trace 时传 `None`，热路径少一次注册表查询。
///
/// `TraceRegistry` 自身无 `Debug`（内含 `DashMap` + event bus），故本类型只派生
/// `Debug` 会失败——这里手写一个只打印实例 ID 的实现，避免为了 lint 给宿主类型加 Debug。
#[derive(Debug)]
pub struct FrameTrace {
    /// 注册表（per-instance 开关在里面）。
    pub registry: crate::io_trace::TraceRegistry,
    /// 实例 ID（dump 标识 + 开关 key）。
    pub inst_id: String,
}

/// 同 [`run_relay_loop`]，但把两端句柄交还调用方。
///
/// 插件侧的 `PduStorage` 是进程级静态池、`try_split()` 全进程只能成功一次，因此停机时
/// 句柄**必须**归还，否则该存储槽永久报废（实例重启几次就没槽可用了）。这是它与上游
/// `tx_rx_task`（future 完成时返回 `(PduTx, PduRx)`）对齐的形态。
#[must_use]
pub fn run_relay_loop_owned<'a>(
    mut tx: PduTx<'a>,
    mut rx: PduRx<'a>,
    conn: &Seqpacket,
    cancel: &CancellationToken,
    trace: Option<&FrameTrace>,
) -> ((PduTx<'a>, PduRx<'a>), RelayStats) {
    let mut stats = RelayStats::default();
    let mut buf = [0u8; MAX_FRAME_LEN];

    let signal = Arc::new(WakerSignal {
        event: match EventFd::new() {
            Ok(e) => e,
            Err(e) => {
                stats.error = Some(e.to_string());
                return ((tx.release(), rx.release()), stats);
            }
        },
    });
    let waker = Waker::from(Arc::clone(&signal));

    loop {
        if cancel.is_cancelled() {
            stats.cancelled = true;
            break;
        }

        // 注册 waker 必须在检查发送队列之前：否则这两行之间产生的 PDU 无人唤醒。
        tx.replace_waker(&waker);

        let step = match trace {
            None => relay_step(&mut tx, &mut rx, conn, &mut buf),
            Some(t) => relay_step_hooked(&mut tx, &mut rx, conn, &mut buf, &mut |dir, bytes| {
                crate::io_trace::dump(&t.registry, &t.inst_id, dir, bytes);
            }),
        };
        match step {
            Ok(step) => {
                stats.frames_sent += step.sent as u64;
                stats.frames_received += step.received as u64;
                if step.is_idle() {
                    stats.idle_ticks += 1;
                }
                if step.exit {
                    stats.exit_requested = true;
                    break;
                }
                let idle = step.is_idle();
                if idle {
                    match conn.wait_readable(&signal.event, POLL_SLACK) {
                        Ok(_) => signal.event.drain(),
                        Err(e) => {
                            stats.error = Some(e.to_string());
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                stats.error = Some(e.to_string());
                break;
            }
        }
    }
    ((tx.release(), rx.release()), stats)
}

/// relay 循环运行统计（停机时打一条 info，排障用）。
#[derive(Debug, Default, Clone)]
pub struct RelayStats {
    /// 累计发往对端的帧数。
    pub frames_sent: u64,
    /// 累计从对端收到并交给 `PduRx` 的帧数。
    pub frames_received: u64,
    /// 空拍数：本拍既没发出也没收到帧。用来区分「循环在空转」与「RTT 主导」。
    pub idle_ticks: u64,
    /// `true` = 主站通过 `exit_flag` 正常请求退出。
    pub exit_requested: bool,
    /// `true` = 取消令牌触发退出（停机路径）。
    pub cancelled: bool,
    /// 非 `None` = 因链路错误退出，内容是错误原文（进日志排障）。
    pub error: Option<String>,
}

/// relay 传输错误。上层只关心两件事：是否链路类（可重连）、以及原文（进日志/写回执）。
#[derive(Debug)]
pub enum RelayError {
    /// 底层 syscall 失败：`op` 是 syscall 名（否则 ENOTCONN 之类无法区分哪一步），
    /// `err` 保留原始 errno —— 重试判定依赖它，包装时不可丢弃。
    Io {
        /// 失败的 syscall 名（`socket`/`connect`/`send`/`recv`/`poll`/`fcntl`…）。
        op: &'static str,
        /// 原始 `errno` 包装——重试判定读它，不可在包装时丢失。
        err: std::io::Error,
    },
    /// ethercrab 侧发送失败（帧已被归还槽位）。
    Send(EtherCrabError),
    /// ethercrab 侧解帧失败。
    Receive(EtherCrabError),
    /// 帧超出缓冲上限（上游构造异常，不可重试）。
    OversizedFrame {
        /// 实际帧长。
        len: usize,
        /// 本端缓冲上限。
        cap: usize,
    },
    /// 对端关闭连接（工装退出）。
    PeerClosed,
    /// 连接在预算内未成功。
    ConnectTimeout {
        /// 目标套接字路径。
        endpoint: String,
        /// 给定的连接预算。
        budget: Duration,
        /// 最后一次失败的 errno 文本。
        last: String,
    },
    /// endpoint 路径非法（超长/含 NUL/为空）。
    BadEndpoint(String),
    /// 停机取消（不是故障）。
    Cancelled,
}

impl std::fmt::Display for RelayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { op, err } => write!(f, "relay {op}: {err}"),
            Self::Send(e) => write!(f, "relay send: {e:?}"),
            Self::Receive(e) => write!(f, "relay receive: {e:?}"),
            Self::OversizedFrame { len, cap } => {
                write!(f, "relay frame too large: {len} bytes > buffer {cap}")
            }
            Self::PeerClosed => write!(f, "relay peer closed connection"),
            Self::ConnectTimeout {
                endpoint,
                budget,
                last,
            } => write!(
                f,
                "relay connect {endpoint} timed out after {budget:?} (last error: {last})"
            ),
            Self::BadEndpoint(m) => write!(f, "relay endpoint invalid: {m}"),
            Self::Cancelled => write!(f, "relay cancelled"),
        }
    }
}

impl std::error::Error for RelayError {}

/// Lane B 传输的完整生命周期：连不上就重试，直到取消；退出时把句柄交还。
///
/// 为什么重试要在传输层内部而不是插件重连层：`PduTx`/`PduRx` 只能被 transport 这一侧
/// 持有（ethercrab 的硬约束），插件重连只重建 `MainDevice`/`PduLoop` 侧。如果连不上就
/// 把句柄丢掉，那一次工装晚启动就会永久报废整个存储槽。
///
/// 返回的句柄供调用方归还进程级 `PduStorage` 池（`run_relay_loop_owned` 已 `release()`）。
#[must_use]
pub fn run_relay_transport<'a>(
    mut tx: PduTx<'a>,
    mut rx: PduRx<'a>,
    endpoint: &Path,
    cancel: &CancellationToken,
    trace: Option<&FrameTrace>,
) -> ((PduTx<'a>, PduRx<'a>), RelayStats) {
    let mut total = RelayStats::default();
    loop {
        if cancel.is_cancelled() {
            total.cancelled = true;
            return ((tx.release(), rx.release()), total);
        }
        match connect_with_budget(endpoint, CONNECT_BUDGET, cancel) {
            Ok(conn) => {
                let ((nx, nr), stats) = run_relay_loop_owned(tx, rx, &conn, cancel, trace);
                tx = nx;
                rx = nr;
                total.frames_sent += stats.frames_sent;
                total.frames_received += stats.frames_received;
                total.idle_ticks += stats.idle_ticks;
                if stats.cancelled || stats.exit_requested {
                    total.cancelled = total.cancelled || stats.cancelled;
                    total.exit_requested = stats.exit_requested;
                    return ((tx.release(), rx.release()), total);
                }
                // 链路错误（对端重启 / EPIPE 等）：记一笔再重连，让主站侧的超时
                // 与 AL 检查去发现「数据没在动」。
                total.error = stats.error.clone();
                tracing::warn!(
                    "[ethercatClient] relay 链路中断（{}），{TRANSPORT_RETRY_BACKOFF:?} 后重连",
                    stats.error.unwrap_or_default()
                );
            }
            Err(e) => {
                if cancel.is_cancelled() {
                    total.cancelled = true;
                    return ((tx.release(), rx.release()), total);
                }
                total.error = Some(e.to_string());
                tracing::warn!(
                    "[ethercatClient] relay connect {} 失败: {e}，{:?} 后重试",
                    endpoint.display(),
                    TRANSPORT_RETRY_BACKOFF
                );
            }
        }
        // 退避按取消粒度分片，停机最坏多等一个粒度。
        let mut slept = Duration::ZERO;
        while slept < TRANSPORT_RETRY_BACKOFF && !cancel.is_cancelled() {
            let slice = CANCEL_GRANULARITY.min(TRANSPORT_RETRY_BACKOFF - slept);
            std::thread::sleep(slice);
            slept += slice;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用对端：SEQPACKET 监听 + accept 出的连接，Drop 时关 fd 并删套接字文件。
    ///
    /// **顺序很重要**：必须先 `connect` 再 `accept`。若在 connect 之前同步 accept，
    /// 同一线程的两个调用互相等待，测试直接挂死（第一版就栽在这里）。
    struct TestPeer {
        accepted: RawFd,
        listener: RawFd,
        endpoint: std::path::PathBuf,
    }

    impl TestPeer {
        fn new(name: &str) -> (Self, Seqpacket) {
            let endpoint = std::env::temp_dir()
                .join(format!("rsiot-ecat-tr-{}-{name}.sock", std::process::id()));
            let _ = std::fs::remove_file(&endpoint);

            let lfd = unsafe {
                libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0)
            };
            assert!(lfd >= 0, "socket: {}", std::io::Error::last_os_error());

            let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
            addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
            let bytes = std::os::unix::ffi::OsStrExt::as_bytes(endpoint.as_os_str());
            assert!(
                bytes.len() <= SUN_PATH_MAX,
                "测试路径过长: {}",
                endpoint.display()
            );
            for (dst, &src) in addr.sun_path.iter_mut().zip(bytes) {
                *dst = src as libc::c_char;
            }
            let len = std::mem::size_of::<libc::sa_family_t>() + bytes.len() + 1;
            let rc = unsafe {
                libc::bind(
                    lfd,
                    std::ptr::from_ref(&addr).cast::<libc::sockaddr>(),
                    len as libc::socklen_t,
                )
            };
            assert!(rc == 0, "bind: {}", std::io::Error::last_os_error());
            assert!(
                unsafe { libc::listen(lfd, 1) } == 0,
                "listen: {}",
                std::io::Error::last_os_error()
            );

            let conn = Seqpacket::connect(&endpoint).expect("connect 到测试对端");

            // 连接已在 backlog 里，accept 不会长阻塞；仍加 2s 兜底以免回归成挂死。
            Self::set_timeout(lfd, Duration::from_secs(2));
            let accepted = unsafe { libc::accept(lfd, std::ptr::null_mut(), std::ptr::null_mut()) };
            assert!(accepted >= 0, "accept: {}", std::io::Error::last_os_error());

            (
                Self {
                    accepted,
                    listener: lfd,
                    endpoint,
                },
                conn,
            )
        }

        /// 给 accept 前的监听 fd 设读超时（测试专用，避免回归成挂死）。
        fn set_timeout(fd: RawFd, timeout: Duration) {
            let tv = libc::timeval {
                tv_sec: timeout.as_secs() as libc::time_t,
                tv_usec: timeout.subsec_micros() as libc::suseconds_t,
            };
            unsafe {
                libc::setsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_RCVTIMEO,
                    std::ptr::from_ref(&tv).cast::<c_void>(),
                    std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                )
            };
        }

        /// 对端收到的字节数（超时返回 None）。
        fn recv(&self, buf: &mut [u8]) -> Option<usize> {
            let n = unsafe {
                libc::recv(
                    self.accepted,
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len(),
                    0,
                )
            };
            (n >= 0).then_some(n as usize)
        }

        fn send(&self, data: &[u8]) -> usize {
            let n =
                unsafe { libc::send(self.accepted, data.as_ptr().cast::<c_void>(), data.len(), 0) };
            assert!(n >= 0, "对端 send: {}", std::io::Error::last_os_error());
            n as usize
        }

        /// 丢弃已 accept 的连接，只留监听 fd —— 用于「对端关闭」用例。
        fn drop_connection(&mut self) {
            if self.accepted >= 0 {
                unsafe { libc::close(self.accepted) };
                self.accepted = -1;
            }
        }
    }

    impl Drop for TestPeer {
        fn drop(&mut self) {
            self.drop_connection();
            unsafe { libc::close(self.listener) };
            let _ = std::fs::remove_file(&self.endpoint);
        }
    }

    #[test]
    fn oversized_frame_is_rejected_not_truncated() {
        // 红线：帧超过缓冲必须报错。截断发送 = 静默破坏协议，比失败更糟。
        assert!(check_frame_len(MAX_FRAME_LEN, MAX_FRAME_LEN).is_ok());
        assert!(matches!(
            check_frame_len(MAX_FRAME_LEN + 1, MAX_FRAME_LEN),
            Err(RelayError::OversizedFrame {
                len: 1519,
                cap: 1518
            })
        ));
    }

    #[test]
    fn endpoint_path_bounds() {
        let too_long = Path::new("/tmp/").join("a".repeat(200));
        assert!(matches!(
            to_sun_path(&too_long),
            Err(RelayError::BadEndpoint(_))
        ));
        assert!(matches!(
            to_sun_path(Path::new("")),
            Err(RelayError::BadEndpoint(_))
        ));
        // sun_path 容量 108 B 含结尾 NUL ⇒ 可用 107 B。
        // 用 format! 而非 `a.to_string() + &b`：后者依赖 String 的 Add<&String>，
        // 而 rhai 带入的 smartstring 给 String 另实现 Add<SmartString> 后，
        // &String 的隐式解引用 coercion 不再命中 ⇒ `transform` 开启时编译失败。
        let exact = std::path::PathBuf::from(format!("/tmp/{}", "b".repeat(SUN_PATH_MAX - 5)));
        assert_eq!(
            std::os::unix::ffi::OsStrExt::as_bytes(exact.as_os_str()).len(),
            SUN_PATH_MAX
        );
        let (_buf, len) = to_sun_path(&exact).expect("恰好 107 字节应可用");
        assert_eq!(len, SUN_PATH_MAX, "返回长度必须是实际路径长度，不是容量");
    }

    #[test]
    fn seqpacket_preserves_frame_boundaries() {
        // Lane B 契约的核心：一帧一消息。若哪天退化成 SOCK_STREAM，这条会红。
        let (peer, conn) = TestPeer::new("boundary");

        assert_eq!(conn.send(&[0xAAu8; 60]).unwrap(), 60);
        assert_eq!(conn.send(&[0xBBu8; 120]).unwrap(), 120);

        let mut buf = [0u8; MAX_FRAME_LEN];
        assert_eq!(peer.recv(&mut buf), Some(60), "第一帧必须独立成消息");
        assert!(buf[..60].iter().all(|&b| b == 0xAA));
        assert_eq!(peer.recv(&mut buf), Some(120), "第二帧不得与第一帧粘连");
        assert!(buf[..120].iter().all(|&b| b == 0xBB));

        // 反向：对端写一帧，本端一次 recv 恰好得到完整一帧。
        assert_eq!(peer.send(&[0xCCu8; 42]), 42);
        assert_eq!(conn.recv(&mut buf).unwrap(), Some(42));
        assert!(buf[..42].iter().all(|&b| b == 0xCC));
    }

    #[test]
    fn recv_is_nonblocking_and_reports_no_frame() {
        // 数据面必须是非阻塞的：等待交给 wait_readable，recv 只负责「有没有」。
        let (_peer, conn) = TestPeer::new("nonblock");
        let t0 = std::time::Instant::now();
        let mut buf = [0u8; MAX_FRAME_LEN];
        assert_eq!(conn.recv(&mut buf).unwrap(), None);
        assert!(
            t0.elapsed() < Duration::from_millis(50),
            "无帧时不应阻塞: {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn wait_readable_wakes_on_incoming_frame() {
        // 事件驱动的核心断言：帧到达 ⇒ 立即醒来，不靠轮询超时。
        let (peer, conn) = TestPeer::new("wake");
        let event = EventFd::new().unwrap();
        peer.send(&[0x99u8; 64]);

        let t0 = std::time::Instant::now();
        assert!(conn.wait_readable(&event, Duration::from_secs(2)).unwrap());
        assert!(
            t0.elapsed() < Duration::from_millis(50),
            "有帧时必须即时返回: {:?}",
            t0.elapsed()
        );
        let mut buf = [0u8; MAX_FRAME_LEN];
        assert_eq!(conn.recv(&mut buf).unwrap(), Some(64));
    }

    #[test]
    fn wait_readable_wakes_on_eventfd() {
        // 主站排入新 PDU 时只写 eventfd（socket 上没有任何东西可读）；
        // 若这条失效，循环会退化成 POLL_SLACK 轮询节拍。
        let (_peer, conn) = TestPeer::new("evt");
        // conn/EventFd 都是 fd 的独占句柄，跨线程用 Arc 带过去；外层句柄保留用于 notify。
        let event = std::sync::Arc::new(EventFd::new().unwrap());
        let wait_event = std::sync::Arc::clone(&event);
        let waiter = std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let ready = conn
                .wait_readable(&wait_event, Duration::from_secs(2))
                .unwrap();
            (ready, t0.elapsed())
        });
        std::thread::sleep(Duration::from_millis(20));
        event.notify();
        let (ready, elapsed) = waiter.join().unwrap();
        assert!(ready, "eventfd 写入必须唤醒 poll");
        assert!(
            elapsed < Duration::from_millis(500),
            "唤醒不应等满 slack: {elapsed:?}"
        );
    }

    #[test]
    fn wait_readable_times_out_without_activity() {
        // 兜底路径：无事可做时必须按 POLL_SLACK 返回，让循环能检查取消。
        let (_peer, conn) = TestPeer::new("slack");
        let event = EventFd::new().unwrap();
        let t0 = std::time::Instant::now();
        assert!(!conn
            .wait_readable(&event, Duration::from_millis(30))
            .unwrap());
        assert!(
            t0.elapsed() >= Duration::from_millis(20),
            "应真实等待: {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn peer_close_is_reported() {
        let (mut peer, conn) = TestPeer::new("close");
        peer.drop_connection();

        let mut buf = [0u8; MAX_FRAME_LEN];
        let got = conn.recv(&mut buf);
        assert!(matches!(got, Err(RelayError::PeerClosed)), "实际: {got:?}");
    }

    #[test]
    fn connect_before_peer_listens_times_out_with_readable_error() {
        let endpoint =
            std::env::temp_dir().join(format!("rsiot-ecat-tr-{}-absent.sock", std::process::id()));
        let _ = std::fs::remove_file(&endpoint);
        let cancel = CancellationToken::new();
        let err = connect_with_budget(&endpoint, Duration::from_millis(150), &cancel)
            .expect_err("对端不存在时必须失败");
        assert!(
            matches!(err, RelayError::ConnectTimeout { .. }),
            "应为预算超时错误，实际: {err:?}"
        );
        assert!(
            err.to_string().contains("timed out"),
            "错误文本要可诊断: {err}"
        );
    }

    #[test]
    fn connect_respects_cancellation() {
        let endpoint =
            std::env::temp_dir().join(format!("rsiot-ecat-tr-{}-cancel.sock", std::process::id()));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = connect_with_budget(&endpoint, Duration::from_secs(5), &cancel)
            .expect_err("已取消必须立即失败");
        assert!(matches!(err, RelayError::Cancelled), "实际: {err:?}");
    }

    /// `try_split` 只能成功一次——多实例拒绝闸（校验闸 6）建立在它之上。
    static ONCE_STORAGE: ethercrab::PduStorage<2, 128> = ethercrab::PduStorage::new();

    #[test]
    fn pdu_storage_can_be_split_only_once() {
        assert!(ONCE_STORAGE.try_split().is_ok(), "首次 split 必须成功");
        assert!(
            ONCE_STORAGE.try_split().is_err(),
            "同一 storage 重复 split 必须失败（每实例一份）"
        );
    }

    /// 编译期事实核查：句柄的 Send/Sync 形态决定架构选择的**理由**。
    ///
    /// `PduStorageRef` 上游同时给了 `unsafe impl Send` 与 `unsafe impl Sync`
    /// （`src/pdu_loop/storage.rs:300-301`），`MainDevice` 也是 `unsafe impl Sync`
    /// （`src/maindevice.rs:49`）。因此「不能交给 tokio」并不成立——用专用线程是
    /// 为了循环抖动隔离与取消可控，是**取舍**而不是编译器强制。写死在这里防止
    /// 注释/文档日后把取舍说成约束。
    #[test]
    fn pdu_handles_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ethercrab::PduTx<'static>>();
        assert_send_sync::<ethercrab::PduRx<'static>>();
        assert_send_sync::<ethercrab::PduLoop<'static>>();
    }
}
