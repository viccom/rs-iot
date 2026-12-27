//! S7-200 PPI（RS-485 串口）南向采集插件（`s7ppiClient`，feature `s7ppi`）。
//!
//! 与 `s7Client` 是**两个物种**（ADR
//! `docs/decisions/2026-12-16-s7-ppi-mpi-separate-protocol.md`）：`s7Client` 只跑
//! S7comm over ISO-on-TCP；本插件走 PPI 帧（SD1/SD2/SC、模 256 算术和校验）+ S7 PDU
//! 子集（SetupCommunication / Read / Write），覆盖 S7-200 的 `AI`/`AQ`/`SM`/`V`/`I`/`Q`/
//! `M`/`S`/`C`/`T` 区。codec 移植自 simulator-v2 已与 python-snap7 / rs-snap7 两套
//! 客户端互认的自研 clean-room 实现，零新增第三方依赖（串口用现有 `tokio-serial`）。
//!
//! **配置（`app_config`）**：
//! - `serial`（必填）：串口路径（如 `/dev/ttyUSB0`、`COM3`）或 `tcp://host:port`（串口服务器）；
//! - `baud`（默认 9600）、`data_bits`（8）、`parity`（even）、`stop_bits`（1）——S7-200 PPI 缺省 8E1；
//! - `station`（从站站号，默认 2）、`local_station`（主站站号，默认 0，不能与从站相同）；
//! - `period`（采集周期秒，默认 2；组内可用 `bind.interval_ms` 覆盖）；
//! - `timeout_ms`（单帧超时，默认 500，范围 50..=60000）、`retries`（读/setup 重试，默认 3，1..=8）；
//! - `verify_write`（写后回读校验，默认 true，沿用 T2.1 口径）；
//! - `max_pdu`（SetupCommunication 提议值，默认 240，范围 128..=240）。
//!
//! **地址语法**（详见 `points` 模块）：`AIW0`/`AQW0`（16 位模拟量）、`VW0`/`VD4`/`V10`、
//! `I0.0`/`Q0.0`/`M0.0`/`SM0.0`/`S0.0`、`C3`/`T5`。配置期校验区窗口（AIW0..AIW62、
//! AQW0..AQW30 等）与类型匹配，坏点 warn 跳过。
//!
//! **采集与写**：单链路串行 I/O；按设备采集组到期调度（`collect_group`/`interval_ms`），
//! 单 item/PDU（S7-200 PPI 与两套参考客户端一致）；写命令支持 `{tag,value}` 与
//! `{address,value,kind}`，写不重试（避免 ACK 丢失后重复写），并走 `CtlRegistry` 回执。

mod master;
mod pdu;
mod points;
mod ppi;

use crate::host::HostContext;
use crate::plugin::collect_group::{CollectGroup, GroupScheduler};
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::stat_tracker::StatTracker;
use crate::plugin::traits::Source;
use crate::plugin::write_verify::{VerifyMetrics, VerifyOutcome};
use crate::types::{CtlMessage, Sample, SampleValue};
use async_trait::async_trait;
use master::{AsyncReadWrite, MasterConfig, MasterError, S7PpiMaster};
use points::{Kind, PpiPoint};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_serial::SerialPortBuilderExt;
use tokio_util::sync::CancellationToken;

/// 采集插件（注册名 `s7ppiClient`）。
#[derive(Debug)]
pub struct S7PpiClient;

/// 串口校验位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SerialParity {
    None,
    Even,
    Odd,
}

/// 插件配置（`app_config` JSON）。
#[derive(Debug, Clone)]
pub(crate) struct S7PpiCfg {
    serial: String,
    baud: u32,
    data_bits: u8,
    parity: SerialParity,
    stop_bits: u8,
    station: u8,
    local_station: u8,
    period: u64,
    timeout_ms: u64,
    retries: u8,
    verify_write: bool,
    max_pdu: u16,
}

impl S7PpiCfg {
    fn io_timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }
}

const DEFAULT_PERIOD_SECS: u64 = 2;
const DEFAULT_TIMEOUT_MS: u64 = 500;
const DEFAULT_RETRIES: u8 = 3;
const DEFAULT_MAX_PDU: u16 = 240;

