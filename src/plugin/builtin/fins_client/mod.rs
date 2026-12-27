//! Omron FINS 南向采集插件（`finsClient`）。
//!
//! 路线 B：复用 `omron-fins` 的纯字节命令/响应类型，自建 tokio UDP/TCP 传输
//! （库只有同步阻塞 UDP IO）。TCP 分帧与 node-address 握手见 `link.rs` 与
//! simulator `src/fins/server.rs`。

mod address;
mod link;

use crate::host::HostContext;
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::traits::Source;
use crate::types::{CtlMessage, Sample, SampleValue};
use address::{Kind, Spec};
use async_trait::async_trait;
use link::{
    tcp_frame, words_to_value, RespErr, TcpDecoder, TcpFrame, WordOrder, CMD_DATA,
    CMD_NODE_ADDRESS, CMD_NODE_ADDRESS_RESPONSE,
};
use omron_fins::{
    FinsResponse, MemoryArea, NodeAddress, ReadBitCommand, ReadWordCommand, WriteBitCommand,
    WriteWordCommand, MAX_WORDS_PER_COMMAND,
};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// `max_merge_gap` 的缺省值（字）。
const DEFAULT_MAX_MERGE_GAP: u16 = 16;

/// 采集插件（注册名 `finsClient`）。
#[derive(Debug)]
pub struct FinsClient;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Udp,
    Tcp,
}

/// 插件配置（`InstConfig.app_config` 解析结果）。
#[derive(Debug, Clone)]
pub(crate) struct FinsCfg {
    host: String,
    port: u16,
    transport: Transport,
    dest: NodeAddress,
    src: NodeAddress,
    period_secs: u64,
    timeout_ms: u64,
    word_order: WordOrder,
    /// 相邻字点合并的最大空洞（0 = 不合并，每点一段）。
    max_merge_gap: u16,
    /// 写后读回校验（T2.3）：写成功后按同区/字/位读回比对。缺省 **false**。
    verify_write: bool,
}

impl FinsCfg {
    fn io_timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }
}

/// 解析 `app_config`；缺失必填项或非法取值在装配期报错。
pub(crate) fn parse_cfg(app: &serde_json::Value) -> Result<FinsCfg, String> {
    let endpoint = app
        .get("endpoint")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "app_config.endpoint missing".to_string())?;
    let (host, port) = parse_endpoint(endpoint, 9600)?;
    let transport = match app.get("transport").and_then(serde_json::Value::as_str) {
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "udp" => Transport::Udp,
            "tcp" => Transport::Tcp,
            other => {
                return Err(format!("未知 FINS transport '{other}'（支持 udp/tcp）"));
            }
        },
        None => Transport::Udp,
    };
    let dest = NodeAddress::new(
        json_u8(app, "dest_network", 0, 0, 127)?,
        json_u8(app, "dest_node", 1, 0, 254)?,
        json_u8(app, "dest_unit", 0, 0, 255)?,
    );
    let src = NodeAddress::new(0, json_u8(app, "src_node", 0, 0, 254)?, 0);
    let period_secs = app
        .get("period")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(2)
        .max(1);
    let timeout_ms = app
        .get("timeout_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(2000)
        .clamp(100, 120_000);
    let word_order = match app.get("word_order").and_then(serde_json::Value::as_str) {
        Some(raw) => WordOrder::parse(raw)
            .ok_or_else(|| format!("未知 FINS word_order '{raw}'（支持 low_high/high_low）"))?,
        None => WordOrder::LowHigh,
    };
    let max_merge_gap = app
        .get("max_merge_gap")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(DEFAULT_MAX_MERGE_GAP))
        .min(u64::from(u16::MAX)) as u16;
    let verify_write = app
        .get("verify_write")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok(FinsCfg {
        host,
        port,
        transport,
        dest,
        src,
        period_secs,
        timeout_ms,
        word_order,
        max_merge_gap,
        verify_write,
    })
}

fn json_u8(
    app: &serde_json::Value,
    key: &str,
    default: u8,
    min: u8,
    max: u8,
) -> Result<u8, String> {
    let Some(raw) = app.get(key) else {
        return Ok(default);
    };
    let n = raw
        .as_u64()
        .ok_or_else(|| format!("app_config.{key} 必须是整数"))?;
    if !(u64::from(min)..=u64::from(max)).contains(&n) {
        return Err(format!("app_config.{key}={n} 超出范围 {min}..={max}"));
    }
    Ok(n as u8)
}

fn parse_endpoint(raw: &str, default_port: u16) -> Result<(String, u16), String> {
    match raw.trim().rsplit_once(':') {
        Some((host, port)) => {
            let host = host.trim();
            if host.is_empty() {
                return Err(format!("endpoint 主机名为空（{raw:?}）"));
            }
            let port: u16 = port
                .parse()
                .map_err(|_| format!("端口 '{port}' 非法（{raw:?}）"))?;
            if port == 0 {
                return Err(format!("端口不得为 0（{raw:?}）"));
            }
            Ok((host.to_string(), port))
        }
        None => {
            let host = raw.trim();
            if host.is_empty() {
                return Err("endpoint 为空".to_string());
            }
            Ok((host.to_string(), default_port))
        }
    }
}

/// 一台设备的点位与读段（装配期算好）。
struct DevPoints {
    devid: String,
    plans: Vec<ReadPlan>,
}

#[derive(Debug, Clone)]
struct PointSpec {
    field: String,
    spec: Spec,
}

impl PointSpec {
    fn width(&self) -> u16 {
        match self.spec.kind {
            Kind::U32 | Kind::I32 | Kind::F32 => 2,
            _ => 1,
        }
    }
}

#[derive(Debug)]
enum ReadPlan {
    Words {
        area: MemoryArea,
        start: u16,
        count: u16,
        members: Vec<PointSpec>,
    },
    Bit(PointSpec),
}

impl ReadPlan {
    fn fields(&self) -> Vec<&str> {
        match self {
            Self::Words { members, .. } => members.iter().map(|m| m.field.as_str()).collect(),
            Self::Bit(p) => vec![p.field.as_str()],
        }
    }
}

/// 相邻字点合并时允许的最大空洞（字）的缺省值。可经 `max_merge_gap` 配置。
const AREAS: [MemoryArea; 5] = [
    MemoryArea::CIO,
    MemoryArea::WR,
    MemoryArea::HR,
    MemoryArea::DM,
    MemoryArea::AR,
];

/// 解析点表 → 每设备批量读段。坏点 warn 跳过（对标 s7/melsec）。
fn build_devices(
    expanded: &[crate::types::DeviceSpec],
    inst_id: &str,
    max_merge_gap: u16,
) -> Vec<DevPoints> {
    let mut out = Vec::with_capacity(expanded.len());
    for dev in expanded {
        let mut specs = Vec::with_capacity(dev.children.len());
        for c in &dev.children {
            let field = if c.label.is_empty() {
                c.value.clone()
            } else {
                c.label.clone()
            };
            match address::parse_with_fallback(&c.value, &c.r#type) {
                Ok(spec) => specs.push(PointSpec { field, spec }),
                Err(e) => tracing::warn!(
                    "[finsClient] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 类型 '{}' 非法，跳过: {e}",
                    dev.value,
                    c.value,
                    c.r#type
                ),
            }
        }
        let plans = plan_reads(&specs, max_merge_gap);
        out.push(DevPoints {
            devid: dev.value.clone(),
            plans,
        });
    }
    out
}

