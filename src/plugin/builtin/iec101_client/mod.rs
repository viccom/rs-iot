//! IEC 60870-5-101 南向采集插件（`iec101Client`）。
//!
//! 串口 FT1.2 **非平衡主站**：链路由 [`Cs101Link`] 的 sans-I/O 状态机驱动，
//! 插件自管 Protocol 循环（`handle_timeout` + `poll_output` 排空 + 非阻塞读）。
//! 读方向含总召与自发上送；写方向覆盖七类非时标命令（45–51）与可选 SBO；
//! 另有对时（C_CS_NA_1，`cmd="clock_sync"`）与断链重连。
//! 写确认语义（T2.3）：以 `ActCon` 为业务确认，**不主动回读**——101 的读回依赖
//! GI/自发上送，不能假定对端立即回显。
//!
//! **不要用 `iec60870` 的 `tokio` feature 找 101 异步客户端**：该 feature 的
//! 高层 station 只覆盖 104（`tokio_station.rs` 只引 `Cs104Link`）；101 侧只有
//! 阻塞 `BlockingDriver`/`SerialTransport`。上面这条自管循环就是本插件选定的
//! 路线（设计 §4.2，探针 240 帧 0 错验证）。

mod asdu;
mod points;
mod write;

use crate::host::HostContext;
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::traits::Source;
use crate::types::{CtlMessage, Sample, SampleValue};
use async_trait::async_trait;
use iec60870::asdu::Profile;
use iec60870::cs101::LinkAddress;
use iec60870::cs101::{AddressWidth, Class, Config as Cs101Config, Cs101Link, Event as LinkEvent};
use iec60870::driver::Output;
use iec60870::Asdu;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_serial::SerialPortBuilderExt;
use tokio_util::sync::CancellationToken;

/// 采集插件（注册名 `iec101Client`）。
#[derive(Debug)]
pub struct Iec101Client;

/// 插件配置（`app_config` JSON）。
#[derive(Debug, Clone)]
pub(crate) struct Iec101Cfg {
    serial: String,
    baud: u32,
    data_bits: u8,
    parity: SerialParity,
    stop_bits: u8,
    link_addr: u16,
    link_addr_width: u8,
    ca: u16,
    cot_width: u8,
    ca_width: u8,
    ioa_width: u8,
    response_timeout_ms: u64,
    retries: u8,
    poll_interval_ms: u64,
    reset_interval_s: u64,
    char_timeout_ms: u64,
    gi_on_start: bool,
    gi_interval_secs: u64,
    select_before_operate: bool,
    reconnect_secs: u64,
    clock_sync_on_start: bool,
}

/// 串口校验位（FT1.2 惯例 even）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SerialParity {
    None,
    Even,
    Odd,
}

impl Iec101Cfg {
    fn io_timeout(&self) -> Duration {
        Duration::from_millis(self.response_timeout_ms)
    }
}