pub(crate) fn parse_cfg(app: &serde_json::Value) -> Result<S7PpiCfg, String> {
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
    let station = app
        .get("station")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(2);
    let station = u8::try_from(station)
        .ok()
        .filter(|s| *s <= ppi::MAX_STATION)
        .ok_or_else(|| format!("station={station} 超出 0..={}", ppi::MAX_STATION))?;
    let local_station = app
        .get("local_station")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let local_station = u8::try_from(local_station)
        .ok()
        .filter(|s| *s <= ppi::MAX_STATION)
        .ok_or_else(|| {
            format!(
                "local_station={local_station} 超出 0..={}",
                ppi::MAX_STATION
            )
        })?;
    if station == local_station {
        return Err(format!(
            "station={station} 与 local_station={local_station} 不能相同（主从站号必须不同）"
        ));
    }
    let period = app
        .get("period")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(DEFAULT_PERIOD_SECS)
        .clamp(1, 86_400);
    let timeout_ms = app
        .get("timeout_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(50, 60_000);
    let retries = app
        .get("retries")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(DEFAULT_RETRIES));
    if !(1..=8).contains(&retries) {
        return Err(format!("retries={retries} 超出 1..=8"));
    }
    let verify_write = app
        .get("verify_write")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let max_pdu = app
        .get("max_pdu")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(DEFAULT_MAX_PDU));
    let max_pdu = u16::try_from(max_pdu)
        .ok()
        .filter(|p| (pdu::MIN_PDU..=pdu::MAX_PDU).contains(p))
        .ok_or_else(|| format!("max_pdu={max_pdu} 超出 {}..={}", pdu::MIN_PDU, pdu::MAX_PDU))?;
    Ok(S7PpiCfg {
        serial,
        baud: baud as u32,
        data_bits: data_bits as u8,
        parity,
        stop_bits: stop_bits as u8,
        station,
        local_station,
        period,
        timeout_ms,
        retries: retries as u8,
        verify_write,
        max_pdu,
    })
}

/// 一个点位的规约（装配期解析）。
#[derive(Debug, Clone)]
struct PpiPointSpec {
    /// 点位显示名（= `Sample.values` 的 key）。
    field: String,
    /// 原始地址串（写命令按地址反查）。
    addr: String,
    /// 点位类型。
    kind: Kind,
    /// 解析后的地址。
    point: PpiPoint,
}

/// 每设备点位表。
#[derive(Debug)]
struct DevPoints {
    devid: String,
    points: Vec<PpiPointSpec>,
}