/// 位点各自一段；字点按区+地址排序，相邻空洞 ≤ `MAX_MERGE_GAP` 合并，
/// 单段不超过库上限 `MAX_WORDS_PER_COMMAND`（700）。
fn plan_reads(points: &[PointSpec], max_merge_gap: u16) -> Vec<ReadPlan> {
    let mut plans = Vec::new();
    for p in points.iter().filter(|p| p.spec.kind == Kind::Bit) {
        plans.push(ReadPlan::Bit(p.clone()));
    }
    for area in AREAS {
        let mut group: Vec<PointSpec> = points
            .iter()
            .filter(|p| p.spec.kind != Kind::Bit && p.spec.area == area)
            .cloned()
            .collect();
        if group.is_empty() {
            continue;
        }
        group.sort_by_key(|p| p.spec.word);
        let mut chunk: Vec<PointSpec> = Vec::new();
        let mut start = 0u16;
        let mut end = 0u32;
        for p in group {
            let p_end = u32::from(p.spec.word) + u32::from(p.width());
            let flush = !chunk.is_empty()
                && (u32::from(p.spec.word) > end + u32::from(max_merge_gap)
                    || p_end - u32::from(start) > u32::from(MAX_WORDS_PER_COMMAND));
            if flush {
                plans.push(make_words_plan(area, start, &mut chunk));
            }
            if chunk.is_empty() {
                start = p.spec.word;
                end = u32::from(p.spec.word);
            }
            end = end.max(p_end);
            chunk.push(p);
        }
        if !chunk.is_empty() {
            plans.push(make_words_plan(area, start, &mut chunk));
        }
    }
    plans
}

fn make_words_plan(area: MemoryArea, start: u16, chunk: &mut Vec<PointSpec>) -> ReadPlan {
    let end = chunk
        .iter()
        .map(|p| u32::from(p.spec.word) + u32::from(p.width()))
        .max()
        .unwrap_or(u32::from(start) + 1);
    let count = (end - u32::from(start)).min(u32::from(u16::MAX)) as u16;
    ReadPlan::Words {
        area,
        start,
        count: count.max(1),
        members: std::mem::take(chunk),
    }
}

/// 解析一次命令用的 (目的节点, 源节点)。
///
/// **R2**：所有命令必须经此取节点，不得在调用点另用 `cfg.src`。
/// - `handshake = Some((client_node, server_node))`（TCP）：源节点用握手分配的 client node
///   （请求 0 时对端给 0xFE），目的节点用握手返回的 server node；
/// - `handshake = None`（UDP）：两者都用配置值。
///
/// 缺陷形态：位读/字写曾绕过此处直接用 `cfg.src`（缺省 0），使同一条 TCP 会话里
/// 四类命令的源地址不一致；simulator 原样回显源地址不校验，e2e 抓不到。
#[must_use]
fn command_nodes(cfg: &FinsCfg, handshake: Option<(u8, u8)>) -> (NodeAddress, NodeAddress) {
    match handshake {
        Some((client_node, server_node)) => (
            NodeAddress::new(cfg.dest.network, server_node, cfg.dest.unit),
            NodeAddress::new(cfg.src.network, client_node, cfg.src.unit),
        ),
        None => (cfg.dest, cfg.src),
    }
}

/// 自建 tokio 传输：UDP 一问一答；TCP 先 node-address 握手，再走 FINS/TCP 分帧。
enum FinsLink {
    /// UDP 一问一答：send/recv 不是 AsyncRead/AsyncWrite，TraceIo 无处拦截，
    /// 改在 transact 的 send/recv 两点直接调 `io_trace::dump`（§4.12 等效接入）。
    Udp {
        sock: UdpSocket,
        inst_id: String,
        trace_registry: crate::io_trace::TraceRegistry,
    },
    Tcp {
        stream: crate::io_trace::TraceIo<TcpStream>,
        decoder: TcpDecoder,
        client_node: u8,
        server_node: u8,
    },
}

impl FinsLink {
    /// 建连 + TCP node-address 握手。整段受 `timeout` 约束（R8）：DNS/TCP 建连
    /// 与握手读都可能无限期挂住，不能让采集循环或停机被它拖死。
    async fn connect(
        cfg: &FinsCfg,
        timeout: Duration,
        inst_id: &str,
        trace_registry: &crate::io_trace::TraceRegistry,
    ) -> Result<Self, String> {
        match tokio::time::timeout(timeout, Self::connect_inner(cfg, inst_id, trace_registry)).await
        {
            Ok(r) => r,
            Err(_) => Err(format!(
                "FINS {:?} connect {}:{} 超时（{timeout:?}）",
                cfg.transport, cfg.host, cfg.port
            )),
        }
    }

    async fn connect_inner(
        cfg: &FinsCfg,
        inst_id: &str,
        trace_registry: &crate::io_trace::TraceRegistry,
    ) -> Result<Self, String> {
        // 报文 trace（§4.12）：FINS 是自持 socket 的裸报文协议，UDP/TCP 两条面都包
        // TraceIo（TCP 握手帧同样可见）。
        let traced_tcp = |stream: TcpStream| {
            crate::io_trace::TraceIo::new(stream, inst_id.to_string(), trace_registry.clone())
        };
        match cfg.transport {
            Transport::Udp => {
                let sock = UdpSocket::bind("0.0.0.0:0")
                    .await
                    .map_err(|e| format!("FINS/UDP bind: {e}"))?;
                sock.connect((cfg.host.as_str(), cfg.port))
                    .await
                    .map_err(|e| format!("FINS/UDP connect {}:{}: {e}", cfg.host, cfg.port))?;
                Ok(Self::Udp {
                    sock,
                    inst_id: inst_id.to_string(),
                    trace_registry: trace_registry.clone(),
                })
            }
            Transport::Tcp => {
                let stream = TcpStream::connect((cfg.host.as_str(), cfg.port))
                    .await
                    .map_err(|e| format!("FINS/TCP connect {}:{}: {e}", cfg.host, cfg.port))?;
                let mut stream = traced_tcp(stream);
                let mut decoder = TcpDecoder::new();
                let req = tcp_frame(CMD_NODE_ADDRESS, &u32::from(cfg.src.node).to_be_bytes());
                stream
                    .write_all(&req)
                    .await
                    .map_err(|e| format!("FINS/TCP 握手发送失败: {e}"))?;
                let f = read_tcp_frame(&mut stream, &mut decoder)
                    .await
                    .map_err(|e| e.msg())?;
                if f.command != CMD_NODE_ADDRESS_RESPONSE {
                    return Err(format!(
                        "FINS/TCP 握手响应 command 非法: {:#06x}",
                        f.command
                    ));
                }
                if f.error != 0 {
                    return Err(format!("FINS/TCP 握手失败，error={:#06x}", f.error));
                }
                if f.body.len() != 8 {
                    return Err(format!(
                        "FINS/TCP 握手响应长度非法: {}（期望 8）",
                        f.body.len()
                    ));
                }
                let client_node = u32::from_be_bytes(f.body[0..4].try_into().expect("4 字节"));
                let server_node = u32::from_be_bytes(f.body[4..8].try_into().expect("4 字节"));
                if !(1..=255).contains(&client_node) {
                    return Err(format!("FINS/TCP 握手返回非法 client node: {client_node}"));
                }
                if !(1..=254).contains(&server_node) {
                    return Err(format!("FINS/TCP 握手返回非法 server node: {server_node}"));
                }
                tracing::debug!(
                    "[finsClient] TCP 握手完成 client_node={client_node} server_node={server_node}"
                );
                Ok(Self::Tcp {
                    stream,
                    decoder,
                    client_node: client_node as u8,
                    server_node: server_node as u8,
                })
            }
        }
    }

