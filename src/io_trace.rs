//! 报文 trace:per-instance 运行时开关 + 字节 dump(裸报文调试)。
//!
//! spec: `docs/designs/2026-08-10-packet-trace-design.md`；覆盖/豁免清单与接入
//! 规范见 `docs/guides/plugin-development-guide.md` §4.12。
//!
//! 分层:dump 层统一(所有插件一个 `dump` 函数);拦截层按协议形态三选一——
//! - `TraceIo<T>` 包装底层异步 IO:modbus 4 传输 / pmu / dlt645 / s7ppi /
//!   iec101 / fins(TCP) / dlms；
//! - 协议层直接调 `dump`（帧已在手或非 AsyncRead/Write 语义）:lua io_engine、
//!   ethercat FrameTrace hook、fins UDP 收发点；
//! - 语义日志（[`Semantic`]，target `proto_trace`）:库自管 socket、拿不到裸字节但
//!   协议语义可读的插件——iec104 / melsec，以人读的收发语义行替代 hex dump；
//! - 无报文诊断面（§4.12 豁免清单）:opcua / s7 / eip / sidecar。
//!
//! trace 关闭时 `dump` 快速路径仅一次 DashMap get + AtomicBool load。

use dashmap::DashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// 字节流方向。
#[derive(Copy, Clone, Debug)]
pub enum Dir {
    /// 发送(TX)。
    Tx,
    /// 接收(RX)。
    Rx,
}

impl Dir {
    /// 方向字符串(SSE `Packet.dir`:"tx"/"rx")。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Tx => "tx",
            Self::Rx => "rx",
        }
    }
}

/// 单实例 trace 状态(并发访问)。
#[derive(Debug)]
pub struct TraceState {
    /// 是否激活(快速路径开关)。
    active: AtomicBool,
    /// 截止时刻(unix 毫秒,墙钟;惰性超时检查)。
    deadline_ms: AtomicI64,
}

impl TraceState {
    /// 构造(激活,deadline = now + duration)。
    fn new(deadline_ms: i64) -> Self {
        Self {
            active: AtomicBool::new(true),
            deadline_ms: AtomicI64::new(deadline_ms),
        }
    }

    /// 是否激活且未超时;超时则惰性置 active=false 并返回 false。
    pub fn check_alive(&self) -> bool {
        if !self.active.load(Ordering::Relaxed) {
            return false;
        }
        if now_unix_ms() > self.deadline_ms.load(Ordering::Relaxed) {
            self.active.store(false, Ordering::Relaxed);
            return false;
        }
        true
    }
}

/// per-instance trace 开关注册表。挂 `HostContext` + `AppState`(共享同一实例,Arc 内部)。
#[derive(Clone, Debug)]
pub struct TraceRegistry {
    map: Arc<DashMap<String, Arc<TraceState>>>,
    /// SSE 事件总线(阶段一):dump 激活时扇出 Packet。
    /// `new()` 自建 dummy(测试用,publish 静默),`with_sender()` 注入真 bus(生产用,
    /// 与 SSE endpoint / 其他生产者共享同一 bus)。dump 经此字段发布,5 个调用点零改。
    event_tx: crate::event_bus::EventBus,
}

impl Default for TraceRegistry {
    /// 默认 = 空 map + 孤立 event sender（与 `new()` 一致，测试用）。
    fn default() -> Self {
        Self::new()
    }
}

impl TraceRegistry {
    /// 构造空注册表 + 孤立 event sender(测试用,publish 静默)。
    pub fn new() -> Self {
        Self {
            map: Arc::new(DashMap::new()),
            event_tx: crate::event_bus::EventBus::dummy(),
        }
    }

    /// 构造并注入事件总线(生产:`run_app_with_shutdown` 建真 channel 后注入,
    /// 与 SSE endpoint / 其他生产者共享同一 bus)。
    pub fn with_sender(event_tx: crate::event_bus::EventBus) -> Self {
        Self {
            map: Arc::new(DashMap::new()),
            event_tx,
        }
    }

    /// 激活实例 trace(deadline_ms = now + duration)。覆盖旧状态。
    pub fn activate(&self, inst_id: &str, deadline_ms: i64) {
        self.map
            .insert(inst_id.to_string(), Arc::new(TraceState::new(deadline_ms)));
    }

    /// 手动关闭。
    pub fn deactivate(&self, inst_id: &str) {
        self.map.remove(inst_id);
    }