/// 展开后的设备点表 → 插件内部点表（坏点 warn 跳过，与 s7Client/iec101Client 一致）。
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
            let kind = match Kind::parse(&c.r#type) {
                Ok(k) => k,
                Err(e) => {
                    tracing::warn!(
                        "[s7ppiClient] inst {inst_id} dev {} 点位 '{field}' 类型 '{}' 非法，跳过: {e}",
                        dev.value,
                        c.r#type
                    );
                    continue;
                }
            };
            match PpiPoint::parse(&c.value, kind) {
                Ok(point) => points.push(PpiPointSpec {
                    field,
                    addr: c.value.clone(),
                    kind,
                    point,
                }),
                Err(e) => tracing::warn!(
                    "[s7ppiClient] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 非法，跳过: {e}",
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

/// 按采集组把设备列表映射为每组 `Vec<设备下标>`（devid 不在点表则跳过）。
fn group_device_indices(devices: &[DevPoints], groups: &[CollectGroup]) -> Vec<Vec<usize>> {
    let idx_by_devid: BTreeMap<&str, usize> = devices
        .iter()
        .enumerate()
        .map(|(i, d)| (d.devid.as_str(), i))
        .collect();
    groups
        .iter()
        .map(|g| {
            g.devids
                .iter()
                .filter_map(|id| idx_by_devid.get(id.as_str()).copied())
                .collect()
        })
        .collect()
}

/// 写目标索引（tag / 地址 → 点位规约 + 写权限）。
#[derive(Debug, Default)]
struct WriteIndex {
    acl: crate::model::expand::WriteAcl,
    by_devid: HashMap<String, HashMap<String, PpiPointSpec>>,
    global: HashMap<String, Vec<(String, PpiPointSpec)>>,
    addr_by_devid: HashMap<String, HashMap<String, PpiPointSpec>>,
    addr_global: HashMap<String, Vec<(String, PpiPointSpec)>>,
}

impl WriteIndex {
    fn new(acl: crate::model::expand::WriteAcl) -> Self {
        Self {
            acl,
            ..Self::default()
        }
    }

    fn insert(&mut self, devid: &str, spec: PpiPointSpec) {
        self.by_devid
            .entry(devid.to_string())
            .or_default()
            .insert(spec.field.clone(), spec.clone());
        self.global
            .entry(spec.field.clone())
            .or_default()
            .push((devid.to_string(), spec.clone()));
        self.addr_by_devid
            .entry(devid.to_string())
            .or_default()
            .insert(spec.addr.clone(), spec.clone());
        self.addr_global
            .entry(spec.addr.clone())
            .or_default()
            .push((devid.to_string(), spec));
    }

    fn by_tag(&self, devid: &str, tag: &str) -> Result<PpiPointSpec, String> {
        if let Some(spec) = self.by_devid.get(devid).and_then(|m| m.get(tag)) {
            self.acl.check(devid, &spec.field)?;
            return Ok(spec.clone());
        }
        match self.global.get(tag).map(Vec::as_slice) {
            Some([(d, spec)]) => {
                self.acl.check(d, &spec.field)?;
                Ok(spec.clone())
            }
            Some(hits) => Err(format!(
                "写命令 tag '{tag}' 在设备 {devid} 不存在，且全表有 {} 处同名点位（{:?}），无法确定目标",
                hits.len(),
                hits.iter().map(|(d, _)| d.as_str()).collect::<Vec<_>>()
            )),
            None => Err(format!(
                "写命令 tag '{tag}' 在设备 {devid} 与全表均无此点位（检查前端按钮的 tag 是否与点表 label 一致）"
            )),
        }
    }

    fn by_addr(&self, devid: &str, addr: &str) -> Result<Option<PpiPointSpec>, String> {
        if let Some(spec) = self.addr_by_devid.get(devid).and_then(|m| m.get(addr)) {
            self.acl.check(devid, &spec.field)?;
            return Ok(Some(spec.clone()));
        }
        match self.addr_global.get(addr).map(Vec::as_slice) {
            Some([(d, spec)]) => {
                self.acl.check(d, &spec.field)?;
                Ok(Some(spec.clone()))
            }
            Some(hits) => {
                let first = &hits[0].1;
                if hits
                    .iter()
                    .all(|(_, s)| s.kind == first.kind && s.point == first.point)
                {
                    if hits.iter().all(|(d, s)| {
                        self.acl.get(d, &s.field) == Some(crate::model::types::TagRw::R)
                    }) {
                        return Err(format!(
                            "写命令地址 '{addr}' 在设备 {devid} 指向只读点位（rw=r），拒绝写入"
                        ));
                    }
                    Ok(Some(first.clone()))
                } else {
                    Ok(None)
                }
            }
            None => Ok(None),
        }
    }
}

/// 写命令预处理结果（解析 + 校验完成，可以直接发请求）。
#[derive(Debug)]
struct PreparedWrite {
    addr: String,
    point: PpiPoint,
    kind: Kind,
    value: SampleValue,
    payload: Vec<u8>,
}

impl PreparedWrite {
    fn build(data: &str, devid: &str, index: &WriteIndex) -> Result<Self, String> {
        let req: serde_json::Value =
            serde_json::from_str(data).map_err(|e| format!("写命令 data 非 JSON: {e}"))?;
        let (addr, spec) = if let Some(a) = req.get("address").and_then(|v| v.as_str()) {
            let a = a.trim().to_string();
            let spec = index.by_addr(devid, &a)?;
            (a, spec)
        } else if let Some(tag) = req.get("tag").and_then(|v| v.as_str()) {
            let spec = index.by_tag(devid, tag)?;
            (spec.addr.clone(), Some(spec))
        } else {
            return Err(
                "写命令缺少 address/tag（HMI 发 tag=点位显示名，原生客户端发 address）".to_string(),
            );
        };
        let value = match req.get("value") {
            Some(v) => json_to_sample_value(v),
            None => return Err("写命令缺少 value".to_string()),
        };
        let explicit = match req.get("kind").and_then(|v| v.as_str()) {
            Some(k) => Some(Kind::parse(k).map_err(|e| format!("写命令 kind '{k}' 非法: {e}"))?),
            None => None,
        };
        let kind = match (explicit, spec.as_ref().map(|s| s.kind)) {
            (Some(e), Some(d)) if e != d => {
                return Err(format!(
                    "写命令 kind {e:?} 与点位 '{}'({}) 声明的 {d:?} 不符：写入宽度以点表为准，请改 kind 或改点表",
                    spec.as_ref().map(|s| s.field.as_str()).unwrap_or(&addr),
                    addr
                ));
            }
            (Some(e), _) => e,
            (None, Some(d)) => d,
            (None, None) => {
                return Err(format!(
                    "写命令目标 '{addr}' 不在点表中且未给 kind：无法确定写入宽度。请给 kind（如 \"u16\"/\"f32\"）或在点表登记该点位"
                ));
            }
        };
        let point = PpiPoint::parse(&addr, kind).map_err(|e| format!("写命令地址非法: {e}"))?;
        let payload = points::encode_value(kind, &value)?;
        Ok(Self {
            addr,
            point,
            kind,
            value,
            payload,
        })
    }
}

fn json_to_sample_value(v: &serde_json::Value) -> SampleValue {
    match v {
        serde_json::Value::Bool(b) => SampleValue::Bool(*b),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(SampleValue::Int)
            .or_else(|| n.as_f64().map(SampleValue::Float))
            .unwrap_or(SampleValue::Int(0)),
        serde_json::Value::String(s) => SampleValue::Str(s.clone()),
        other => SampleValue::Str(other.to_string()),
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

async fn open_transport(
    cfg: &S7PpiCfg,
    inst_id: &str,
    trace_registry: &crate::io_trace::TraceRegistry,
) -> Result<Box<dyn AsyncReadWrite>, String> {
    // 报文 trace（§4.12）：PPI 是自持 socket/串口的裸报文协议，两条面都包 TraceIo。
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

async fn connect(
    cfg: &S7PpiCfg,
    inst_id: &str,
    trace_registry: &crate::io_trace::TraceRegistry,
) -> Result<S7PpiMaster<Box<dyn AsyncReadWrite>>, String> {
    let io = open_transport(cfg, inst_id, trace_registry).await?;
    let mut master = S7PpiMaster::new(
        io,
        MasterConfig {
            station: cfg.station,
            local_station: cfg.local_station,
            timeout: cfg.io_timeout(),
            retries: cfg.retries,
            max_pdu: cfg.max_pdu,
        },
    );
    let pdu = master
        .setup()
        .await
        .map_err(|e| format!("PPI SetupCommunication 失败: {e}"))?;
    tracing::debug!(
        "[s7ppiClient] PPI 会话建立（station={} local={} PDU={pdu}B）",
        cfg.station,
        cfg.local_station
    );
    Ok(master)
}

/// 处理一条写命令：解析校验 → 写 → 可选回读校验 → 写回执（由调用方 finish_write）。
async fn handle_write(
    master: &mut Option<S7PpiMaster<Box<dyn AsyncReadWrite>>>,
    cfg: &S7PpiCfg,
    data: &str,
    devid: &str,
    index: &WriteIndex,
    verify_metrics: &mut VerifyMetrics,
) -> Result<(), String> {
    let prepared = PreparedWrite::build(data, devid, index)?;
    let io_timeout = cfg.io_timeout();
    let m = master.as_mut().ok_or_else(|| {
        format!(
            "写命令目标 {} 无法下发：实例未连接 PPI 从站（下个采集 tick 重连）",
            prepared.addr
        )
    })?;
    let spec = prepared.point.spec();
    let write_outcome = tokio::time::timeout(io_timeout, m.write(spec, &prepared.payload)).await;
    let write_err = match write_outcome {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e),
        Err(_) => Some(MasterError::Timeout(format!(
            "写超时（{io_timeout:?}，PPI 从站无响应）"
        ))),
    };
    if let Some(e) = write_err {
        let lost = e.is_connection_loss();
        if lost {
            *master = None;
        }
        return Err(match e {
            MasterError::Timeout(_) => format!(
                "写 {} 超时（{io_timeout:?}，PPI 从站无响应）",
                prepared.addr
            ),
            other => format!("写 {} 失败: {other}", prepared.addr),
        });
    }

    if cfg.verify_write {
        let started = std::time::Instant::now();
        let verify_outcome = tokio::time::timeout(io_timeout, m.read(spec)).await;
        match verify_outcome {
            Ok(Ok(bytes)) => match points::decode_value(prepared.kind, &bytes) {
                Ok(got) => {
                    let outcome: VerifyOutcome =
                        points::verify_matches(prepared.kind, &prepared.value, &got);
                    if outcome.is_match() {
                        verify_metrics.record_ok(started.elapsed());
                    } else {
                        verify_metrics.record_fail(started.elapsed());
                        let reason = match outcome {
                            VerifyOutcome::Match => String::new(),
                            VerifyOutcome::Mismatch { reason } => reason,
                        };
                        return Err(format!(
                            "写后校验失败: 写 {} {reason}（累计 {} 次；从站未接受写入或地址/宽度不匹配）",
                            prepared.addr,
                            verify_metrics.fail_count()
                        ));
                    }
                }
                Err(e) => {
                    verify_metrics.record_fail(started.elapsed());
                    return Err(format!(
                        "写后校验失败: 写 {} 读回解码失败: {e}",
                        prepared.addr
                    ));
                }
            },
            Ok(Err(e)) => {
                let lost = e.is_connection_loss();
                if lost {
                    *master = None;
                }
                if matches!(e, MasterError::Timeout(_)) {
                    verify_metrics.record_timeout(started.elapsed());
                    return Err(format!(
                        "写后校验超时（{io_timeout:?}）：写入已发出但读回无响应（累计 {} 次）",
                        verify_metrics.fail_count()
                    ));
                }
                verify_metrics.record_fail(started.elapsed());
                return Err(format!("写后校验失败: 写 {} 读回失败: {e}", prepared.addr));
            }
            Err(_) => {
                verify_metrics.record_timeout(started.elapsed());
                *master = None;
                return Err(format!(
                    "写后校验超时（{io_timeout:?}）：写入已发出但读回无响应（累计 {} 次）",
                    verify_metrics.fail_count()
                ));
            }
        }
    }
    Ok(())
}

/// 单点坏值告警窗口（60s/点，防刷屏）。
const POINT_BAD_WARN_WINDOW: Duration = Duration::from_secs(60);
/// tick 超周期告警窗口。
const OVERRUN_WARN_WINDOW: Duration = Duration::from_secs(60);

/// 按 key 限流的日志闸门。
#[derive(Debug)]
struct WarnLimiter {
    window: Duration,
    last: HashMap<String, std::time::Instant>,
    last_prune: std::time::Instant,
}

impl WarnLimiter {
    fn new(window: Duration) -> Self {
        Self {
            window,
            last: HashMap::new(),
            last_prune: std::time::Instant::now(),
        }
    }

    fn allow(&mut self, key: &str) -> bool {
        let now = std::time::Instant::now();
        if now.duration_since(self.last_prune) >= self.window.max(Duration::from_secs(1)) * 10 {
            let w = self.window;
            self.last.retain(|_, t| now.duration_since(*t) < w);
            self.last_prune = now;
        }
        match self.last.get(key) {
            Some(t) if now.duration_since(*t) < self.window => false,
            _ => {
                self.last.insert(key.to_string(), now);
                true
            }
        }
    }
}

/// tick 超周期告警状态。
#[derive(Debug, Default)]
struct OverrunWarn {
    count: u64,
    last: Option<std::time::Instant>,
}

impl OverrunWarn {
    fn record(&mut self, now: std::time::Instant) -> bool {
        self.count = self.count.saturating_add(1);
        let due = self
            .last
            .is_none_or(|t| now.duration_since(t) >= OVERRUN_WARN_WINDOW);
        if due {
            self.last = Some(now);
        }
        due
    }
}

#[async_trait]
impl Source for S7PpiClient {
    fn name(&self) -> &'static str {
        "s7ppiClient"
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
                tracing::warn!("[s7ppiClient] inst {inst_id} bad config: {e}");
                return;
            }
        };
        let (expanded, acl) = match crate::model::expand::expand_with_acl(&ctx.lux, &inst.devices)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("[s7ppiClient] inst {inst_id} 绑定展开失败（设备未注册？）: {e}");
                return;
            }
        };
        let devices = build_devices(&expanded, inst_id.as_str());
        let mut write_index = WriteIndex::new(acl);
        for dev in &devices {
            for p in &dev.points {
                write_index.insert(&dev.devid, p.clone());
            }
        }
        let period = Duration::from_secs(cfg.period);
        let groups = match crate::plugin::collect_group::resolve_groups(&inst.devices, period) {
            Ok(g) => g,
            Err(e) => {
                tracing::error!("[s7ppiClient] inst {inst_id} 采集组配置非法: {e}");
                return;
            }
        };
        let group_devs = group_device_indices(&devices, &groups);
        let mut scheduler = GroupScheduler::new(inst_id.as_str(), groups);
        ctx.ctl_registry.declare_write_ack(inst_id.as_str());

        let mut tracker = StatTracker::new(inst.inst_id.to_string(), ctx.lux.clone());
        let mut flush_ticker = crate::plugin::stat_tracker::flush_ticker(inst_id.as_str());
        let mut status_log_ticker =
            crate::plugin::stat_tracker::status_log_ticker(inst_id.as_str());
        tracker.flush().await;

        let mut master: Option<S7PpiMaster<Box<dyn AsyncReadWrite>>> = None;
        let mut reconnects: u64 = 0;
        let mut point_bad: u64 = 0;
        let mut bad_warn = WarnLimiter::new(POINT_BAD_WARN_WINDOW);
        let mut overrun = OverrunWarn::default();
        let mut verify_metrics = VerifyMetrics::default();
        let io_timeout = cfg.io_timeout();

        loop {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    tracing::info!("[s7ppiClient] inst {inst_id} stopping");
                    break;
                }
                msg = cmd_rx.recv() => {
                    let Some(m) = msg else { break };
                    let result = if m.cmd == "write" {
                        handle_write(
                            &mut master,
                            &cfg,
                            &m.data,
                            &m.devid,
                            &write_index,
                            &mut verify_metrics,
                        )
                        .await
                    } else {
                        tracing::info!("[s7ppiClient] inst {inst_id} unknown cmd: {}", m.cmd);
                        Err(format!("实例不支持命令 '{}'（仅 write）", m.cmd))
                    };
                    if let Err(e) = &result {
                        tracing::warn!(
                            "[s7ppiClient] inst {inst_id} cmd {} devid {} 失败: {e}",
                            m.cmd,
                            m.devid
                        );
                    }
                    verify_metrics.apply(&mut tracker);
                    ctx.ctl_registry
                        .finish_write(m.request_id.as_deref(), result);
                }
                _ = status_log_ticker.tick() => {
                    tracing::info!(
                        "[s7ppiClient] inst {inst_id} 运行状态: session={} health={} ticks={} fails={} point_bad={} reconnects={}",
                        if master.is_some() { "connected" } else { "disconnected" },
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
                _ = crate::plugin::collect_group::wait_until(scheduler.next_deadline()) => {
                    let Some(gi) = scheduler.take_due(std::time::Instant::now()) else {
                        continue;
                    };
                    let group_interval = scheduler.interval(gi);
                    let tick_started = std::time::Instant::now();
                    if master.is_none() {
                        match connect(&cfg, inst_id.as_str(), &ctx.trace_registry).await {
                            Ok(m) => {
                                reconnects = reconnects.saturating_add(1);
                                tracker.extra_insert(
                                    "reconnect_count",
                                    serde_json::json!(reconnects),
                                );
                                tracing::info!(
                                    "[s7ppiClient] inst {inst_id} PPI 链路已建立（第 {reconnects} 次）"
                                );
                                master = Some(m);
                            }
                            Err(e) => {
                                tracker.tick_fail(&format!("connect failed: {e}"));
                                tracing::warn!(
                                    "[s7ppiClient] inst {inst_id} 连接 PPI 从站失败: {e}"
                                );
                                scheduler.record(gi, false, tick_started.elapsed());
                                scheduler.sync_extra(&mut tracker);
                                continue;
                            }
                        }
                    }
                    let mut tick_ok = true;
                    let mut conn_lost = false;
                    {
                        let m = master.as_mut().expect("master 刚建立");
                        for &di in &group_devs[gi] {
                            let dev = &devices[di];
                            if dev.points.is_empty() {
                                continue;
                            }
                            let mut values = BTreeMap::new();
                            for p in &dev.points {
                                let spec = p.point.spec();
                                match tokio::time::timeout(io_timeout, m.read(spec)).await {
                                    Ok(Ok(bytes)) => match points::decode_value(p.kind, &bytes) {
                                        Ok(v) => {
                                            values.insert(p.field.clone(), v);
                                        }
                                        Err(e) => {
                                            point_bad = point_bad.saturating_add(1);
                                            if bad_warn.allow(&format!("{}.{}", dev.devid, p.field)) {
                                                tracing::warn!(
                                                    "[s7ppiClient] inst {inst_id} 点位 '{}'({}) 解码失败: {e}；投递 Null（坏值累计 {point_bad}）",
                                                    p.field,
                                                    p.addr
                                                );
                                            }
                                            values.insert(p.field.clone(), SampleValue::Null);
                                        }
                                    },
                                    Ok(Err(MasterError::Item(code))) => {
                                        point_bad = point_bad.saturating_add(1);
                                        if bad_warn.allow(&format!("{}.{}", dev.devid, p.field)) {
                                            tracing::warn!(
                                                "[s7ppiClient] inst {inst_id} 点位 '{}'({}) 被从站拒绝 return_code={code:#04x}；投递 Null（坏值累计 {point_bad}）",
                                                p.field,
                                                p.addr
                                            );
                                        }
                                        values.insert(p.field.clone(), SampleValue::Null);
                                    }
                                    Ok(Err(e)) => {
                                        tick_ok = false;
                                        conn_lost = true;
                                        tracing::warn!(
                                            "[s7ppiClient] inst {inst_id} 点位 '{}'({}) 读失败: {e}",
                                            p.field,
                                            p.addr
                                        );
                                        break;
                                    }
                                    Err(_) => {
                                        tick_ok = false;
                                        conn_lost = true;
                                        tracing::warn!(
                                            "[s7ppiClient] inst {inst_id} 点位 '{}'({}) 读超时（{}ms）",
                                            p.field,
                                            p.addr,
                                            cfg.timeout_ms
                                        );
                                        break;
                                    }
                                }
                            }
                            if conn_lost {
                                for p in &dev.points {
                                    values.entry(p.field.clone()).or_insert(SampleValue::Null);
                                }
                                let _ = send_device_sample(&tx, &ctx.hwid, &dev.devid, values).await;
                                break;
                            }
                            if !send_device_sample(&tx, &ctx.hwid, &dev.devid, values).await {
                                break;
                            }
                        }
                    }
                    if conn_lost {
                        master = None;
                        tracker.tick_fail("connection lost");
                    }
                    let elapsed = tick_started.elapsed();
                    if tick_ok {
                        tracker.tick_ok(elapsed.as_millis() as u64);
                    }
                    scheduler.record(gi, tick_ok, elapsed);
                    scheduler.sync_extra(&mut tracker);
                    if point_bad > 0 {
                        tracker.extra_insert(
                            "point_bad_count",
                            serde_json::json!(point_bad),
                        );
                    }
                    if elapsed > group_interval {
                        let warn_now = overrun.record(std::time::Instant::now());
                        tracker.extra_insert(
                            "tick_overrun_count",
                            serde_json::json!(overrun.count),
                        );
                        if warn_now {
                            tracing::warn!(
                                "[s7ppiClient] inst {inst_id} 采集组 '{}' 本拍耗时 {elapsed:?} 超过组周期 {group_interval:?}（累计 {} 次）",
                                scheduler.name(gi),
                                overrun.count
                            );
                        }
                    }
                    if tracker.should_flush() {
                        tracker.flush().await;
                    }
                }
            }
        }

        drop(master);
        tracker.set_status("stopped");
        tracker.flush().await;
        tracing::info!("[s7ppiClient] inst {inst_id} exited");
    }
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "s7ppiClient",
        create: || Box::new(S7PpiClient),
        trace: crate::plugin::registry::TraceKind::Raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::TagRw;
    use serde_json::json;

    fn cfg_from(v: serde_json::Value) -> S7PpiCfg {
        parse_cfg(&v).expect("配置应合法")
    }

    #[test]
    fn parse_cfg_defaults_match_s7_200_8e1() {
        let cfg = cfg_from(json!({"serial": "/dev/ttyUSB0"}));
        assert_eq!(cfg.baud, 9600);
        assert_eq!(cfg.data_bits, 8);
        assert_eq!(cfg.parity, SerialParity::Even);
        assert_eq!(cfg.stop_bits, 1);
        assert_eq!(cfg.station, 2);
        assert_eq!(cfg.local_station, 0);
        assert_eq!(cfg.period, 2);
        assert_eq!(cfg.timeout_ms, 500);
        assert_eq!(cfg.retries, 3);
        assert!(cfg.verify_write);
        assert_eq!(cfg.max_pdu, 240);
    }

    #[test]
    fn parse_cfg_rejects_bad_values() {
        assert!(parse_cfg(&json!({})).is_err());
        assert!(parse_cfg(&json!({"serial": "  "})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "station": 127})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "station": 2, "local_station": 2})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "retries": 0})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "retries": 9})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "max_pdu": 127})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "max_pdu": 241})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "parity": "mark"})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "baud": 100})).is_err());
    }

    fn point_spec(field: &str, addr: &str, ty: &str) -> PpiPointSpec {
        let kind = Kind::parse(ty).unwrap();
        PpiPointSpec {
            field: field.to_string(),
            addr: addr.to_string(),
            kind,
            point: PpiPoint::parse(addr, kind).unwrap(),
        }
    }

    #[test]
    fn prepared_write_resolves_tag_address_and_acl() {
        let mut index = WriteIndex::default();
        index.insert("devP", point_spec("setpoint", "AQW0", "u16"));
        index.insert("devP", point_spec("ro", "VW0", "u16"));
        index.acl.insert("devP", "ro", TagRw::R);

        let by_tag = PreparedWrite::build(r#"{"tag":"setpoint","value":1234}"#, "devP", &index)
            .expect("tag 应解析到 AQW0");
        assert_eq!(by_tag.addr, "AQW0");
        assert_eq!(by_tag.payload, vec![0x04, 0xD2]);

        let by_addr = PreparedWrite::build(
            r#"{"address":"AQW0","value":1234,"kind":"u16"}"#,
            "devP",
            &index,
        )
        .expect("address+kind 应解析");
        assert_eq!(by_addr.payload, vec![0x04, 0xD2]);

        let err = PreparedWrite::build(r#"{"tag":"ro","value":1}"#, "devP", &index)
            .expect_err("rw=r 必须拒绝写入");
        assert!(err.contains("只读"), "错误文本应含只读: {err}");

        let err = PreparedWrite::build(
            r#"{"address":"AQW0","value":1,"kind":"f32"}"#,
            "devP",
            &index,
        )
        .expect_err("kind 与点表不符必须拒绝");
        assert!(err.contains("不符"), "错误文本应含不符: {err}");

        let err = PreparedWrite::build(r#"{"address":"VW10","value":1}"#, "devP", &index)
            .expect_err("不在点表且未给 kind 必须拒绝");
        assert!(err.contains("未给 kind"), "错误文本应含未给 kind: {err}");

        let ok = PreparedWrite::build(
            r#"{"address":"VW10","value":1,"kind":"u16"}"#,
            "devP",
            &index,
        )
        .expect("显式 kind 允许写点表外地址");
        assert_eq!(ok.payload, vec![0x00, 0x01]);
    }

    #[test]
    fn build_devices_skips_invalid_points_and_keeps_valid_ones() {
        use crate::types::{ChildSpec, DeviceSpec};
        let dev = DeviceSpec {
            label: "dev".into(),
            value: "devP".into(),
            children: vec![
                ChildSpec {
                    label: "ai".into(),
                    value: "AIW0".into(),
                    r#type: "i16".into(),
                    props: None,
                },
                ChildSpec {
                    label: "bad".into(),
                    value: "AIW64".into(),
                    r#type: "i16".into(),
                    props: None,
                },
            ],
            slave_id: None,
        };
        let devices = build_devices(&[dev], "inst1");
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].points.len(), 1);
        assert_eq!(devices[0].points[0].field, "ai");
    }
}