    /// 一次命令的 (目的节点, 源节点)。见 [`command_nodes`]。
    fn nodes(&self, cfg: &FinsCfg) -> (NodeAddress, NodeAddress) {
        match self {
            Self::Tcp {
                client_node,
                server_node,
                ..
            } => command_nodes(cfg, Some((*client_node, *server_node))),
            Self::Udp { .. } => command_nodes(cfg, None),
        }
    }

    /// 停机收尾：TCP 发 FIN（最多等 1s）；UDP 无连接，drop 即可。
    async fn shutdown(&mut self) {
        if let Self::Tcp { stream, .. } = self {
            let _ = stream.shutdown().await;
        }
    }

    async fn transact(
        &mut self,
        frame: &[u8],
        sid: u8,
        timeout: Duration,
    ) -> Result<FinsResponse, RespErr> {
        let fut = async {
            match self {
                Self::Udp {
                    sock,
                    inst_id,
                    trace_registry,
                } => {
                    // dump 时机与 TraceIo 对齐：send 成功后才 dump 实际发出的字节
                    //（此前先 dump 后 send——发送失败/被超时取消时会留下一条从未
                    // 发出的 TX，2026-12-27 审查）。UDP 一次 send 要么全发要么报错。
                    let sent = sock
                        .send(frame)
                        .await
                        .map_err(|e| RespErr::Conn(format!("FINS/UDP 发送失败: {e}")))?;
                    crate::io_trace::dump(
                        trace_registry,
                        inst_id,
                        crate::io_trace::Dir::Tx,
                        &frame[..sent],
                    );
                    let mut buf = vec![0u8; 4096];
                    let n = sock
                        .recv(&mut buf)
                        .await
                        .map_err(|e| RespErr::Conn(format!("FINS/UDP 接收失败: {e}")))?;
                    // 0 字节数据报不 dump（TraceIo 对空读同样跳过）。
                    if n > 0 {
                        crate::io_trace::dump(
                            trace_registry,
                            inst_id,
                            crate::io_trace::Dir::Rx,
                            &buf[..n],
                        );
                    }
                    link::parse_response(&buf[..n], sid)
                }
                Self::Tcp {
                    stream, decoder, ..
                } => {
                    stream
                        .write_all(&tcp_frame(CMD_DATA, frame))
                        .await
                        .map_err(|e| RespErr::Conn(format!("FINS/TCP 发送失败: {e}")))?;
                    let f = read_tcp_frame(stream, decoder).await?;
                    if f.command != CMD_DATA {
                        return Err(RespErr::Conn(format!(
                            "FINS/TCP 数据响应 command 非法: {:#06x}",
                            f.command
                        )));
                    }
                    if f.error != 0 {
                        return Err(RespErr::Conn(format!(
                            "FINS/TCP 数据帧错误码 {:#06x}",
                            f.error
                        )));
                    }
                    link::parse_response(&f.body, sid)
                }
            }
        };
        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| RespErr::Conn(format!("FINS 请求超时（{timeout:?}，对端无响应）")))?
    }
}

async fn read_tcp_frame(
    stream: &mut crate::io_trace::TraceIo<TcpStream>,
    decoder: &mut TcpDecoder,
) -> Result<TcpFrame, RespErr> {
    // 粘包时上一轮可能已解出后续帧，先消费队列再读 socket。
    if let Some(f) = decoder.pop() {
        return Ok(f);
    }
    let mut buf = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut buf)
            .await
            .map_err(|e| RespErr::Conn(format!("FINS/TCP 接收失败: {e}")))?;
        if n == 0 {
            return Err(RespErr::Conn("FINS/TCP 连接被对端关闭".to_string()));
        }
        if let Some(f) = decoder
            .push(&buf[..n])
            .map_err(|e| RespErr::Conn(format!("FINS/TCP 分帧失败: {e}")))?
        {
            return Ok(f);
        }
    }
}

fn next_sid(sid: &mut u8) -> u8 {
    *sid = sid.wrapping_add(1);
    if *sid == 0 {
        *sid = 1;
    }
    *sid
}

/// 执行一条读段 → 各点取值。`RespErr::Conn` 由调用方拆链路；`Biz` 只坏本段。
async fn execute_plan(
    link: &mut FinsLink,
    cfg: &FinsCfg,
    sid: &mut u8,
    plan: &ReadPlan,
) -> Result<Vec<(String, Result<SampleValue, String>)>, RespErr> {
    let timeout = cfg.io_timeout();
    match plan {
        ReadPlan::Bit(p) => {
            let s = next_sid(sid);
            let (dest, src) = link.nodes(cfg);
            let bit = p.spec.bit.unwrap_or(0);
            let cmd = ReadBitCommand::new(dest, src, s, p.spec.area, p.spec.word, bit)
                .map_err(|e| RespErr::Biz(format!("构造 FINS 位读命令失败: {e}")))?;
            let bytes = cmd
                .to_bytes()
                .map_err(|e| RespErr::Biz(format!("序列化 FINS 位读命令失败: {e}")))?;
            let resp = link.transact(&bytes, s, timeout).await?;
            let value = resp
                .to_bit()
                .map_err(|e| RespErr::Conn(format!("FINS 位读响应无效: {e}")))?;
            Ok(vec![(p.field.clone(), Ok(SampleValue::Bool(value)))])
        }
        ReadPlan::Words {
            area,
            start,
            count,
            members,
        } => {
            let s = next_sid(sid);
            let (dest, src) = link.nodes(cfg);
            let cmd = ReadWordCommand::new(dest, src, s, *area, *start, *count)
                .map_err(|e| RespErr::Biz(format!("构造 FINS 读命令失败: {e}")))?;
            let resp = link.transact(&cmd.to_bytes(), s, timeout).await?;
            let words = resp
                .to_words()
                .map_err(|e| RespErr::Conn(format!("FINS 读响应转字失败: {e}")))?;
            let mut out = Vec::with_capacity(members.len());
            for p in members {
                let off = usize::from(p.spec.word - *start);
                let width = usize::from(p.width());
                let result = match words.get(off..off + width) {
                    Some(w) => words_to_value(w, p.spec.kind, cfg.word_order),
                    None => Err(format!(
                        "FINS 响应缺少 {}({}) 的数据（响应 {} 字，需 offset {off}+{width}）",
                        p.field,
                        kind_name(p.spec.kind),
                        words.len()
                    )),
                };
                out.push((p.field.clone(), result));
            }
            Ok(out)
        }
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::U16 => "u16",
        Kind::I16 => "i16",
        Kind::U32 => "u32",
        Kind::I32 => "i32",
        Kind::F32 => "f32",
        Kind::Bit => "bool",
    }
}