    /// 取实例状态(None = 未激活)。
    pub fn get(&self, inst_id: &str) -> Option<Arc<TraceState>> {
        self.map.get(inst_id).map(|r| Arc::clone(r.value()))
    }

    /// 当前激活且未超时的实例(遍历时 check_alive 过滤超时项)。
    pub fn active_ids(&self) -> Vec<String> {
        self.map
            .iter()
            .filter(|r| r.value().check_alive())
            .map(|r| r.key().clone())
            .collect()
    }
}

/// 单条报文 dump 的字节上限。超出部分只 dump 前 `MAX_DUMP_BYTES` 字节。
///
/// 动机：大点表批量读、大帧等场景一条报文可达数 KB～MB 级，全量 hex 会把
/// ring buffer / SSE / 前端报文流一次灌爆。规范见
/// `docs/guides/plugin-development-guide.md` §4.12。
///
/// 截断**不改写 `hex` 字段语义**：`hex` 始终是纯字节对（空格分隔），原始帧总长
/// 走独立的 `total_len` 字段（`EventPayload::Packet.total_len` / tracing 事件
/// 字段 `total_len`）——前端按空白切分 hex 即得字节数组（2026-12-27 审查：
/// 曾把 `…(+N bytes)` 文本拼进 hex，被前端 `packetRow` 当成字节计数）。
pub const MAX_DUMP_BYTES: usize = 4096;

/// dump 一段字节(查 registry → 未激活/超时则跳过;激活则 tracing 输出)。
///
/// 快速路径(未激活):一次 `DashMap::get` + `AtomicBool::load`,不格式化、不输出。
/// 超过 [`MAX_DUMP_BYTES`] 的帧只输出前 `MAX_DUMP_BYTES` 字节，完整字节数见
/// `total_len` 字段。
pub fn dump(registry: &TraceRegistry, inst_id: &str, dir: Dir, bytes: &[u8]) {
    let Some(state) = registry.get(inst_id) else {
        return;
    };
    if !state.check_alive() {
        return;
    }
    let total = bytes.len();
    let shown = &bytes[..total.min(MAX_DUMP_BYTES)];
    let hex_str = hex(shown);
    tracing::trace!(
        target: "io_trace",
        inst_id,
        dir = ?dir,
        hex = %hex_str,
        total_len = total,
    );
    // 扇出到 SSE 事件总线(阶段一):前端报文流实时滚动。复用 hex_str 避免重复格式化。
    registry
        .event_tx
        .publish(crate::event_bus::EventPayload::Packet {
            inst_id: inst_id.to_string(),
            dir: dir.as_str(),
            hex: hex_str,
            total_len: total,
            ts: crate::event_bus::now_iso8601(),
        });
}

/// hex 工具:空格分隔大写字节序列(如 `"01 03 0A FF"`)。
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        let _ = write!(s, "{b:02X}");
    }
    s
}

/// 当前 unix 毫秒(墙钟;SystemTime 失败兜底 0)。
fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// transport 拦截层:包装底层 IO,在 `poll_read`/`poll_write` 拦截字节调 `dump`。
///
/// 仅服务 modbus(字节被 tokio-modbus 吞)。trace 关闭时 `dump` 快速路径跳过。
/// `derive(Debug)`:tcp 路径 `tcp::attach_slave` 要求 `T: Debug`(`TcpStream: Debug`);
/// RTU 路径 `rtu::attach_slave` 不要求(故 `TraceIo<UdpIo>` 不实现 Debug 也可走 rtu)。
#[derive(Debug)]
pub struct TraceIo<T> {
    /// 被包装的底层 transport(TcpStream / UdpIo / SerialStream)。
    inner: T,
    /// 实例 ID(dump 标识)。
    inst_id: String,
    /// 开关注册表。
    registry: TraceRegistry,
}

impl<T> TraceIo<T> {
    /// 构造:包一层 transport,绑定实例 ID + 开关注册表。
    pub fn new(inner: T, inst_id: String, registry: TraceRegistry) -> Self {
        Self {
            inner,
            inst_id,
            registry,
        }
    }
}

/// 只透传写、不自动 dump 的借用视图（`TraceIo::write_all_redacted` 用）。
struct Untraced<'a, T>(&'a mut T);

impl<T: AsyncWrite + Unpin> AsyncWrite for Untraced<'_, T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        Pin::new(&mut *this.0).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut *this.0).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut *this.0).poll_shutdown(cx)
    }
}