pub(crate) fn parse_cfg(app: &serde_json::Value) -> Result<Iec101Cfg, String> {
    let serial = app
        .get("serial")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "app_config.serial missing（串口路径或 tcp://host:port）".to_string())?
        .to_string();
    let baud = app
        .get("baud")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(9600);
    if !(300..=4_000_000).contains(&baud) {
        return Err(format!("baud={baud} 超出 300..=4000000"));
    }
    let data_bits = app
        .get("data_bits")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(8);
    if !(5..=8).contains(&data_bits) {
        return Err(format!("data_bits={data_bits} 非法（只支持 5..=8）"));
    }
    let parity = match app
        .get("parity")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("even")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "none" => SerialParity::None,
        "even" => SerialParity::Even,
        "odd" => SerialParity::Odd,
        other => return Err(format!("parity='{other}' 非法（none/even/odd）")),
    };
    let stop_bits = app
        .get("stop_bits")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if !(1..=2).contains(&stop_bits) {
        return Err(format!("stop_bits={stop_bits} 非法（只支持 1/2）"));
    }
    let link_addr_width = app
        .get("link_addr_width")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if !(1..=2).contains(&link_addr_width) {
        return Err(format!(
            "link_addr_width={link_addr_width} 非法（只支持 1/2）"
        ));
    }
    let link_addr = app
        .get("link_addr")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if link_addr > u64::from(u16::MAX) {
        return Err(format!("link_addr={link_addr} 超出 u16"));
    }
    if link_addr_width == 1 && link_addr > 0xFF {
        return Err(format!(
            "link_addr={link_addr} 超出单字节链路地址（link_addr_width=1）"
        ));
    }
    let ca_width = app
        .get("ca_width")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if !(1..=2).contains(&ca_width) {
        return Err(format!("ca_width={ca_width} 非法（只支持 1/2）"));
    }
    let ca = app
        .get("ca")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if ca > u64::from(u16::MAX) {
        return Err(format!("ca={ca} 超出 u16"));
    }
    if ca_width == 1 && ca > 0xFF {
        return Err(format!("ca={ca} 超出单字节公共地址（ca_width=1）"));
    }
    let cot_width = app
        .get("cot_width")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(2);
    if !(1..=2).contains(&cot_width) {
        return Err(format!("cot_width={cot_width} 非法（只支持 1/2）"));
    }
    let ioa_width = app
        .get("ioa_width")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(3);
    if !(1..=3).contains(&ioa_width) {
        return Err(format!("ioa_width={ioa_width} 非法（只支持 1/2/3）"));
    }
    let response_timeout_ms = app
        .get("response_timeout_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(500)
        .clamp(100, 60_000);
    let retries = app
        .get("retries")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(3);
    if retries > 20 {
        return Err(format!("retries={retries} 超出 0..=20"));
    }
    let poll_interval_ms = app
        .get("poll_interval_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(100)
        .clamp(10, 10_000);
    let reset_interval_s = app
        .get("reset_interval_s")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 86_400);
    let char_timeout_ms = app
        .get("char_timeout_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(300)
        .clamp(50, 5_000);
    let gi_on_start = app
        .get("gi_on_start")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let gi_interval_secs = app
        .get("gi_interval_secs")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let select_before_operate = app
        .get("select_before_operate")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let reconnect_secs = app
        .get("reconnect_secs")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(2)
        .clamp(1, 3_600);
    let clock_sync_on_start = app
        .get("clock_sync_on_start")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok(Iec101Cfg {
        serial,
        baud: baud as u32,
        data_bits: data_bits as u8,
        parity,
        stop_bits: stop_bits as u8,
        link_addr: link_addr as u16,
        link_addr_width: link_addr_width as u8,
        ca: ca as u16,
        cot_width: cot_width as u8,
        ca_width: ca_width as u8,
        ioa_width: ioa_width as u8,
        response_timeout_ms,
        retries: retries as u8,
        poll_interval_ms,
        reset_interval_s,
        char_timeout_ms,
        gi_on_start,
        gi_interval_secs,
        select_before_operate,
        reconnect_secs,
        clock_sync_on_start,
    })
}

fn cs101_config(cfg: &Iec101Cfg) -> Cs101Config {
    Cs101Config {
        address_width: if cfg.link_addr_width == 2 {
            AddressWidth::Two
        } else {
            AddressWidth::One
        },
        response_timeout: cfg.io_timeout(),
        retries: cfg.retries,
        poll_interval: Duration::from_millis(cfg.poll_interval_ms),
        reset_interval: Duration::from_secs(cfg.reset_interval_s),
        char_timeout: Duration::from_millis(cfg.char_timeout_ms),
        ..Cs101Config::default()
    }
}

#[derive(Debug, Clone)]
struct PointSpec {
    field: String,
    ca: u16,
    ioa: u32,
    kind: points::PointType,
}

struct DevPoints {
    devid: String,
    points: Vec<PointSpec>,
}

fn build_devices(expanded: &[crate::types::DeviceSpec], inst_id: &str) -> Vec<DevPoints> {
    let mut out = Vec::with_capacity(expanded.len());
    for dev in expanded {
        let mut points = Vec::with_capacity(dev.children.len());
        for c in &dev.children {
            let field = if c.label.is_empty() {
                c.value.clone()
            } else {
                c.label.clone()
            };
            match points::parse(&c.value) {
                Ok(p) => points.push(PointSpec {
                    field,
                    ca: p.ca,
                    ioa: p.ioa,
                    kind: p.kind,
                }),
                Err(e) => tracing::warn!(
                    "[iec101Client] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 非法，跳过: {e}",
                    dev.value,
                    c.value
                ),
            }
        }
        out.push(DevPoints {
            devid: dev.value.clone(),
            points,
        });
    }
    out
}

/// `(ca, ioa, type_id)` → [(devid, field)]：入站事件按点表索引落到设备。
#[derive(Debug, Default)]
struct PointIndex {
    map: HashMap<(u16, u32, u8), Vec<(String, String)>>,
}

impl PointIndex {
    fn build(devices: &[DevPoints]) -> Self {
        let mut idx = Self::default();
        for dev in devices {
            for p in &dev.points {
                idx.map
                    .entry((p.ca, p.ioa, p.kind.type_id().0))
                    .or_default()
                    .push((dev.devid.clone(), p.field.clone()));
            }
        }
        idx
    }

    fn hits(&self, p: &points::PointUpdate) -> Option<&[(String, String)]> {
        self.map.get(&(p.ca, p.ioa, p.tid.0)).map(Vec::as_slice)
    }
}

/// 写目标索引（§4.6）：启动期建好；设备内重名或全表多义都拒绝。
#[derive(Debug, Default)]
struct WriteIndex {
    entries: Vec<WriteEntry>,
    by_tag: HashMap<String, Vec<usize>>,
    by_addr: HashMap<(u16, u32, points::PointType), Vec<usize>>,
}

#[derive(Debug, Clone)]
struct WriteEntry {
    devid: String,
    field: String,
    ca: u16,
    ioa: u32,
    kind: points::PointType,
    /// T2.4：模型写权限；rw=r 时拒绝写入。
    rw: crate::model::types::TagRw,
}

impl WriteIndex {
    fn build(devices: &[DevPoints], acl: &crate::model::expand::WriteAcl) -> Self {
        let mut idx = Self::default();
        for dev in devices {
            for p in &dev.points {
                let i = idx.entries.len();
                idx.entries.push(WriteEntry {
                    devid: dev.devid.clone(),
                    field: p.field.clone(),
                    ca: p.ca,
                    ioa: p.ioa,
                    kind: p.kind,
                    rw: acl
                        .get(&dev.devid, &p.field)
                        .unwrap_or(crate::model::types::TagRw::Rw),
                });
                idx.by_tag.entry(p.field.clone()).or_default().push(i);
                idx.by_addr
                    .entry((p.ca, p.ioa, p.kind))
                    .or_default()
                    .push(i);
            }
        }
        idx
    }

    fn resolve_tag(&self, devid: &str, tag: &str) -> Result<WriteEntry, String> {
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
                        "写命令 tag '{tag}' 在设备 {devid} 不存在，且全表有 {} 处同名点位，无法确定目标",
                        hits.len()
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
        if self.entries[pick].rw == crate::model::types::TagRw::R {
            return Err(format!(
                "写命令 tag '{tag}' 在设备 {} 为只读（rw=r），拒绝写入",
                self.entries[pick].devid
            ));
        }
        Ok(self.entries[pick].clone())
    }

    fn resolve_addr(&self, addr: points::PointAddr) -> Result<WriteEntry, String> {
        match self
            .by_addr
            .get(&(addr.ca, addr.ioa, addr.kind))
            .map(Vec::as_slice)
        {
            None | Some([]) => Err(format!(
                "写命令地址 ca={} ioa={} 不在点表中（未配置为采集点，拒绝写）",
                addr.ca, addr.ioa
            )),
            Some([i]) => {
                if self.entries[*i].rw == crate::model::types::TagRw::R {
                    return Err(format!(
                        "写命令地址 ca={} ioa={} 在设备 {} 为只读（rw=r），拒绝写入",
                        addr.ca, addr.ioa, self.entries[*i].devid
                    ));
                }
                Ok(self.entries[*i].clone())
            }
            Some(hits) => Err(format!(
                "写命令地址 ca={} ioa={} 在点表中重复 {} 处，无法确定目标",
                addr.ca,
                addr.ioa,
                hits.len()
            )),
        }
    }
}

fn resolve_target(
    req: &serde_json::Value,
    devid: &str,
    index: &WriteIndex,
) -> Result<WriteEntry, String> {
    if let Some(raw) = req.get("address").and_then(|v| v.as_str()) {
        let addr = points::parse(raw).map_err(|e| format!("写命令 address '{raw}' 非法: {e}"))?;
        return index.resolve_addr(addr);
    }
    let tag = req.get("tag").and_then(|v| v.as_str()).ok_or_else(|| {
        "写命令缺少 address/tag（HMI 发 tag=点位显示名，原生客户端发 address）".to_string()
    })?;
    index.resolve_tag(devid, tag)
}

/// 一条待完成的下行操作（同一时刻只允许一条）。
enum PendingOp {
    Write(PendingWrite),
    Clock(PendingClock),
}

struct PendingWrite {
    ca: u16,
    ioa: u32,
    stage: WriteStage,
    payload: write::CommandPayload,
    field: String,
    request_id: Option<String>,
    deadline: tokio::time::Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteStage {
    Select,
    Execute,
}

struct PendingClock {
    ca: u16,
    request_id: Option<String>,
    deadline: tokio::time::Instant,
}

impl PendingOp {
    fn deadline(&self) -> tokio::time::Instant {
        match self {
            Self::Write(p) => p.deadline,
            Self::Clock(p) => p.deadline,
        }
    }
}

fn finish_pending(op: PendingOp, result: Result<(), String>, ctx: &HostContext) {
    let (request_id, result) = match op {
        PendingOp::Write(p) => (p.request_id, result),
        PendingOp::Clock(p) => (p.request_id, result),
    };
    ctx.ctl_registry.finish_write(request_id.as_deref(), result);
}

/// 链路传输的抽象：串口（tokio-serial）或 `tcp://` 终端服务器。
trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncReadWrite for T {}

async fn open_transport(
    cfg: &Iec101Cfg,
    inst_id: &str,
    trace_registry: &crate::io_trace::TraceRegistry,
) -> Result<Box<dyn AsyncReadWrite>, String> {
    // 报文 trace（§4.12）：FT1.2 链路是自持 socket/串口的裸报文协议，两条面都包 TraceIo。
    let traced = |io: Box<dyn AsyncReadWrite>| {
        Box::new(crate::io_trace::TraceIo::new(
            io,
            inst_id.to_string(),
            trace_registry.clone(),
        )) as Box<dyn AsyncReadWrite>
    };
    if let Some(rest) = cfg.serial.strip_prefix("tcp://") {
        let stream = tokio::time::timeout(cfg.io_timeout(), tokio::net::TcpStream::connect(rest))
            .await
            .map_err(|_| format!("连接 {rest} 超时（{:?}）", cfg.io_timeout()))?
            .map_err(|e| format!("连接 {rest}: {e}"))?;
        let _ = stream.set_nodelay(true);
        return Ok(traced(Box::new(stream)));
    }
    let builder = tokio_serial::new(&cfg.serial, cfg.baud)
        .data_bits(match cfg.data_bits {
            5 => tokio_serial::DataBits::Five,
            6 => tokio_serial::DataBits::Six,
            7 => tokio_serial::DataBits::Seven,
            _ => tokio_serial::DataBits::Eight,
        })
        .parity(match cfg.parity {
            SerialParity::None => tokio_serial::Parity::None,
            SerialParity::Even => tokio_serial::Parity::Even,
            SerialParity::Odd => tokio_serial::Parity::Odd,
        })
        .stop_bits(if cfg.stop_bits == 2 {
            tokio_serial::StopBits::Two
        } else {
            tokio_serial::StopBits::One
        });
    let stream = builder
        .open_native_async()
        .map_err(|e| format!("打开串口 {}: {e}", cfg.serial))?;
    Ok(traced(Box::new(stream)))
}

fn submit_asdu(
    link: &mut Cs101Link,
    profile: &Profile,
    a: &Asdu,
    now: iec60870::time::Instant,
) -> Result<(), String> {
    let bytes = asdu::encode(a, profile)?;
    link.submit(&bytes, Class::One, now)
        .map_err(|e| format!("ASDU 提交链路失败: {e}"))
}

fn json_to_sample(v: &serde_json::Value) -> SampleValue {
    match v {
        serde_json::Value::Bool(b) => SampleValue::Bool(*b),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(SampleValue::Int)
            .or_else(|| n.as_f64().map(SampleValue::Float))
            .unwrap_or(SampleValue::Null),
        _ => SampleValue::Null,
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

#[derive(Debug, Default)]
struct Counters {
    gi_count: u64,
    gi_con: u64,
    gi_term: u64,
    unknown_updates: u64,
    decode_errors: u64,
    reconnects: u64,
    unconfirmed: u64,
    link_stopped: u64,
}

fn flush_counters(tracker: &mut crate::plugin::stat_tracker::StatTracker, c: &Counters) {
    tracker.extra_insert("gi_count", serde_json::json!(c.gi_count));
    tracker.extra_insert("gi_con", serde_json::json!(c.gi_con));
    tracker.extra_insert("gi_term", serde_json::json!(c.gi_term));
    tracker.extra_insert("unknown_updates", serde_json::json!(c.unknown_updates));
    tracker.extra_insert("decode_errors", serde_json::json!(c.decode_errors));
    tracker.extra_insert("reconnects", serde_json::json!(c.reconnects));
    tracker.extra_insert("unconfirmed", serde_json::json!(c.unconfirmed));
    tracker.extra_insert("link_stopped", serde_json::json!(c.link_stopped));
}

/// 处理一条命令：解析 → 提交链路 → 登记待完成操作。
///
/// 失败命令由本函数直接 `finish_write`（调用方只记日志）。
#[expect(clippy::too_many_arguments)]
fn begin_command(
    link: &mut Cs101Link,
    profile: &Profile,
    cfg: &Iec101Cfg,
    index: &WriteIndex,
    pending: &mut Option<PendingOp>,
    ctx: &HostContext,
    inst_id: &str,
    m: CtlMessage,
    now: iec60870::time::Instant,
) -> Result<(), String> {
    let CtlMessage {
        devid,
        cmd,
        data,
        request_id,
        ..
    } = m;
    if pending.is_some() {
        let e = "上一条命令尚未完成，拒绝并发下发".to_string();
        ctx.ctl_registry
            .finish_write(request_id.as_deref(), Err(e.clone()));
        return Err(e);
    }
    // 先把「命令内容 → 待发 ASDU + 待完成操作」解析完；任何解析错误都要回执，
    // 不能让 REST 端等满超时。
    let prepared: Result<(Asdu, PendingOp), String> = match cmd.as_str() {
        "write" => (|| {
            let req: serde_json::Value =
                serde_json::from_str(&data).map_err(|e| format!("写命令 data 非 JSON: {e}"))?;
            let target = resolve_target(&req, &devid, index)?;
            let value = req
                .get("value")
                .ok_or_else(|| "写命令缺少 value".to_string())?;
            let payload = write::CommandPayload::parse(target.kind, value)?;
            if cfg.select_before_operate && !payload.supports_sbo() {
                return Err(format!(
                    "IEC101 位串命令（bo，IOA {}）没有 S/E 位，无法 select-before-operate；\
                     请对该点关闭 select_before_operate 或改用不要求 SBO 的实例",
                    target.ioa
                ));
            }
            let stage = if cfg.select_before_operate {
                WriteStage::Select
            } else {
                WriteStage::Execute
            };
            let select = matches!(stage, WriteStage::Select);
            tracing::info!(
                "[iec101Client] inst {inst_id} 写命令 {} ca={} ioa={} stage={stage:?}",
                target.field,
                target.ca,
                target.ioa
            );
            Ok((
                payload.build(target.ca, target.ioa, select),
                PendingOp::Write(PendingWrite {
                    ca: target.ca,
                    ioa: target.ioa,
                    stage,
                    payload,
                    field: target.field,
                    request_id: request_id.clone(),
                    deadline: tokio::time::Instant::now() + cfg.io_timeout(),
                }),
            ))
        })(),
        "clock_sync" => (|| {
            let time =
                asdu::now_cp56().ok_or_else(|| "当前时间无法编码为 CP56Time2a".to_string())?;
            tracing::info!(
                "[iec101Client] inst {inst_id} 对时命令已下发（ca={}）",
                cfg.ca
            );
            Ok((
                asdu::clock_sync(cfg.ca, time),
                PendingOp::Clock(PendingClock {
                    ca: cfg.ca,
                    request_id: request_id.clone(),
                    deadline: tokio::time::Instant::now() + cfg.io_timeout(),
                }),
            ))
        })(),
        other => Err(format!("实例不支持命令 '{other}'（仅 write / clock_sync）")),
    };
    match prepared {
        Ok((a, op)) => match submit_asdu(link, profile, &a, now) {
            Ok(()) => {
                *pending = Some(op);
                Ok(())
            }
            Err(e) => {
                ctx.ctl_registry
                    .finish_write(request_id.as_deref(), Err(e.clone()));
                Err(e)
            }
        },
        Err(e) => {
            ctx.ctl_registry
                .finish_write(request_id.as_deref(), Err(e.clone()));
            Err(e)
        }
    }
}

#[expect(clippy::too_many_arguments)]
fn handle_ack(
    pending: &mut Option<PendingOp>,
    ack: points::CommandAck,
    link: &mut Cs101Link,
    profile: &Profile,
    cfg: &Iec101Cfg,
    now: iec60870::time::Instant,
    ctx: &HostContext,
    submitted: &mut bool,
) {
    let Some(PendingOp::Write(pw)) = pending.as_mut() else {
        return;
    };
    if pw.ca != ack.ca || pw.ioa != ack.ioa {
        return;
    }
    // ACTTERM 是 execute-after-select 的第二段收尾，不能当执行确认（否则下一条
    // 命令会把它当成功）。
    if ack.cause == 10 {
        return;
    }
    if pw.stage == WriteStage::Select {
        if ack.negative || ack.cause != 7 {
            let e = format!(
                "IEC101 select 阶段未获正向确认（ca={} IOA {} cause={} P/N={}）",
                ack.ca,
                ack.ioa,
                ack.cause,
                if ack.negative { "N" } else { "P" }
            );
            let op = pending.take().expect("pending checked above");
            finish_pending(op, Err(e), ctx);
            return;
        }
        // select 正向 → 发 execute；execute 的确认/终止随后到。
        let built = pw.payload.build(pw.ca, pw.ioa, false);
        match submit_asdu(link, profile, &built, now) {
            Ok(()) => {
                pw.stage = WriteStage::Execute;
                pw.deadline = tokio::time::Instant::now() + cfg.io_timeout();
                *submitted = true;
            }
            Err(e) => {
                let op = pending.take().expect("pending checked above");
                finish_pending(op, Err(format!("execute 发送失败: {e}")), ctx);
            }
        }
        return;
    }
    // Execute 阶段：COT=7（正向 ActCon）或 P/N=1（负向伪 cause）都完成回执。
    if ack.negative {
        let e = format!(
            "IEC101 负确认（ca={} IOA {} cause={}）：对端拒绝执行",
            ack.ca, ack.ioa, ack.cause
        );
        let op = pending.take().expect("pending checked above");
        finish_pending(op, Err(e), ctx);
    } else if ack.cause == 7 {
        let op = pending.take().expect("pending checked above");
        finish_pending(op, Ok(()), ctx);
    }
}

fn handle_clock_ack(pending: &mut Option<PendingOp>, ca: u16, negative: bool, ctx: &HostContext) {
    let Some(PendingOp::Clock(pc)) = pending.as_ref() else {
        return;
    };
    if pc.ca != ca {
        return;
    }
    let op = pending.take().expect("pending checked above");
    if negative {
        finish_pending(op, Err(format!("对时被拒绝（ca={ca}）")), ctx);
    } else {
        finish_pending(op, Ok(()), ctx);
    }
}

#[async_trait]
impl Source for Iec101Client {
    fn name(&self) -> &'static str {
        "iec101Client"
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
                tracing::warn!("[iec101Client] inst {inst_id} bad config: {e}");
                return;
            }
        };
        let (expanded, acl) = match crate::model::expand::expand_with_acl(&ctx.lux, &inst.devices)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("[iec101Client] inst {inst_id} 绑定展开失败（设备未注册？）: {e}");
                return;
            }
        };
        let devices = build_devices(&expanded, inst_id.as_str());
        let index = PointIndex::build(&devices);
        let write_index = WriteIndex::build(&devices, &acl);
        let profile = match points::profile_of(cfg.cot_width, cfg.ca_width, cfg.ioa_width) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!("[iec101Client] inst {inst_id} bad ASDU profile: {e}");
                return;
            }
        };
        ctx.ctl_registry.declare_write_ack(inst_id.as_str());

        let mut tracker =
            crate::plugin::stat_tracker::StatTracker::new(inst_id.to_string(), ctx.lux.clone());
        let mut flush_ticker = crate::plugin::stat_tracker::flush_ticker(inst_id.as_str());
        let mut status_log_ticker =
            crate::plugin::stat_tracker::status_log_ticker(inst_id.as_str());
        tracker.flush().await;

        let t0 = std::time::Instant::now();
        let now = || iec60870::time::Instant::from_nanos(t0.elapsed().as_nanos() as u64);

        let mut counters = Counters::default();
        let mut pending: Option<PendingOp> = None;
        let mut ever_connected = false;
        let mut cmd_closed = false;

        'outer: loop {
            if token.is_cancelled() {
                break;
            }
            let mut port = match open_transport(&cfg, inst_id.as_str(), &ctx.trace_registry).await {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!("[iec101Client] inst {inst_id} 打开链路失败: {e}");
                    tokio::select! {
                        _ = token.cancelled() => break 'outer,
                        _ = tokio::time::sleep(Duration::from_secs(cfg.reconnect_secs)) => continue 'outer,
                    }
                }
            };
            if ever_connected {
                counters.reconnects += 1;
                // 重连是低频运维事件：立刻落盘，避免计数在 30s 刷新窗口内不可见。
                flush_counters(&mut tracker, &counters);
                tracker.flush().await;
                tracing::info!(
                    "[iec101Client] inst {inst_id} 链路重连（第 {} 次）",
                    counters.reconnects
                );
            } else {
                ever_connected = true;
            }
            let mut link =
                match Cs101Link::primary(&[LinkAddress(cfg.link_addr)], cs101_config(&cfg)) {
                    Ok(l) => l,
                    Err(e) => {
                        tracing::error!("[iec101Client] inst {inst_id} 链路参数非法: {e}");
                        break 'outer;
                    }
                };

            let mut buf = [0u8; 512];
            let mut next_deadline: Option<iec60870::time::Instant> = None;
            let mut pending_samples: BTreeMap<String, BTreeMap<String, SampleValue>> =
                BTreeMap::new();
            let mut session_io_error: Option<String> = None;
            let gi_period = Duration::from_secs(cfg.gi_interval_secs.max(1));
            let mut gi_ticker =
                tokio::time::interval_at(tokio::time::Instant::now() + gi_period, gi_period);

            'session: loop {
                link.handle_timeout(now());
                let mut submitted_after_ack = false;
                let mut session_closed = false;
                loop {
                    match link.poll_output() {
                        None => break,
                        Some(Output::Transmit(bytes)) => {
                            if let Err(e) = port.write_all(&bytes).await {
                                session_io_error = Some(format!("串口写失败: {e}"));
                                break 'session;
                            }
                        }
                        Some(Output::Deadline(d)) => {
                            next_deadline = Some(match next_deadline {
                                Some(cur) => cur.min(d),
                                None => d,
                            });
                        }
                        Some(Output::Event(ev)) => match ev {
                            LinkEvent::Started { station } => {
                                tracing::info!(
                                    "[iec101Client] inst {inst_id} link up station={}",
                                    station.0
                                );
                                if cfg.clock_sync_on_start {
                                    match asdu::now_cp56() {
                                        Some(t) => {
                                            if let Err(e) = submit_asdu(
                                                &mut link,
                                                &profile,
                                                &asdu::clock_sync(cfg.ca, t),
                                                now(),
                                            ) {
                                                tracing::warn!(
                                                    "[iec101Client] inst {inst_id} 对时发送失败: {e}"
                                                );
                                            }
                                        }
                                        None => tracing::warn!(
                                            "[iec101Client] inst {inst_id} 当前时间无法编码为 CP56"
                                        ),
                                    }
                                }
                                if cfg.gi_on_start {
                                    match submit_asdu(
                                        &mut link,
                                        &profile,
                                        &asdu::interrogation(cfg.ca),
                                        now(),
                                    ) {
                                        Ok(()) => counters.gi_count += 1,
                                        Err(e) => tracing::warn!(
                                            "[iec101Client] inst {inst_id} 总召发送失败: {e}"
                                        ),
                                    }
                                }
                            }
                            LinkEvent::Asdu { asdu: raw, .. } => match Asdu::decode(&raw, &profile)
                            {
                                Ok(a) => {
                                    for ev in points::to_updates(&a) {
                                        match ev {
                                            points::Event::Point(p) => {
                                                let Some(hits) = index.hits(&p) else {
                                                    counters.unknown_updates += 1;
                                                    continue;
                                                };
                                                let value = if p.invalid {
                                                    SampleValue::Null
                                                } else {
                                                    json_to_sample(&p.value)
                                                };
                                                for (devid, field) in hits {
                                                    pending_samples
                                                        .entry(devid.clone())
                                                        .or_default()
                                                        .insert(field.clone(), value.clone());
                                                }
                                            }
                                            points::Event::CommandAck(ack) => handle_ack(
                                                &mut pending,
                                                ack,
                                                &mut link,
                                                &profile,
                                                &cfg,
                                                now(),
                                                &ctx,
                                                &mut submitted_after_ack,
                                            ),
                                            points::Event::ClockAck { ca, negative } => {
                                                handle_clock_ack(&mut pending, ca, negative, &ctx);
                                            }
                                            points::Event::GiCon { ca, negative } => {
                                                counters.gi_con += 1;
                                                if negative {
                                                    tracing::warn!(
                                                        "[iec101Client] inst {inst_id} 总召被拒绝（ca={ca}）"
                                                    );
                                                }
                                            }
                                            points::Event::GiTerminated { ca } => {
                                                counters.gi_term += 1;
                                                tracing::debug!(
                                                    "[iec101Client] inst {inst_id} 总召结束（ca={ca}）"
                                                );
                                            }
                                        }
                                    }
                                    tracker.tick_ok(0);
                                }
                                Err(e) => {
                                    counters.decode_errors += 1;
                                    tracing::warn!(
                                        "[iec101Client] inst {inst_id} ASDU 解码失败（{} 字节）: {e}",
                                        raw.len()
                                    );
                                }
                            },
                            LinkEvent::Stopped { station, reason } => {
                                counters.link_stopped += 1;
                                tracker.tick_fail(&format!("link stopped: {reason}"));
                                tracing::warn!(
                                    "[iec101Client] inst {inst_id} link stopped station={} reason={reason}",
                                    station.0
                                );
                            }
                            LinkEvent::Unconfirmed { .. } => {
                                counters.unconfirmed += 1;
                            }
                            LinkEvent::Acknowledged { .. } => {}
                            LinkEvent::Closed(reason) => {
                                tracing::info!(
                                    "[iec101Client] inst {inst_id} link closed: {reason}"
                                );
                                session_closed = true;
                            }
                        },
                    }
                }

                // 每个排空批次按设备聚合投递一次，避免同帧多对象产生多条 Sample。
                for (devid, values) in std::mem::take(&mut pending_samples) {
                    if !send_device_sample(&tx, &ctx.hwid, &devid, values).await {
                        session_closed = true;
                        break;
                    }
                }
                if session_closed {
                    break 'session;
                }
                if submitted_after_ack {
                    continue 'session;
                }
                // 待完成操作的超时判定（不依赖链路是否再有事件）。
                if pending
                    .as_ref()
                    .is_some_and(|op| tokio::time::Instant::now() >= op.deadline())
                {
                    let label = match pending.as_ref() {
                        Some(PendingOp::Write(p)) => format!("命令 '{}'", p.field),
                        Some(PendingOp::Clock(_)) => "对时命令".to_string(),
                        None => "命令".to_string(),
                    };
                    let op = pending.take().expect("pending checked above");
                    finish_pending(
                        op,
                        Err(format!(
                            "{label} {:?} 内未获确认（对端无响应？）",
                            cfg.io_timeout()
                        )),
                        &ctx,
                    );
                }

                let link_sleep = next_deadline
                    .map(|d| d.saturating_duration_since(now()))
                    .unwrap_or(Duration::from_millis(100));
                let op_sleep = pending
                    .as_ref()
                    .map(|op| {
                        op.deadline()
                            .saturating_duration_since(tokio::time::Instant::now())
                    })
                    .unwrap_or(Duration::from_secs(3_600));
                let sleep = link_sleep.min(op_sleep).max(Duration::from_millis(1));

                tokio::select! {
                    _ = token.cancelled() => break 'session,
                    msg = cmd_rx.recv() => {
                        match msg {
                            None => {
                                cmd_closed = true;
                                break 'session;
                            }
                            Some(m) => {
                                if let Err(e) = begin_command(
                                    &mut link,
                                    &profile,
                                    &cfg,
                                    &write_index,
                                    &mut pending,
                                    &ctx,
                                    inst_id.as_str(),
                                    m,
                                    now(),
                                ) {
                                    tracing::warn!(
                                        "[iec101Client] inst {inst_id} 命令失败: {e}"
                                    );
                                }
                                continue 'session;
                            }
                        }
                    }
                    r = port.read(&mut buf) => {
                        match r {
                            Ok(0) => {
                                tracing::warn!("[iec101Client] inst {inst_id} 链路 EOF");
                                break 'session;
                            }
                            Ok(n) => link.handle_input(&buf[..n], now()),
                            Err(e) => {
                                session_io_error = Some(format!("串口读失败: {e}"));
                                break 'session;
                            }
                        }
                    }
                    _ = tokio::time::sleep(sleep) => {}
                    _ = gi_ticker.tick(), if cfg.gi_interval_secs > 0 => {
                        match submit_asdu(
                            &mut link,
                            &profile,
                            &asdu::interrogation(cfg.ca),
                            now(),
                        ) {
                            Ok(()) => counters.gi_count += 1,
                            Err(e) => tracing::warn!(
                                "[iec101Client] inst {inst_id} 周期总召发送失败: {e}"
                            ),
                        }
                        continue 'session;
                    }
                    _ = status_log_ticker.tick() => {
                        tracing::info!(
                            // 摘要只在会话内（链路已打开）被轮询，session 恒为 open；
                            // 不要用 `ever_connected`（"曾经连上过"，首次打开后恒 true）冒充链路态。
                            "[iec101Client] inst {inst_id} 运行状态: session=open health={} ticks={} fails={} gi={} gi_con={} unknown={} decode_errors={} reconnects={}",
                            tracker.status(),
                            tracker.tick_count(),
                            tracker.fail_count(),
                            counters.gi_count,
                            counters.gi_con,
                            counters.unknown_updates,
                            counters.decode_errors,
                            counters.reconnects,
                        );
                    }
                    _ = flush_ticker.tick() => {
                        flush_counters(&mut tracker, &counters);
                        tracker.flush_if_due().await;
                    }
                }
            }

            drop(port);
            if let Some(op) = pending.take() {
                finish_pending(op, Err("链路中断，命令结果未知".to_string()), &ctx);
            }
            if token.is_cancelled() || cmd_closed {
                break 'outer;
            }
            if let Some(e) = session_io_error {
                tracing::warn!("[iec101Client] inst {inst_id} 链路中断: {e}");
            }
            tokio::select! {
                _ = token.cancelled() => break 'outer,
                _ = tokio::time::sleep(Duration::from_secs(cfg.reconnect_secs)) => {}
            }
        }

        if let Some(op) = pending.take() {
            finish_pending(
                op,
                Err("实例停止，命令已中断（结果未知）".to_string()),
                &ctx,
            );
        }
        tracker.set_status("stopped");
        flush_counters(&mut tracker, &counters);
        tracker.flush().await;
        tracing::info!("[iec101Client] inst {inst_id} exited");
    }
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "iec101Client",
        create: || Box::new(Iec101Client),
        trace: crate::plugin::registry::TraceKind::Raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iec60870::types::TypeId;
    use serde_json::json;

    #[test]
    fn parse_cfg_defaults_match_the_simulator_widths() {
        let cfg = parse_cfg(&json!({"serial": "/dev/pts/3"})).expect("minimal config");
        assert_eq!(cfg.baud, 9600);
        assert_eq!(cfg.data_bits, 8);
        assert_eq!(cfg.parity, SerialParity::Even);
        assert_eq!(cfg.stop_bits, 1);
        assert_eq!(cfg.link_addr, 1);
        assert_eq!(cfg.ca, 1);
        assert_eq!(cfg.cot_width, 2, "默认必须对齐 simulator 的双字节 COT");
        assert_eq!(cfg.ca_width, 1);
        assert_eq!(cfg.ioa_width, 3);
        assert!(cfg.gi_on_start);
        assert!(!cfg.select_before_operate);
    }

    #[test]
    fn parse_cfg_rejects_missing_serial_and_bad_widths() {
        assert!(parse_cfg(&json!({})).is_err());
        assert!(parse_cfg(&json!({"serial": "  "})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "cot_width": 3})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "ioa_width": 4})).is_err());
        assert!(
            parse_cfg(&json!({"serial": "x", "link_addr_width": 1, "link_addr": 300})).is_err()
        );
        assert!(parse_cfg(&json!({"serial": "x", "ca_width": 1, "ca": 300})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "parity": "mark"})).is_err());
    }

    #[test]
    fn default_profile_decodes_the_section_2_5_golden_frame() {
        let profile = points::profile_of(2, 1, 3).expect("profile");
        let golden = [0x01, 0x01, 0x03, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00];
        let asdu = Asdu::decode(&golden, &profile).expect("golden frame must decode");
        assert_eq!(asdu.type_id(), TypeId::M_SP_NA_1);
        assert_eq!(asdu.cot.cause.value(), 3, "spontaneous");
        assert_eq!(asdu.common_address.0, 1);
        let events = points::to_updates(&asdu);
        match events.as_slice() {
            [points::Event::Point(p)] => {
                assert_eq!(p.ioa, 1);
                assert_eq!(p.value, json!(false));
                assert!(!p.invalid);
            }
            other => panic!("expected one point update, got {other:?}"),
        }
    }
}