/// 写目标索引（§4.6）：启动期建好；设备内重名或全表多义都拒绝。
#[derive(Debug, Default)]
struct WriteIndex {
    entries: Vec<WriteEntry>,
    by_tag: HashMap<String, Vec<usize>>,
    by_addr: HashMap<(MemoryArea, u16, Option<u8>), Vec<usize>>,
}

#[derive(Debug, Clone)]
struct WriteEntry {
    devid: String,
    spec: Spec,
    field: String,
    /// T2.4：模型写权限；rw=r 时拒绝写入。
    rw: crate::model::types::TagRw,
}

fn addr_key(spec: &Spec) -> (MemoryArea, u16, Option<u8>) {
    (spec.area, spec.word, spec.bit)
}

impl WriteIndex {
    fn build(devices: &[DevPoints], acl: &crate::model::expand::WriteAcl) -> Self {
        let mut idx = Self::default();
        for dev in devices {
            for plan in &dev.plans {
                let members: Vec<&PointSpec> = match plan {
                    ReadPlan::Words { members, .. } => members.iter().collect(),
                    ReadPlan::Bit(p) => vec![p],
                };
                for m in members {
                    let i = idx.entries.len();
                    idx.entries.push(WriteEntry {
                        devid: dev.devid.clone(),
                        spec: m.spec,
                        field: m.field.clone(),
                        rw: acl
                            .get(&dev.devid, &m.field)
                            .unwrap_or(crate::model::types::TagRw::Rw),
                    });
                    idx.by_tag.entry(m.field.clone()).or_default().push(i);
                    idx.by_addr.entry(addr_key(&m.spec)).or_default().push(i);
                }
            }
        }
        idx
    }