impl<T: AsyncWrite + Unpin> TraceIo<T> {
    /// 写出 `buf` 的全部字节，但 TX dump 改用调用方给的**脱敏副本** `redacted`。
    ///
    /// 用于线缆上带凭据的帧（DL/T 645 写帧的密码/操作者码域、DLMS 关联请求的口令）：
    /// 真实字节原样发出；进 ring buffer / SSE 的只有脱敏副本。透传/部分写/错误语义与
    /// 普通 `write_all` 一致，差别只在 dump 内容（副本由调用方构造，帧长不变）。
    pub async fn write_all_redacted(&mut self, buf: &[u8], redacted: &[u8]) -> std::io::Result<()> {
        use tokio::io::AsyncWriteExt;
        {
            let mut untraced = Untraced(&mut self.inner);
            untraced.write_all(buf).await?;
        }
        dump(&self.registry, &self.inst_id, Dir::Tx, redacted);
        Ok(())
    }
}

/// 语义 trace 的 tracing target：库自管 socket、拿不到裸字节的插件的「详细报文」面（§4.12）。
///
/// 行以 `debug` 级写入——ring buffer 的独立 filter（[`crate::RING_BUFFER_FILTER`]）专门
/// 放行它，所以能进 `GET /logs/recent?target=proto_trace` 与 SSE `log` 帧（前端实例
/// 详情可见）；全局 filter（默认 info）不放行，故不进 stdout / daily 文件——与裸报文
/// trace 同样「按需激活、只进内存、不落盘」。
pub const SEMANTIC_TARGET: &str = "proto_trace";

/// 该实例的 trace 是否处于激活态（裸报文 dump 与语义日志共用同一个按实例开关）。
pub fn active(registry: &TraceRegistry, inst_id: &str) -> bool {
    registry
        .get(inst_id)
        .is_some_and(|state| state.check_alive())
}

/// 语义 trace 句柄：绑定实例，供 `TraceKind::Semantic` 插件在协议收发点打一行人读的
/// 协议语义（请求 / 响应 / 链路事件），替代拿不到的裸字节 hex dump。
///
/// 未激活时三个方法都不调用闭包（零格式化开销）。行字段：`inst_id`、`dir`
///（`tx` / `rx` / `evt`）、`message`。
#[derive(Debug, Clone, Copy)]
pub struct Semantic<'a> {
    registry: &'a TraceRegistry,
    inst_id: &'a str,
}

impl<'a> Semantic<'a> {
    /// 绑定实例与其 trace 开关注册表。
    pub fn new(registry: &'a TraceRegistry, inst_id: &'a str) -> Self {
        Self { registry, inst_id }
    }

    /// 发送方向：请求 / 命令下发。
    pub fn tx(&self, line: impl FnOnce() -> String) {
        self.emit("tx", line);
    }

    /// 接收方向：响应 / 确认 / 自发上送。
    pub fn rx(&self, line: impl FnOnce() -> String) {
        self.emit("rx", line);
    }

    /// 链路事件：建连 / 断开 / 重连、库错误。
    pub fn evt(&self, line: impl FnOnce() -> String) {
        self.emit("evt", line);
    }

    fn emit(&self, dir: &'static str, line: impl FnOnce() -> String) {
        if !active(self.registry, self.inst_id) {
            return;
        }
        tracing::debug!(target: SEMANTIC_TARGET, inst_id = self.inst_id, dir, "{}", line());
    }
}

/// 生成脱敏副本：把 `buf` 中每一处与 `secret` 相同的字节串替换为 0x00。
///
/// 用于字节级脱敏（如 DLMS AARQ 里以明文出现的 LLS 口令）：`secret` 为空时原样返回。
/// 匹配是字节级的——短口令可能连带掩掉同值的无关字节（只会多掩、不会漏掩），
/// 可读性略降但保证凭据不落日志。
#[must_use]
pub fn redact_bytes(buf: &[u8], secret: &[u8]) -> Vec<u8> {
    let mut out = buf.to_vec();
    if secret.is_empty() || secret.len() > out.len() {
        return out;
    }
    let mut i = 0;
    while i + secret.len() <= out.len() {
        if &out[i..i + secret.len()] == secret {
            out[i..i + secret.len()].fill(0);
            i += secret.len();
        } else {
            i += 1;
        }
    }
    out
}

impl<T: AsyncRead + Unpin> AsyncRead for TraceIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let inner = Pin::new(&mut this.inner);
        match inner.poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let filled = buf.filled();
                if !filled.is_empty() {
                    dump(&this.registry, &this.inst_id, Dir::Rx, filled);
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for TraceIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        let inner = Pin::new(&mut this.inner);
        match inner.poll_write(cx, buf) {
            Poll::Ready(Ok(n)) => {
                // 仅 dump 本次实际写入的字节(Pending/部分写由下次 poll_write 续写时 dump)。
                dump(&this.registry, &this.inst_id, Dir::Tx, &buf[..n]);
                Poll::Ready(Ok(n))
            }
            other => other,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

    fn future_deadline_ms(extra_ms: i64) -> i64 {
        now_unix_ms() + extra_ms
    }

    #[test]
    fn registry_activate_get_deactivate() {
        let r = TraceRegistry::new();
        assert!(r.get("a").is_none());
        r.activate("a", future_deadline_ms(60_000));
        assert!(r.get("a").is_some());
        assert!(r.get("a").unwrap().check_alive());
        r.deactivate("a");
        assert!(r.get("a").is_none());
    }

    #[test]
    fn activate_overwrites_old_state() {
        let r = TraceRegistry::new();
        r.activate("a", future_deadline_ms(-1_000)); // 已过期
        r.activate("a", future_deadline_ms(60_000)); // 覆盖为未过期
        assert!(r.get("a").unwrap().check_alive(), "覆盖后应激活");
    }

    #[test]
    fn check_alive_expired_returns_false_and_lazily_clears() {
        let r = TraceRegistry::new();
        r.activate("a", future_deadline_ms(-1_000)); // 过去 deadline
        let st = r.get("a").unwrap();
        assert!(!st.check_alive(), "过期应 false");
        assert!(!st.check_alive(), "惰性置 active=false 后仍 false");
    }

    #[test]
    fn active_ids_filters_expired() {
        let r = TraceRegistry::new();
        r.activate("alive", future_deadline_ms(60_000));
        r.activate("expired", future_deadline_ms(-1_000));
        let mut ids = r.active_ids();
        ids.sort();
        assert_eq!(ids, vec!["alive".to_string()]);
    }

    #[test]
    fn hex_format_uppercase_space_separated() {
        assert_eq!(hex(&[0x01, 0x03, 0x0A, 0xFF]), "01 03 0A FF");
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0x00]), "00");
    }

    #[test]
    fn dump_inactive_does_not_panic() {
        // 未激活:dump 快速返回,不 panic(无 subscriber 时不输出)
        let r = TraceRegistry::new();
        dump(&r, "missing", Dir::Tx, &[0x01, 0x02]);
        // 激活:有 subscriber 才输出,此处仅验不 panic
        r.activate("on", future_deadline_ms(60_000));
        dump(&r, "on", Dir::Rx, &[0x03, 0x04]);
    }

    #[test]
    fn dump_expired_state_skips() {
        let r = TraceRegistry::new();
        r.activate("expired", future_deadline_ms(-1_000));
        dump(&r, "expired", Dir::Tx, &[0x01]); // 过期:check_alive 清 active,不 panic
    }

    #[tokio::test]
    async fn dump_truncates_frames_over_max_dump_bytes() {
        // 超限帧:hex 只含前 MAX_DUMP_BYTES 字节的纯字节对,原始总长走 total_len 字段。
        let bus = crate::event_bus::EventBus::new(16);
        let mut rx = bus.subscribe();
        let r = TraceRegistry::with_sender(bus);
        r.activate("inst", future_deadline_ms(60_000));
        let frame: Vec<u8> = (0..(MAX_DUMP_BYTES + 100))
            .map(|i| (i % 256) as u8)
            .collect();
        dump(&r, "inst", Dir::Tx, &frame);
        match rx.recv().await.unwrap() {
            crate::event_bus::EventPayload::Packet {
                hex: got,
                total_len,
                ..
            } => {
                assert_eq!(got, hex(&frame[..MAX_DUMP_BYTES]), "hex = 前 MAX 字节");
                assert!(!got.contains('…'), "hex 不得夹带截断文本: {got}");
                assert_eq!(total_len, MAX_DUMP_BYTES + 100, "total_len = 原始帧总长");
            }
            other => panic!("应收到 Packet 事件,实得 {other:?}"),
        }
    }

    #[tokio::test]
    async fn dump_within_limit_not_truncated() {
        // 恰好等于上限:不截断,total_len == 字节数。
        let bus = crate::event_bus::EventBus::new(16);
        let mut rx = bus.subscribe();
        let r = TraceRegistry::with_sender(bus);
        r.activate("inst", future_deadline_ms(60_000));
        let frame: Vec<u8> = (0..MAX_DUMP_BYTES).map(|i| (i % 256) as u8).collect();
        dump(&r, "inst", Dir::Rx, &frame);
        match rx.recv().await.unwrap() {
            crate::event_bus::EventPayload::Packet {
                hex: got,
                total_len,
                ..
            } => {
                assert_eq!(got, hex(&frame), "不超限应原样输出");
                assert_eq!(total_len, MAX_DUMP_BYTES);
            }
            other => panic!("应收到 Packet 事件,实得 {other:?}"),
        }
    }

    #[tokio::test]
    async fn trace_io_active_publishes_packet_event() {
        // TraceIo 激活时:写入透传 + 扇出 Packet 事件(TX 字节 + total_len)。2026-12-27
        // 审查：此前 TraceIo→Packet 通路没有任何断言。
        let bus = crate::event_bus::EventBus::new(16);
        let mut rx = bus.subscribe();
        let registry = TraceRegistry::with_sender(bus);
        registry.activate("inst", future_deadline_ms(60_000));
        let (client, mut server) = duplex(64);
        let mut traced = TraceIo::new(client, "inst".into(), registry);
        traced.write_all(&[0x01, 0x03, 0xAB]).await.unwrap();
        let mut buf = [0u8; 3];
        server.read_exact(&mut buf).await.unwrap();
        match rx.recv().await.unwrap() {
            crate::event_bus::EventPayload::Packet {
                inst_id,
                dir,
                hex: got,
                total_len,
                ..
            } => {
                assert_eq!(inst_id, "inst");
                assert_eq!(dir, "tx");
                assert_eq!(got, "01 03 AB");
                assert_eq!(total_len, 3);
            }
            other => panic!("应收到 Packet 事件,实得 {other:?}"),
        }
    }

    #[test]
    fn redact_bytes_masks_every_occurrence() {
        // 两处口令都被置 0；其余字节原样、长度不变。
        let buf = b"\x01 pw=SECRET pw=SECRET \xff";
        let out = redact_bytes(buf, b"SECRET");
        let mut expect = buf.to_vec();
        expect[5..11].fill(0);
        expect[15..21].fill(0);
        assert_eq!(out, expect);
        // 空 secret / 未命中：原样
        assert_eq!(redact_bytes(buf, b""), buf.to_vec());
        assert_eq!(redact_bytes(buf, b"NOPE"), buf.to_vec());
    }

    #[tokio::test]
    async fn trace_io_write_all_redacted_sends_original_dumps_masked() {
        // 真实字节原样到对端；Packet 事件里是脱敏副本（且 total_len 一致）。
        let bus = crate::event_bus::EventBus::new(16);
        let mut rx = bus.subscribe();
        let registry = TraceRegistry::with_sender(bus);
        registry.activate("inst", future_deadline_ms(60_000));
        let (client, mut server) = duplex(64);
        let mut traced = TraceIo::new(client, "inst".into(), registry);
        let real = [0x68u8, 0xAA, 0xBB, 0xCC, 0x16];
        let masked = [0x68u8, 0xAA, 0x00, 0x00, 0x16];
        traced.write_all_redacted(&real, &masked).await.unwrap();
        let mut buf = [0u8; 5];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(buf, real, "对端收到真实字节");
        match rx.recv().await.unwrap() {
            crate::event_bus::EventPayload::Packet {
                hex: got,
                total_len,
                ..
            } => {
                assert_eq!(got, "68 AA 00 00 16", "dump 是脱敏副本");
                assert_eq!(total_len, 5);
            }
            other => panic!("应收到 Packet 事件,实得 {other:?}"),
        }
    }

    /// 语义 trace：仅实例 trace 激活时输出；行经 ring buffer 的**生产 filter** 入池
    /// （target=proto_trace，带 inst_id / dir 字段）并进 SSE log 通道。
    #[tokio::test]
    async fn semantic_lines_only_when_active_and_reach_ring_buffer() {
        use tracing_subscriber::prelude::*;
        let bus = crate::event_bus::EventBus::new(16);
        let mut sse = bus.subscribe();
        let buf = std::sync::Arc::new(crate::log_ringbuffer::LogRingBuffer::new(64));
        let layer = crate::log_ringbuffer::RingBufferLayer::new(buf.clone(), bus).with_filter(
            tracing_subscriber::EnvFilter::new(crate::RING_BUFFER_FILTER),
        );
        // set_default 是线程级作用域：本测试用 current_thread 运行时，事件都在本线程发出。
        let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));

        let registry = TraceRegistry::new();
        let sem = Semantic::new(&registry, "inst");
        sem.tx(|| "must not be emitted".into());
        registry.activate("inst", future_deadline_ms(60_000));
        sem.tx(|| "C_IC_NA_1 cot=act ca=1 总召".into());
        sem.rx(|| "M_ME_NC_1 cot=spont ca=1 100=220.5".into());
        sem.evt(|| "连接已建立".into());
        // 另一个未激活实例：不输出
        Semantic::new(&registry, "other").rx(|| "nope".into());

        // `recent` 最近在前：反转为时间顺序后断言
        let mut lines = buf.recent(None, Some(SEMANTIC_TARGET), 50);
        lines.reverse();
        let of = |id: &str| {
            lines
                .iter()
                .filter(|e| e.fields.get("inst_id").map(String::as_str) == Some(id))
                .map(|e| {
                    (
                        e.fields.get("dir").cloned(),
                        e.message.clone(),
                        e.level.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of("inst"),
            [
                (
                    Some("tx".into()),
                    "C_IC_NA_1 cot=act ca=1 总召".into(),
                    "DEBUG".into()
                ),
                (
                    Some("rx".into()),
                    "M_ME_NC_1 cot=spont ca=1 100=220.5".into(),
                    "DEBUG".into()
                ),
                (Some("evt".into()), "连接已建立".into(), "DEBUG".into()),
            ]
        );
        assert!(of("other").is_empty(), "未激活实例不得输出");

        // SSE log 通道同样收到（前端实例详情实时可见）
        let mut got = Vec::new();
        while let Ok(ev) = sse.try_recv() {
            if let crate::event_bus::EventPayload::Log { entry } = ev {
                if entry.target == SEMANTIC_TARGET {
                    got.push((entry.fields["inst_id"].clone(), entry.message.clone()));
                }
            }
        }
        assert_eq!(got.len(), 3, "三条语义行都进 SSE log 通道: {got:?}");
    }

    #[tokio::test]
    async fn trace_io_forwards_write_bytes() {
        // TraceIo 包装 duplex 一端:写透传到另一端,字节不丢不改。
        let (client, mut server) = duplex(64);
        let registry = TraceRegistry::new();
        registry.activate("inst", now_unix_ms() + 60_000);
        let mut traced = TraceIo::new(client, "inst".into(), registry);
        traced.write_all(&[0x01, 0x03, 0xAB]).await.unwrap();
        let mut buf = [0u8; 3];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, &[0x01, 0x03, 0xAB]);
    }

    #[tokio::test]
    async fn trace_io_forwards_read_bytes() {
        // 读方向:对端写字节,TraceIo 透传读出。
        let (client, mut server) = duplex(64);
        let registry = TraceRegistry::new();
        registry.activate("inst", now_unix_ms() + 60_000);
        server.write_all(&[0x05, 0x06]).await.unwrap();
        let mut traced = TraceIo::new(client, "inst".into(), registry);
        let mut buf = [0u8; 2];
        traced.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, &[0x05, 0x06]);
    }

    #[tokio::test]
    async fn trace_io_inactive_still_forwards() {
        // trace 未激活:TraceIo 仍透传(dump 快速跳过),字节不丢。
        let (client, mut server) = duplex(64);
        let registry = TraceRegistry::new(); // 未 activate
        let mut traced = TraceIo::new(client, "inst".into(), registry);
        traced.write_all(&[0x07]).await.unwrap();
        let mut buf = [0u8; 1];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, &[0x07]);
    }

    #[test]
    fn trace_io_debug_impl() {
        // tcp::attach_slave 要求 T: Debug;TraceIo<TcpStream> 须实现 Debug。
        let (client, _server) = tokio::io::duplex(64);
        let registry = TraceRegistry::new();
        let t = TraceIo::new(client, "inst".into(), registry);
        let _s = format!("{t:?}");
    }
}