    fn resolve_tag(&self, devid: &str, tag: &str) -> Result<Spec, String> {
        let hits = self.by_tag.get(tag).map(Vec::as_slice).unwrap_or(&[]);
        if hits.is_empty() {
            return Err(format!(
                "写命令 tag '{tag}' 在设备 {devid} 与全表均无此点位"
            ));
        }
        let local: Vec<usize> = hits
            .iter()
            .copied()
            .filter(|&i| self.entries[i].devid == devid)
            .collect();
        let pick = match local.as_slice() {
            [i] => *i,
            [] => match hits {
                [i] => *i,
                _ => {
                    return Err(format!(
                        "写命令 tag '{tag}' 在设备 {devid} 不存在，且全表有 {} 处同名点位（{}），无法确定目标",
                        hits.len(),
                        hits.iter()
                            .map(|&i| self.entries[i].devid.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                }
            },
            _ => {
                return Err(format!(
                    "写命令 tag '{tag}' 在设备 {devid} 有 {} 处重名点位，无法确定目标",
                    local.len()
                ))
            }
        };
        self.check_rw(pick, &format!("tag '{tag}'"))?;
        Ok(self.entries[pick].spec)
    }

    fn check_rw(&self, idx: usize, what: &str) -> Result<(), String> {
        if self.entries[idx].rw == crate::model::types::TagRw::R {
            return Err(format!(
                "写命令 {what} 在设备 {} 为只读（rw=r），拒绝写入",
                self.entries[idx].devid
            ));
        }
        Ok(())
    }

    fn resolve_addr(&self, area: MemoryArea, word: u16, bit: Option<u8>) -> Result<Spec, String> {
        match self.by_addr.get(&(area, word, bit)).map(Vec::as_slice) {
            None | Some([]) => Err(format!(
                "写命令地址 {area}:{word}{} 不在点表中（未配置为采集点，拒绝写）",
                bit.map_or(String::new(), |b| format!(".{b}"))
            )),
            Some([i]) => {
                self.check_rw(*i, &format!("地址 {area}:{word}"))?;
                Ok(self.entries[*i].spec)
            }
            Some(hits) => Err(format!(
                "写命令地址 {area}:{word}{} 在点表中重复 {} 处（{}），无法确定类型",
                bit.map_or(String::new(), |b| format!(".{b}")),
                hits.len(),
                hits.iter()
                    .map(|&i| self.entries[i].field.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// 写命令的业务/连接错误分类：`drop_conn=true` 时 run() 丢链路，下个 tick 重连。
#[derive(Debug)]
struct WriteErr {
    msg: String,
    drop_conn: bool,
}

impl WriteErr {
    fn biz(msg: String) -> Self {
        Self {
            msg,
            drop_conn: false,
        }
    }
}

/// 解析写目标（原生 `address` 优先；缺省用 `tag` 查启动期索引）。
fn resolve_target(
    req: &serde_json::Value,
    devid: &str,
    index: &WriteIndex,
) -> Result<Spec, WriteErr> {
    if let Some(raw) = req.get("address").and_then(|v| v.as_str()) {
        let raw = raw.trim();
        return match address::parse(raw) {
            Ok(spec) => {
                let got = index
                    .resolve_addr(spec.area, spec.word, spec.bit)
                    .map_err(WriteErr::biz)?;
                if got.kind != spec.kind {
                    return Err(WriteErr::biz(format!(
                        "写命令 address '{raw}' 声明类型为 {}，与点表类型 {} 不一致",
                        kind_name(spec.kind),
                        kind_name(got.kind)
                    )));
                }
                Ok(got)
            }
            Err(typed_err) => {
                let (area, word, bit) = address::parse_locator(raw).map_err(|_| {
                    WriteErr::biz(format!("写命令 address '{raw}' 非法: {typed_err}"))
                })?;
                index.resolve_addr(area, word, bit).map_err(WriteErr::biz)
            }
        };
    }
    let tag = req.get("tag").and_then(|v| v.as_str()).ok_or_else(|| {
        WriteErr::biz(
            "写命令缺少 address/tag（HMI 发 tag=点位显示名，原生客户端发 address）".to_string(),
        )
    })?;
    index.resolve_tag(devid, tag).map_err(WriteErr::biz)
}

#[derive(Debug, Clone, PartialEq)]
enum WriteData {
    Words(Vec<u16>),
    Bit(bool),
}

/// JSON 写值 → 点位类型的严格转换（越界/非有限浮点/非法布尔一律拒写）。
fn convert_value(
    spec: &Spec,
    v: &serde_json::Value,
    order: WordOrder,
) -> Result<WriteData, String> {
    match spec.kind {
        Kind::U16 => {
            let n = v
                .as_u64()
                .ok_or_else(|| format!("写值 {v} 不能写入 u16 点位（需 0..=65535 整数）"))?;
            let n = u16::try_from(n).map_err(|_| format!("写值 {v} 超出 u16 范围（0..=65535）"))?;
            Ok(WriteData::Words(vec![n]))
        }
        Kind::I16 => {
            let n = v
                .as_i64()
                .ok_or_else(|| format!("写值 {v} 不能写入 i16 点位（需 -32768..=32767 整数）"))?;
            let n = i16::try_from(n)
                .map_err(|_| format!("写值 {v} 超出 i16 范围（-32768..=32767）"))?;
            Ok(WriteData::Words(vec![n as u16]))
        }
        Kind::U32 => {
            let n = v
                .as_u64()
                .ok_or_else(|| format!("写值 {v} 不能写入 u32 点位（需 0..=4294967295 整数）"))?;
            let n = u32::try_from(n)
                .map_err(|_| format!("写值 {v} 超出 u32 范围（0..=4294967295）"))?;
            Ok(WriteData::Words(split_dword(n, order)))
        }
        Kind::I32 => {
            let n = v.as_i64().ok_or_else(|| {
                format!("写值 {v} 不能写入 i32 点位（需 -2147483648..=2147483647 整数）")
            })?;
            let n = i32::try_from(n)
                .map_err(|_| format!("写值 {v} 超出 i32 范围（-2147483648..=2147483647）"))?;
            Ok(WriteData::Words(split_dword(n as u32, order)))
        }
        Kind::F32 => {
            let f = v
                .as_f64()
                .ok_or_else(|| format!("写值 {v} 不能写入 f32 点位（需数值）"))?;
            let f = f as f32;
            if !f.is_finite() {
                return Err(format!("写值 {v} 不能写入 f32 点位（非有限浮点）"));
            }
            Ok(WriteData::Words(split_dword(f.to_bits(), order)))
        }
        Kind::Bit => Ok(WriteData::Bit(json_bool(v)?)),
    }
}

fn split_dword(d: u32, order: WordOrder) -> Vec<u16> {
    match order {
        WordOrder::LowHigh => vec![d as u16, (d >> 16) as u16],
        WordOrder::HighLow => vec![(d >> 16) as u16, d as u16],
    }
}

fn json_bool(v: &serde_json::Value) -> Result<bool, String> {
    if let Some(b) = v.as_bool() {
        return Ok(b);
    }
    if let Some(i) = v.as_i64() {
        return match i {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("写值 {other} 不能写入 bool 点位（只接受 0/1）")),
        };
    }
    if let Some(f) = v.as_f64() {
        return if f == 0.0 {
            Ok(false)
        } else if f == 1.0 {
            Ok(true)
        } else {
            Err(format!("写值 {f} 不能写入 bool 点位（只接受 0/1）"))
        };
    }
    Err(format!(
        "写值 {v} 不能写入 bool 点位（只接受 true/false 或 0/1）"
    ))
}

/// 处理 write 命令并回报业务成败（F-2）。返回 `(结果, 是否丢链路)`。
async fn handle_write(
    link: Option<&mut FinsLink>,
    sid: &mut u8,
    data: &str,
    devid: &str,
    index: &WriteIndex,
    cfg: &FinsCfg,
    verify_metrics: &mut crate::plugin::write_verify::VerifyMetrics,
) -> (Result<(), String>, bool) {
    let req: serde_json::Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(e) => return (Err(format!("写命令 data 非 JSON: {e}")), false),
    };
    let spec = match resolve_target(&req, devid, index) {
        Ok(s) => s,
        Err(e) => return (Err(e.msg), e.drop_conn),
    };
    let value = match req.get("value") {
        Some(v) => v,
        None => return (Err("写命令缺少 value".to_string()), false),
    };
    let typed = match convert_value(&spec, value, cfg.word_order) {
        Ok(t) => t,
        Err(e) => return (Err(e), false),
    };
    let Some(link) = link else {
        return (
            Err(format!(
                "not connected: 写命令目标 {}:{} 无法下发（实例未连接 PLC，下个采集 tick 重连）",
                spec.area, spec.word
            )),
            false,
        );
    };
    let (dest, src) = link.nodes(cfg);
    let s = next_sid(sid);
    let bytes = match &typed {
        WriteData::Words(words) => WriteWordCommand::new(dest, src, s, spec.area, spec.word, words)
            .map(|c| c.to_bytes())
            .map_err(|e| format!("构造 FINS 写命令失败: {e}")),
        WriteData::Bit(value) => {
            let bit = spec.bit.unwrap_or(0);
            WriteBitCommand::new(dest, src, s, spec.area, spec.word, bit, *value)
                .and_then(|c| c.to_bytes())
                .map_err(|e| format!("构造 FINS 位写命令失败: {e}"))
        }
    };
    let bytes = match bytes {
        Ok(b) => b,
        Err(e) => return (Err(e), false),
    };
    match link.transact(&bytes, s, cfg.io_timeout()).await {
        Ok(_) => {
            if !cfg.verify_write {
                return (Ok(()), false);
            }
            // T2.3：写应答成功后再读回同区/字/位，与写入值比较。
            let verify_started = std::time::Instant::now();
            let (dest, src) = link.nodes(cfg);
            let rsid = next_sid(sid);
            let read_bytes = match &typed {
                WriteData::Bit(_) => {
                    let bit = spec.bit.unwrap_or(0);
                    let cmd = match ReadBitCommand::new(dest, src, rsid, spec.area, spec.word, bit)
                    {
                        Ok(c) => c,
                        Err(e) => {
                            verify_metrics.record_fail(verify_started.elapsed());
                            return (Err(format!("写后校验：构造 FINS 位读命令失败: {e}")), false);
                        }
                    };
                    match cmd.to_bytes() {
                        Ok(b) => b,
                        Err(e) => {
                            verify_metrics.record_fail(verify_started.elapsed());
                            return (
                                Err(format!("写后校验：序列化 FINS 位读命令失败: {e}")),
                                false,
                            );
                        }
                    }
                }
                WriteData::Words(_) => {
                    let count = match spec.kind {
                        Kind::U32 | Kind::I32 | Kind::F32 => 2,
                        _ => 1,
                    };
                    let cmd =
                        match ReadWordCommand::new(dest, src, rsid, spec.area, spec.word, count) {
                            Ok(c) => c,
                            Err(e) => {
                                verify_metrics.record_fail(verify_started.elapsed());
                                return (
                                    Err(format!("写后校验：构造 FINS 读命令失败: {e}")),
                                    false,
                                );
                            }
                        };
                    cmd.to_bytes()
                }
            };
            let resp = match link.transact(&read_bytes, rsid, cfg.io_timeout()).await {
                Ok(r) => r,
                Err(RespErr::Biz(e)) => {
                    verify_metrics.record_fail(verify_started.elapsed());
                    return (
                        Err(format!(
                            "写后校验失败：读回 {}:{} 失败: {e}（写入已发出，PLC 状态未知）",
                            spec.area, spec.word
                        )),
                        false,
                    );
                }
                Err(err @ RespErr::Conn(_)) => {
                    if err.is_timeout() {
                        verify_metrics.record_timeout(verify_started.elapsed());
                    } else {
                        verify_metrics.record_fail(verify_started.elapsed());
                    }
                    return (
                        Err(format!(
                            "写后校验失败：读回 {}:{} 失败: {}（写入已发出，PLC 状态未知）",
                            spec.area,
                            spec.word,
                            err.msg()
                        )),
                        true,
                    );
                }
            };
            let expected = match &typed {
                WriteData::Bit(b) => SampleValue::Bool(*b),
                WriteData::Words(w) => match words_to_value(w, spec.kind, cfg.word_order) {
                    Ok(v) => v,
                    Err(e) => {
                        verify_metrics.record_fail(verify_started.elapsed());
                        return (Err(format!("写后校验失败：期望值转换失败: {e}")), false);
                    }
                },
            };
            let got = match &typed {
                WriteData::Bit(_) => match resp.to_bit() {
                    Ok(b) => SampleValue::Bool(b),
                    Err(e) => {
                        verify_metrics.record_fail(verify_started.elapsed());
                        return (
                            Err(format!(
                                "写后校验失败：位读响应无效: {e}（写入已发出，PLC 状态未知）"
                            )),
                            true,
                        );
                    }
                },
                WriteData::Words(_) => match resp.to_words() {
                    Ok(words) => match words_to_value(&words, spec.kind, cfg.word_order) {
                        Ok(v) => v,
                        Err(e) => {
                            verify_metrics.record_fail(verify_started.elapsed());
                            return (
                                Err(format!(
                                    "写后校验失败：读回值转换失败: {e}（写入已发出，PLC 状态未知）"
                                )),
                                false,
                            );
                        }
                    },
                    Err(e) => {
                        verify_metrics.record_fail(verify_started.elapsed());
                        return (
                            Err(format!(
                                "写后校验失败：读响应转字失败: {e}（写入已发出，PLC 状态未知）"
                            )),
                            true,
                        );
                    }
                },
            };
            let outcome = crate::plugin::write_verify::verify_value(
                &expected,
                &got,
                crate::plugin::write_verify::DEFAULT_FLOAT_RTOL,
            );
            if !outcome.is_match() {
                verify_metrics.record_fail(verify_started.elapsed());
                let reason = outcome.mismatch_reason().unwrap_or("读回不一致");
                return (
                    Err(format!(
                        "写后校验失败：{}:{} {reason}（写入已发出，PLC 状态未知）",
                        spec.area, spec.word
                    )),
                    false,
                );
            }
            verify_metrics.record_ok(verify_started.elapsed());
            (Ok(()), false)
        }
        Err(RespErr::Biz(e)) => (
            Err(format!("写 {}:{} 失败: {e}", spec.area, spec.word)),
            false,
        ),
        Err(RespErr::Conn(e)) => (
            Err(format!("写 {}:{} 失败: {e}", spec.area, spec.word)),
            true,
        ),
    }
}

async fn send_device_sample(
    tx: &SampleSender,
    hwid: &crate::types::Hwid,
    devid: &str,
    values: BTreeMap<String, SampleValue>,
) -> bool {
    if values.is_empty() {
        return true;
    }
    let sample = Sample {
        hwid: hwid.clone(),
        devid: devid.to_string(),
        values,
        timestamp: chrono::Local::now().timestamp(),
        quality: BTreeMap::new(),
    };
    tx.send(sample).await.is_ok()
}

#[async_trait]
impl Source for FinsClient {
    fn name(&self) -> &'static str {
        "finsClient"
    }

    async fn run(
        &self,
        ctx: HostContext,
        inst: crate::types::InstConfig,
        tx: SampleSender,
        mut cmd_rx: mpsc::Receiver<CtlMessage>,
        token: CancellationToken,
    ) {
        let inst_id = inst.inst_id.clone();
        let cfg = match parse_cfg(&inst.app_config) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("[finsClient] inst {inst_id} bad config: {e}");
                return;
            }
        };
        let (expanded, acl) = match crate::model::expand::expand_with_acl(&ctx.lux, &inst.devices)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("[finsClient] inst {inst_id} 绑定展开失败（设备未注册？）: {e}");
                return;
            }
        };
        let devices = build_devices(&expanded, inst_id.as_str(), cfg.max_merge_gap);
        let write_index = WriteIndex::build(&devices, &acl);
        ctx.ctl_registry.declare_write_ack(inst_id.as_str());

        let period = Duration::from_secs(cfg.period_secs);
        let phase = Duration::from_millis(crate::ticker::phase_ms(inst_id.as_str(), period));
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + phase, period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut tracker =
            crate::plugin::stat_tracker::StatTracker::new(inst_id.to_string(), ctx.lux.clone());
        let mut flush_ticker = crate::plugin::stat_tracker::flush_ticker(inst_id.as_str());
        let mut status_log_ticker =
            crate::plugin::stat_tracker::status_log_ticker(inst_id.as_str());
        tracker.flush().await;

        let mut link: Option<FinsLink> = None;
        let mut sid: u8 = 0;
        let mut point_bad: u64 = 0;
        let mut reconnects: u64 = 0;
        // T2.5：写后回读观测（失败/超时分类/耗时，进 stat extra）。
        let mut verify_metrics = crate::plugin::write_verify::VerifyMetrics::default();

        loop {
            tokio::select! {
                _ = token.cancelled() => {
                    tracing::info!("[finsClient] inst {inst_id} stopping");
                    break;
                }
                msg = cmd_rx.recv() => {
                    let Some(m) = msg else { break };
                    let (result, drop_conn) = if m.cmd == "write" {
                        let write = handle_write(
                            link.as_mut(),
                            &mut sid,
                            &m.data,
                            &m.devid,
                            &write_index,
                            &cfg,
                            &mut verify_metrics,
                        );
                        tokio::pin!(write);
                        tokio::select! {
                            r = &mut write => r,
                            _ = token.cancelled() => {
                                tracing::warn!(
                                    "[finsClient] inst {inst_id} 停机中断写命令 request_id={:?}",
                                    m.request_id
                                );
                                ctx.ctl_registry.finish_write(
                                    m.request_id.as_deref(),
                                    Err("实例停止，写命令已中断（结果未知）".to_string()),
                                );
                                break;
                            }
                        }
                    } else {
                        (Err(format!("实例不支持命令 '{}'（仅 write）", m.cmd)), false)
                    };
                    if let Err(e) = &result {
                        tracing::warn!(
                            "[finsClient] inst {inst_id} cmd {} devid {} 失败: {e}",
                            m.cmd, m.devid
                        );
                    }
                    if drop_conn {
                        link = None;
                    }
                    verify_metrics.apply(&mut tracker);
                    ctx.ctl_registry.finish_write(m.request_id.as_deref(), result);
                }
                _ = status_log_ticker.tick() => {
                    tracing::info!(
                        "[finsClient] inst {inst_id} 运行状态: session={} health={} ticks={} fails={} point_bad={} reconnects={}",
                        if link.is_some() { "connected" } else { "disconnected" },
                        tracker.status(),
                        tracker.tick_count(),
                        tracker.fail_count(),
                        point_bad,
                        reconnects,
                    );
                }
                _ = flush_ticker.tick() => {
                    tracker.flush_if_due().await;
                }
                _ = ticker.tick() => {
                    let tick_started = std::time::Instant::now();
                    if link.is_none() {
                        let conn =
                            FinsLink::connect(&cfg, cfg.io_timeout(), inst_id.as_str(), &ctx.trace_registry);
                        tokio::pin!(conn);
                        let conn = tokio::select! {
                            r = &mut conn => r,
                            _ = token.cancelled() => {
                                tracing::info!("[finsClient] inst {inst_id} 停机中断建连");
                                break;
                            }
                        };
                        match conn {
                            Ok(l) => {
                                reconnects += 1;
                                tracker.extra_insert("reconnect_count", serde_json::json!(reconnects));
                                tracing::info!(
                                    "[finsClient] inst {inst_id} connected {}:{} ({:?})",
                                    cfg.host, cfg.port, cfg.transport
                                );
                                link = Some(l);
                            }
                            Err(e) => {
                                tracker.tick_fail(&format!("connect failed: {e}"));
                                tracing::warn!("[finsClient] inst {inst_id} connect failed: {e}");
                                if tracker.should_flush() { tracker.flush().await; }
                                continue;
                            }
                        }
                    }
                    let l = match link.as_mut() { Some(l) => l, None => continue };
                    let mut tick_ok = true;
                    let mut conn_lost = false;
                    for dev in &devices {
                        let mut values = BTreeMap::new();
                        for plan in &dev.plans {
                            match execute_plan(l, &cfg, &mut sid, plan).await {
                                Ok(items) => {
                                    for (field, res) in items {
                                        match res {
                                            Ok(v) => { values.insert(field, v); }
                                            Err(e) => {
                                                point_bad += 1;
                                                tracing::warn!(
                                                    "[finsClient] inst {inst_id} dev {} 点 '{field}' 取值失败: {e}（坏值累计 {point_bad}）",
                                                    dev.devid
                                                );
                                                values.insert(field, SampleValue::Null);
                                            }
                                        }
                                    }
                                }
                                Err(RespErr::Conn(reason)) => {
                                    tracing::warn!("[finsClient] inst {inst_id} 连接失效: {reason}");
                                    conn_lost = true;
                                    break;
                                }
                                Err(RespErr::Biz(reason)) => {
                                    tick_ok = false;
                                    let fields = plan.fields();
                                    point_bad += fields.len() as u64;
                                    tracing::warn!(
                                        "[finsClient] inst {inst_id} dev {} 读段失败，本段 {} 点标 Null: {reason}",
                                        dev.devid,
                                        fields.len()
                                    );
                                    for field in fields {
                                        values.insert(field.to_string(), SampleValue::Null);
                                    }
                                }
                            }
                        }
                        if conn_lost {
                            for plan in &dev.plans {
                                for field in plan.fields() {
                                    values.entry(field.to_string()).or_insert(SampleValue::Null);
                                }
                            }
                            let _ = send_device_sample(&tx, &ctx.hwid, &dev.devid, values).await;
                            break;
                        }
                        if !send_device_sample(&tx, &ctx.hwid, &dev.devid, values).await {
                            tick_ok = false;
                            break;
                        }
                    }
                    if conn_lost {
                        tick_ok = false;
                        tracker.tick_fail("connection lost");
                        link = None;
                    }
                    if tick_ok {
                        tracker.tick_ok(tick_started.elapsed().as_millis() as u64);
                    }
                    if point_bad > 0 {
                        tracker.extra_insert("point_bad_count", serde_json::json!(point_bad));
                    }
                    if tracker.should_flush() { tracker.flush().await; }
                }
            }
        }

        if let Some(mut l) = link.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), l.shutdown()).await;
        }
        tracker.set_status("stopped");
        tracker.flush().await;
        tracing::info!("[finsClient] inst {inst_id} exited");
    }
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "finsClient",
        create: || Box::new(FinsClient),
        trace: crate::plugin::registry::TraceKind::Raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ps(field: &str, addr: &str) -> PointSpec {
        PointSpec {
            field: field.to_string(),
            spec: address::parse(addr).unwrap(),
        }
    }

    #[test]
    fn parse_cfg_defaults() {
        let c = parse_cfg(&json!({"endpoint": "127.0.0.1"})).unwrap();
        assert_eq!(c.host, "127.0.0.1");
        assert_eq!(c.port, 9600);
        assert_eq!(c.transport, Transport::Udp);
        assert_eq!(c.dest, NodeAddress::new(0, 1, 0));
        assert_eq!(c.src, NodeAddress::new(0, 0, 0));
        assert_eq!(c.period_secs, 2);
        assert_eq!(c.timeout_ms, 2000);
        assert_eq!(c.word_order, WordOrder::LowHigh);
        assert_eq!(c.max_merge_gap, 16, "合并空洞缺省 16（兼容既有行为）");
        assert!(!c.verify_write, "verify_write 缺省关闭（T2.3）");
        let c = parse_cfg(&json!({"endpoint": "h", "max_merge_gap": 0})).unwrap();
        assert_eq!(c.max_merge_gap, 0, "可配置为不合并");
    }

    #[test]
    fn parse_cfg_tcp_and_word_order() {
        let c = parse_cfg(&json!({
            "endpoint": "127.0.0.1:9601",
            "transport": "TCP",
            "dest_node": 7,
            "dest_network": 1,
            "dest_unit": 2,
            "src_node": 3,
            "word_order": "high_low",
            "verify_write": true
        }))
        .unwrap();
        assert_eq!(c.port, 9601);
        assert_eq!(c.transport, Transport::Tcp);
        assert_eq!(c.dest, NodeAddress::new(1, 7, 2));
        assert_eq!(c.src, NodeAddress::new(0, 3, 0));
        assert_eq!(c.word_order, WordOrder::HighLow);
        assert!(c.verify_write);
    }

    #[test]
    fn parse_cfg_rejects_bad_values() {
        assert!(parse_cfg(&json!({})).is_err(), "endpoint 必填");
        assert!(parse_cfg(&json!({"endpoint": "h", "transport": "sctp"})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "h", "dest_node": 255})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "h", "word_order": "nope"})).is_err());
    }

    #[test]
    fn plan_merges_contiguous_and_nearby_words() {
        let plans = plan_reads(
            &[ps("a", "fins:DM:100:u16"), ps("b", "fins:DM:102:u16")],
            DEFAULT_MAX_MERGE_GAP,
        );
        assert_eq!(plans.len(), 1);
        match &plans[0] {
            ReadPlan::Words {
                start,
                count,
                members,
                ..
            } => {
                assert_eq!((*start, *count), (100, 3), "空洞 1 字仍合并");
                assert_eq!(members.len(), 2);
            }
            other => panic!("应为字段: {other:?}"),
        }
    }

    #[test]
    fn plan_splits_far_apart_words_and_keeps_bit_separate() {
        let plans = plan_reads(
            &[
                ps("a", "fins:DM:100:u16"),
                ps("b", "fins:DM:200:u16"),
                ps("p", "fins:CIO:0.5:bool"),
            ],
            DEFAULT_MAX_MERGE_GAP,
        );
        assert_eq!(plans.len(), 3, "DM100 / DM200 / 位点各一段");
        assert!(plans
            .iter()
            .any(|p| matches!(p, ReadPlan::Bit(p) if p.field == "p")));
    }

    #[test]
    fn plan_dword_occupies_two_words() {
        let plans = plan_reads(
            &[ps("w", "fins:DM:110:f32"), ps("t", "fins:DM:112:u16")],
            DEFAULT_MAX_MERGE_GAP,
        );
        assert_eq!(plans.len(), 1);
        match &plans[0] {
            ReadPlan::Words { start, count, .. } => assert_eq!((*start, *count), (110, 3)),
            other => panic!("应为字段: {other:?}"),
        }
    }

    #[test]
    fn plan_splits_at_library_word_limit() {
        let points: Vec<PointSpec> = (0..701)
            .map(|i| ps(&format!("p{i}"), &format!("fins:DM:{i}:u16")))
            .collect();
        let plans = plan_reads(&points, DEFAULT_MAX_MERGE_GAP);
        assert_eq!(plans.len(), 2, "701 点必须按 700 上限切两段");
        match (&plans[0], &plans[1]) {
            (ReadPlan::Words { count: c0, .. }, ReadPlan::Words { count: c1, .. }) => {
                assert_eq!((*c0, *c1), (700, 1))
            }
            other => panic!("应为两个字段: {other:?}"),
        }
    }

    #[test]
    fn write_index_resolves_tag_and_addr() {
        let idx = WriteIndex::build(
            &[DevPoints {
                devid: "devF".into(),
                plans: plan_reads(
                    &[
                        ps("setp", "fins:DM:200:u16"),
                        ps("pump", "fins:CIO:0.5:bool"),
                    ],
                    DEFAULT_MAX_MERGE_GAP,
                ),
            }],
            &crate::model::expand::WriteAcl::default(),
        );
        assert_eq!(idx.resolve_tag("devF", "setp").unwrap().word, 200);
        let spec = idx
            .resolve_addr(MemoryArea::DM, 200, None)
            .expect("按地址命中");
        assert_eq!(spec.kind, Kind::U16);
        assert!(idx.resolve_addr(MemoryArea::DM, 300, None).is_err());
        assert!(idx.resolve_tag("devF", "nope").is_err());
    }

    /// T2.4：rw=r 的 tag 与地址都拒写。
    #[test]
    fn write_index_rejects_readonly_tag_and_addr() {
        let mut acl = crate::model::expand::WriteAcl::default();
        acl.insert("devF", "setp", crate::model::types::TagRw::R);
        let idx = WriteIndex::build(
            &[DevPoints {
                devid: "devF".into(),
                plans: plan_reads(&[ps("setp", "fins:DM:200:u16")], DEFAULT_MAX_MERGE_GAP),
            }],
            &acl,
        );
        assert!(idx
            .resolve_tag("devF", "setp")
            .unwrap_err()
            .contains("rw=r"));
        assert!(idx
            .resolve_addr(MemoryArea::DM, 200, None)
            .unwrap_err()
            .contains("rw=r"));
    }

    #[test]
    fn convert_value_is_strict_and_respects_word_order() {
        let u16s = address::parse("fins:DM:200:u16").unwrap();
        assert_eq!(
            convert_value(&u16s, &json!(4321), WordOrder::LowHigh).unwrap(),
            WriteData::Words(vec![4321])
        );
        assert!(convert_value(&u16s, &json!(65536), WordOrder::LowHigh).is_err());
        let u32s = address::parse("fins:DM:210:u32").unwrap();
        assert_eq!(
            convert_value(&u32s, &json!(0x1234_5678u32), WordOrder::LowHigh).unwrap(),
            WriteData::Words(vec![0x5678, 0x1234])
        );
        assert_eq!(
            convert_value(&u32s, &json!(0x1234_5678u32), WordOrder::HighLow).unwrap(),
            WriteData::Words(vec![0x1234, 0x5678])
        );
        let bit = address::parse("fins:CIO:0.5:bool").unwrap();
        assert_eq!(
            convert_value(&bit, &json!(1), WordOrder::LowHigh).unwrap(),
            WriteData::Bit(true)
        );
        assert!(convert_value(&bit, &json!(2), WordOrder::LowHigh).is_err());
    }

    /// R6 回归：`max_merge_gap` 可配——0 表示不合并，每点独立成段。
    ///
    /// 真实 PLC 上不可读的空洞地址会让**整段**读被拒，连累同段所有点；
    /// simulator 的 extent 是上界（空洞读回 0），所以该风险在 e2e 上测不到。
    #[test]
    fn merge_gap_is_configurable() {
        let pts = [ps("a", "fins:DM:100:u16"), ps("b", "fins:DM:102:u16")];
        // 缺省 16：空洞 1 字合并。
        let merged = plan_reads(&pts, DEFAULT_MAX_MERGE_GAP);
        assert_eq!(merged.len(), 1, "缺省档相邻点应合并");
        // 0：不合并。
        let split = plan_reads(&pts, 0);
        assert_eq!(split.len(), 2, "max_merge_gap=0 时不得合并");
        // 恰好等于阈值仍合并，超一即分。
        assert_eq!(plan_reads(&pts, 1).len(), 1);
        assert_eq!(
            plan_reads(&[ps("a", "fins:DM:100:u16"), ps("b", "fins:DM:102:u16")], 0).len(),
            2
        );
    }

    /// R2 回归：TCP 档节点必须来自握手，UDP 档来自配置。
    #[test]
    fn command_nodes_come_from_handshake_on_tcp() {
        let tcp_cfg = parse_cfg(&json!({
            "endpoint": "127.0.0.1:9600", "transport": "tcp", "dest_node": 1,
        }))
        .unwrap();
        assert_eq!(tcp_cfg.src.node, 0, "配置缺省源节点为 0");
        let (dest, src) = command_nodes(&tcp_cfg, Some((254, 1)));
        assert_eq!(src.node, 254, "TCP 源节点必须是握手分配值，而非配置缺省 0");
        assert_eq!(dest.node, 1);

        let udp_cfg = parse_cfg(&json!({
            "endpoint": "127.0.0.1:9600", "transport": "udp",
            "dest_node": 7, "src_node": 3,
        }))
        .unwrap();
        let (dest, src) = command_nodes(&udp_cfg, None);
        assert_eq!((dest.node, src.node), (7, 3), "UDP 档两者都用配置值");
    }

    /// 开关开启档：`fins` feature 打开时 `finsClient` 必须在注册表里
    /// （关闭方向的优雅降级由 `tests/feature_gate_e2e.rs` 覆盖）。
    #[test]
    fn registered_when_feature_enabled() {
        const WANT: &str = "finsClient";
        let names = crate::plugin::registry::source_names();
        assert!(
            names.contains(&WANT),
            "带 fins feature 构建应注册 {WANT}，实际: {names:?}"
        );
    }

    /// R8：TCP 建连成功但对端不回 node-address 握手时，必须在建连预算内失败。
    #[tokio::test]
    async fn tcp_handshake_times_out() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (_sock, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let cfg = parse_cfg(&json!({
            "endpoint": addr.to_string(), "transport": "tcp", "timeout_ms": 100
        }))
        .unwrap();
        let started = std::time::Instant::now();
        let err = match FinsLink::connect(
            &cfg,
            Duration::from_millis(100),
            "t",
            &crate::io_trace::TraceRegistry::new(),
        )
        .await
        {
            Err(e) => e,
            Ok(_) => panic!("对端不回握手必须超时失败"),
        };
        assert!(err.contains("超时"), "错误应说明建连超时，实际: {err}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "握手超时耗时 {:?}",
            started.elapsed()
        );
        server.abort();
    }
}
