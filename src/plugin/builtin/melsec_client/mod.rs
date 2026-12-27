//! MELSEC MC 3E/4E 南向采集插件（`melsecClient`）。
//!
//! T1 范围：地址二段拆分、类型映射、`app_config` 解析（纯函数，单测驱动）。
//! 采集循环与 `Source` 注册在 T2。

mod address;
mod collect;
mod semantic;

use crate::host::HostContext;
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::traits::Source;
use crate::types::{CtlMessage, Sample, SampleValue};
use address::{parse_kind, split, split_with_fallback, Kind};
use async_trait::async_trait;
use collect::{extract_from_plan, plan_reads, PointSpec, ReadPlan};
use plc_comm_slmp::{
    SlmpAddress, SlmpClient, SlmpConnectionOptions, SlmpDeviceAddress, SlmpError, SlmpErrorKind,
    SlmpModuleIo, SlmpPlcProfile, SlmpProfileLimitKey, SlmpTargetAddress, SlmpTransportMode,
};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// MELSEC MC 采集插件（注册名 `melsecClient`）。
#[derive(Debug)]
pub struct MelsecClient;

/// 插件配置（`InstConfig.app_config` 解析结果）。
#[derive(Debug, Clone)]
pub(crate) struct MelsecCfg {
    /// PLC 主机名/IPv4。
    pub host: String,
    /// PLC 端口（默认 5006）。
    pub port: u16,
    /// 库的 PLC profile（决定帧型与设备号进制）。
    pub profile: SlmpPlcProfile,
    /// 目标网络/站号（默认库默认值）。
    pub target: SlmpTargetAddress,
    /// 采集周期（秒，最小 1）。
    pub period_secs: u64,
    /// 单次请求超时（毫秒）。
    pub timeout_ms: u64,
    /// 相邻点位合并成批量读时允许的最大空洞（字/位）；0 表示不合并。
    pub max_merge_gap: u32,
    /// 写后读回校验（缺省 true）：写成功再读一次比对，不一致回报业务失败。
    pub verify_write: bool,
}

/// 解析 `app_config`；缺失必填项或非法取值在装配期报错。
pub(crate) fn parse_cfg(app: &serde_json::Value) -> Result<MelsecCfg, String> {
    let endpoint = app
        .get("endpoint")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "app_config.endpoint missing".to_string())?;
    let (host, port) = parse_endpoint(endpoint, 5006)?;
    let profile = match app.get("profile").and_then(serde_json::Value::as_str) {
        Some(raw) => SlmpPlcProfile::parse_label(raw).ok_or_else(|| {
            format!("未知 MELSEC profile '{raw}'（形如 melsec:qnu / melsec:iq-r）")
        })?,
        None => SlmpPlcProfile::QnU,
    };
    let period_secs = app
        .get("period")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(2)
        .max(1);
    let timeout_ms = app
        .get("timeout_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(3000)
        .clamp(100, 120_000);
    let max_merge_gap = app
        .get("max_merge_gap")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(collect::DEFAULT_MAX_MERGE_GAP))
        .min(u64::from(u32::MAX)) as u32;
    let target = parse_target(app)?;
    let verify_write = app
        .get("verify_write")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    Ok(MelsecCfg {
        host,
        port,
        profile,
        target,
        period_secs,
        timeout_ms,
        max_merge_gap,
        verify_write,
    })
}

/// `target` 对象 → SLMP 目标地址；缺省沿用库默认（本机 CPU）。
fn parse_target(app: &serde_json::Value) -> Result<SlmpTargetAddress, String> {
    let Some(v) = app.get("target") else {
        return Ok(SlmpTargetAddress::default());
    };
    let obj = v
        .as_object()
        .ok_or_else(|| "app_config.target 必须是对象".to_string())?;
    let u8_field = |key: &str, default: u8| -> Result<u8, String> {
        match obj.get(key) {
            None => Ok(default),
            Some(v) => {
                let n = v
                    .as_u64()
                    .ok_or_else(|| format!("app_config.target.{key} 必须是 0..=255 整数"))?;
                u8::try_from(n).map_err(|_| format!("app_config.target.{key}={n} 超出 0..=255"))
            }
        }
    };
    let module_io = match obj.get("module_io") {
        None => SlmpModuleIo::OWN_STATION,
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| "app_config.target.module_io 必须是 0..=65535 整数".to_string())?;
            u16::try_from(n)
                .map_err(|_| format!("app_config.target.module_io={n} 超出 0..=65535"))?
        }
    };
    Ok(SlmpTargetAddress {
        network: u8_field("network", 0x00)?,
        station: u8_field("station", 0xFF)?,
        module_io,
        multidrop: u8_field("multidrop", 0x00)?,
    })
}

/// `host[:port]` → (host, port)；缺端口用 `default_port`。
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

/// 一台设备的点位与读段（装配期算好，采集循环不重复 parse）。
struct DevPoints {
    devid: String,
    plans: Vec<ReadPlan>,
}

/// 解析点表 → 每设备的批量读段。坏点 warn 跳过（对标 s7）。
fn build_devices(
    expanded: &[crate::types::DeviceSpec],
    cfg: &MelsecCfg,
    inst_id: &str,
) -> Vec<DevPoints> {
    let word_cap = cfg
        .profile
        .profile_limit(SlmpProfileLimitKey::DirectWordRead)
        .map_or(96, |l| l.max_points.max(1));
    let bit_cap = cfg
        .profile
        .profile_limit(SlmpProfileLimitKey::DirectBitRead)
        .map_or(192, |l| l.max_points.max(1));
    let mut out = Vec::with_capacity(expanded.len());
    for dev in expanded {
        let mut specs = Vec::with_capacity(dev.children.len());
        for c in &dev.children {
            let field = if c.label.is_empty() {
                c.value.clone()
            } else {
                c.label.clone()
            };
            let parsed = match split_with_fallback(&c.value, &c.r#type)
                .and_then(|(dev_addr, ty)| parse_kind(ty).map(|k| (dev_addr, k)))
            {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(
                        "[melsecClient] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 类型 '{}' 非法，跳过: {e}",
                        dev.value,
                        c.value,
                        c.r#type
                    );
                    continue;
                }
            };
            let addr = match SlmpAddress::parse(parsed.0, cfg.profile) {
                Ok(a) => a,
                Err(e) => {
                    tracing::warn!(
                        "[melsecClient] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 解析失败，跳过: {e}",
                        dev.value,
                        c.value
                    );
                    continue;
                }
            };
            specs.push(PointSpec {
                field,
                addr,
                kind: parsed.1,
            });
        }
        // 分段后按请求上限再切一层（单段过长会让对端整段拒绝）。
        let plans: Vec<ReadPlan> = plan_reads(&specs, cfg.profile, cfg.max_merge_gap)
            .into_iter()
            .flat_map(|p| {
                let cap = if p.bit { bit_cap } else { word_cap };
                split_plan(p, cap)
            })
            .collect();
        out.push(DevPoints {
            devid: dev.value.clone(),
            plans,
        });
    }
    out
}

/// 段长超过请求上限时按上限对半拆分（保持 members 与起点一致）。
fn split_plan(plan: ReadPlan, cap: usize) -> Vec<ReadPlan> {
    if cap == 0 || usize::from(plan.points) <= cap {
        return vec![plan];
    }
    let cap = cap as u32;
    let mut out = Vec::new();
    let mut chunk: Vec<PointSpec> = Vec::new();
    let mut start_no = plan.start.number();
    for m in plan.members {
        if !chunk.is_empty() && m.addr.number() + m.width() - start_no > cap {
            out.push(collect_chunk(
                &mut chunk,
                start_no,
                plan.bit,
                plan.start.plc_profile(),
            ));
            start_no = m.addr.number();
        }
        chunk.push(m);
    }
    if !chunk.is_empty() {
        out.push(collect_chunk(
            &mut chunk,
            start_no,
            plan.bit,
            plan.start.plc_profile(),
        ));
    }
    out
}

fn collect_chunk(
    members: &mut Vec<PointSpec>,
    start_no: u32,
    bit: bool,
    profile: SlmpPlcProfile,
) -> ReadPlan {
    let end = members
        .iter()
        .map(|m| m.addr.number() + m.width())
        .max()
        .unwrap_or(start_no);
    ReadPlan {
        start: SlmpDeviceAddress::new(members[0].addr.code(), start_no, profile),
        points: (end - start_no) as u16,
        bit,
        members: std::mem::take(members),
    }
}

/// 连接错误判别（L-7）：只有连接类才触发重连；`PlcEndCode` 是业务失败。
/// 外层 `tokio::time::timeout` 的 Elapsed 也归入连接类（半开连接必须能重建）。
fn is_conn_error(e: &SlmpError) -> bool {
    matches!(
        e.kind,
        SlmpErrorKind::Closed
            | SlmpErrorKind::NotConnected
            | SlmpErrorKind::Transport
            | SlmpErrorKind::Cancelled
            | SlmpErrorKind::Timeout
    )
}

/// 读段失败分类：连接类触发重连；业务类（对端 end code）只把本段点标 Null。
enum ReadErr {
    Conn(String),
    Biz(String),
}

/// 库读一次（位段转成等长 u16 序列，统一后续切片）。
///
/// `SlmpError` 体积大（>200B），装箱后再进 Result——否则每个返回路径都整体搬迁。
async fn raw_read(client: &SlmpClient, plan: &ReadPlan) -> Result<Vec<u16>, Box<SlmpError>> {
    if plan.bit {
        client
            .read_bits(plan.start, plan.points)
            .await
            .map(|bits| bits.into_iter().map(u16::from).collect())
            .map_err(Box::new)
    } else {
        client
            .read_words(plan.start, plan.points)
            .await
            .map_err(Box::new)
    }
}

/// 一条读段 → 各点位取值（外层超时按连接类失败处理：半开连接不得挂住 tick）。
async fn run_plan(
    client: &SlmpClient,
    plan: &ReadPlan,
    timeout: Duration,
    sem: crate::io_trace::Semantic<'_>,
) -> Result<Vec<(String, Result<SampleValue, String>)>, ReadErr> {
    // 语义 trace（库自管 socket，拿不到裸字节）：读段一问一答各一行。
    sem.tx(|| semantic::read(plan));
    match tokio::time::timeout(timeout, raw_read(client, plan)).await {
        Err(_) => {
            sem.rx(|| {
                format!(
                    "RD {} 超时（{}ms），拆连接重连",
                    plan.start,
                    timeout.as_millis()
                )
            });
            Err(ReadErr::Conn(format!(
                "段 {} x{} 读超时（{}ms）",
                plan.start,
                plan.points,
                timeout.as_millis()
            )))
        }
        Ok(Err(e)) if is_conn_error(&e) => {
            sem.rx(|| format!("RD {} err（连接类，拆连接）: {e}", plan.start));
            Err(ReadErr::Conn(e.to_string()))
        }
        Ok(Err(e)) => {
            sem.rx(|| format!("RD {} err（对端 end code，本段点标 Null）: {e}", plan.start));
            Err(ReadErr::Biz(e.to_string()))
        }
        Ok(Ok(words)) => {
            sem.rx(|| format!("RD {} ok n={}", plan.start, words.len()));
            Ok(extract_from_plan(plan, &words))
        }
    }
}

/// 写目标索引（§4.6）：启动期从点表建好，写命令只在索引里查，不现场解析点表。
///
/// 同名 tag 在**本设备内**必须唯一；本设备未命中时才允许「全表唯一」兜底，
/// 全表重名必须报错，不猜目标。
#[derive(Debug, Default)]
struct WriteIndex {
    entries: Vec<WriteEntry>,
    by_tag: HashMap<String, Vec<usize>>,
    by_addr: HashMap<SlmpDeviceAddress, Vec<usize>>,
}

#[derive(Debug, Clone)]
struct WriteEntry {
    devid: String,
    spec: PointSpec,
    /// T2.4：模型写权限；rw=r 时拒绝写入。
    rw: crate::model::types::TagRw,
}

impl WriteIndex {
    fn build(devices: &[DevPoints], acl: &crate::model::expand::WriteAcl) -> Self {
        let mut idx = Self::default();
        for dev in devices {
            for plan in &dev.plans {
                for m in &plan.members {
                    let i = idx.entries.len();
                    idx.entries.push(WriteEntry {
                        devid: dev.devid.clone(),
                        spec: m.clone(),
                        rw: acl
                            .get(&dev.devid, &m.field)
                            .unwrap_or(crate::model::types::TagRw::Rw),
                    });
                    idx.by_tag.entry(m.field.clone()).or_default().push(i);
                    idx.by_addr.entry(m.addr).or_default().push(i);
                }
            }
        }
        idx
    }

    /// 按 devid + tag 解析；devid 内重名或全表多义一律报错。
    fn resolve_tag(&self, devid: &str, tag: &str) -> Result<PointSpec, String> {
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
        Ok(self.entries[pick].spec.clone())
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

    /// 按协议地址解析目标点位（原生命令）；地址不在点表或点表内重复都拒绝。
    fn resolve_addr(&self, addr: SlmpDeviceAddress) -> Result<PointSpec, String> {
        match self.by_addr.get(&addr).map(Vec::as_slice) {
            None | Some([]) => Err(format!(
                "写命令地址 {addr} 不在点表中（未配置为采集点，拒绝写）"
            )),
            Some([i]) => {
                self.check_rw(*i, &format!("地址 {addr}"))?;
                Ok(self.entries[*i].spec.clone())
            }
            Some(hits) => Err(format!(
                "写命令地址 {addr} 在点表中重复 {} 处（{}），无法确定类型",
                hits.len(),
                hits.iter()
                    .map(|&i| self.entries[i].spec.field.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// 一次写的类型化载荷（单点；dword/f32 占两字）。
#[derive(Debug, Clone, PartialEq)]
enum WriteData {
    Words(Vec<u16>),
    DWords(Vec<u32>),
    Floats(Vec<f32>),
    Bits(Vec<bool>),
}

/// JSON 写值 → 点位类型的严格转换：越界/非有限浮点/无法识别的布尔值一律拒写，
/// 不做 `as` 回绕、不做 0 兜底（与 modbus/s7 写入口径一致）。
fn convert_value(kind: Kind, v: &serde_json::Value) -> Result<WriteData, String> {
    match kind {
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
            Ok(WriteData::DWords(vec![n]))
        }
        Kind::I32 => {
            let n = v.as_i64().ok_or_else(|| {
                format!("写值 {v} 不能写入 i32 点位（需 -2147483648..=2147483647 整数）")
            })?;
            let n = i32::try_from(n)
                .map_err(|_| format!("写值 {v} 超出 i32 范围（-2147483648..=2147483647）"))?;
            Ok(WriteData::DWords(vec![n as u32]))
        }
        Kind::F32 => {
            let f = v
                .as_f64()
                .ok_or_else(|| format!("写值 {v} 不能写入 f32 点位（需数值）"))?;
            let f = f as f32;
            if !f.is_finite() {
                return Err(format!("写值 {v} 不能写入 f32 点位（非有限浮点）"));
            }
            Ok(WriteData::Floats(vec![f]))
        }
        Kind::Bit => Ok(WriteData::Bits(vec![json_bool(v)?])),
    }
}

/// 布尔写值：接受 JSON bool 与 0/1（整数或浮点），其余拒绝。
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

/// 写路径的连接类错误判定：`PlcEndCode` 是**业务失败**（对端明确拒绝，链路完好）；
/// 本地校验类（General/ProfileFeature）也没发帧。其余（超时/断开/传输/协议错乱/
/// 结果未知）都按连接态不可信处理，交由下个 tick 重连。
fn drops_connection(e: &SlmpError) -> bool {
    !matches!(
        e.kind,
        SlmpErrorKind::PlcEndCode | SlmpErrorKind::ProfileFeature | SlmpErrorKind::General
    )
}

/// 解析写目标（原生 `address` 优先；缺省用 `tag` 查启动期索引）。
fn resolve_target(
    req: &serde_json::Value,
    devid: &str,
    index: &WriteIndex,
    profile: SlmpPlcProfile,
) -> Result<PointSpec, WriteErr> {
    if let Some(raw) = req.get("address").and_then(|v| v.as_str()) {
        let raw = raw.trim();
        let (dev_part, kind) = if raw.contains(':') {
            let (dev_part, ty) = split(raw).map_err(WriteErr::biz)?;
            (dev_part, Some(parse_kind(ty).map_err(WriteErr::biz)?))
        } else {
            (raw, None)
        };
        let addr = SlmpAddress::parse(dev_part, profile)
            .map_err(|e| WriteErr::biz(format!("写命令 address '{raw}' 非法: {e}")))?;
        let spec = index.resolve_addr(addr).map_err(WriteErr::biz)?;
        if let Some(k) = kind {
            if k != spec.kind {
                return Err(WriteErr::biz(format!(
                    "写命令 address '{raw}' 声明类型为 {}，与点表类型 {} 不一致",
                    kind_name(k),
                    kind_name(spec.kind)
                )));
            }
        }
        return Ok(spec);
    }
    let tag = req.get("tag").and_then(|v| v.as_str()).ok_or_else(|| {
        WriteErr::biz(
            "写命令缺少 address/tag（HMI 发 tag=点位显示名，原生客户端发 address）".to_string(),
        )
    })?;
    index.resolve_tag(devid, tag).map_err(WriteErr::biz)
}

/// 写命令的业务/连接错误分类：`drop_conn=true` 时 run() 拆连接，下个 tick 重连。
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

async fn connect(
    cfg: &MelsecCfg,
    sem: crate::io_trace::Semantic<'_>,
) -> Result<SlmpClient, String> {
    let opts = SlmpConnectionOptions::new(
        cfg.host.clone(),
        cfg.port,
        SlmpTransportMode::Tcp,
        cfg.target,
        cfg.profile,
    )
    .map_err(|e| e.to_string())?;
    let timeout = Duration::from_millis(cfg.timeout_ms);
    sem.evt(|| {
        format!(
            "建连 {}:{}（SLMP/TCP 3E 帧，超时 {timeout:?}）",
            cfg.host, cfg.port
        )
    });
    let started = std::time::Instant::now();
    let r = match tokio::time::timeout(timeout, SlmpClient::connect(opts)).await {
        Ok(r) => r.map_err(|e| format!("connect {}:{}: {e}", cfg.host, cfg.port)),
        Err(_) => Err(format!(
            "connect {}:{} 超时（{timeout:?}）",
            cfg.host, cfg.port
        )),
    };
    match &r {
        Ok(_) => sem.evt(|| {
            format!(
                "已连接 {}:{}（{}ms）",
                cfg.host,
                cfg.port,
                started.elapsed().as_millis()
            )
        }),
        Err(e) => sem.evt(|| format!("建连失败：{e}")),
    }
    r
}

/// 下发类型化写（单点）。`SlmpError` 体积大，装箱避免 `result_large_err`。
async fn send_write(
    client: &SlmpClient,
    spec: &PointSpec,
    data: &WriteData,
) -> Result<(), Box<SlmpError>> {
    let r = match data {
        WriteData::Words(v) => client.write_words(spec.addr, v).await,
        WriteData::DWords(v) => client.write_dwords(spec.addr, v).await,
        WriteData::Floats(v) => client.write_float32s(spec.addr, v).await,
        WriteData::Bits(v) => client.write_bits(spec.addr, v).await,
    };
    r.map_err(Box::new)
}

/// 写后读回并按点位类型比对（S-1 同款防线：写应答成功不等于 PLC 真的接受）。
async fn verify_single(
    client: &SlmpClient,
    spec: &PointSpec,
    data: &WriteData,
) -> Result<(), WriteErr> {
    let to_err = |e: SlmpError| WriteErr {
        msg: format!("读回 {} 失败: {e}", spec.addr),
        drop_conn: drops_connection(&e),
    };
    match data {
        WriteData::Bits(want) => {
            let got = client.read_bits(spec.addr, 1).await.map_err(to_err)?;
            let ok = match (got.first(), want.first()) {
                (Some(g), Some(w)) => crate::plugin::write_verify::verify_bit(*w, *g).is_match(),
                _ => false,
            };
            if ok {
                Ok(())
            } else {
                Err(WriteErr::biz(format!(
                    "{}(bool) 读回 {got:?}，期望 {want:?}",
                    spec.addr
                )))
            }
        }
        WriteData::Words(want) => {
            let got = client.read_words(spec.addr, 1).await.map_err(to_err)?;
            let ok = match spec.kind {
                Kind::U16 => match (want.first(), got.first()) {
                    (Some(w), Some(g)) => crate::plugin::write_verify::verify_value(
                        &SampleValue::Int(i64::from(*w)),
                        &SampleValue::Int(i64::from(*g)),
                        crate::plugin::write_verify::DEFAULT_FLOAT_RTOL,
                    )
                    .is_match(),
                    _ => false,
                },
                Kind::I16 => match (want.first(), got.first()) {
                    (Some(w), Some(g)) => crate::plugin::write_verify::verify_value(
                        &SampleValue::Int(i64::from(*w as i16)),
                        &SampleValue::Int(i64::from(*g as i16)),
                        crate::plugin::write_verify::DEFAULT_FLOAT_RTOL,
                    )
                    .is_match(),
                    _ => false,
                },
                _ => false,
            };
            if ok {
                Ok(())
            } else {
                Err(WriteErr::biz(format!(
                    "{}({}) 读回 {got:?}，期望 {want:?}",
                    spec.addr,
                    kind_name(spec.kind)
                )))
            }
        }
        WriteData::DWords(want) => {
            let got = client.read_dwords(spec.addr, 1).await.map_err(to_err)?;
            let ok = match spec.kind {
                Kind::U32 => match (want.first(), got.first()) {
                    (Some(w), Some(g)) => crate::plugin::write_verify::verify_value(
                        &SampleValue::Int(i64::from(*w)),
                        &SampleValue::Int(i64::from(*g)),
                        crate::plugin::write_verify::DEFAULT_FLOAT_RTOL,
                    )
                    .is_match(),
                    _ => false,
                },
                Kind::I32 => match (want.first(), got.first()) {
                    (Some(w), Some(g)) => crate::plugin::write_verify::verify_value(
                        &SampleValue::Int(i64::from(*w as i32)),
                        &SampleValue::Int(i64::from(*g as i32)),
                        crate::plugin::write_verify::DEFAULT_FLOAT_RTOL,
                    )
                    .is_match(),
                    _ => false,
                },
                _ => false,
            };
            if ok {
                Ok(())
            } else {
                Err(WriteErr::biz(format!(
                    "{}({}) 读回 {got:?}，期望 {want:?}",
                    spec.addr,
                    kind_name(spec.kind)
                )))
            }
        }
        WriteData::Floats(want) => {
            let got = client.read_float32s(spec.addr, 1).await.map_err(to_err)?;
            let ok = match (got.first(), want.first()) {
                (Some(g), Some(w)) => crate::plugin::write_verify::verify_value(
                    &SampleValue::Float(f64::from(*w)),
                    &SampleValue::Float(f64::from(*g)),
                    crate::plugin::write_verify::DEFAULT_FLOAT_RTOL,
                )
                .is_match(),
                _ => false,
            };
            if ok {
                Ok(())
            } else {
                Err(WriteErr::biz(format!(
                    "{}(f32) 读回 {got:?}，期望 {want:?}",
                    spec.addr
                )))
            }
        }
    }
}

/// 处理 write 命令并回报业务成败（F-2）。返回 `(结果, 是否拆连接)`。
///
/// 载荷契约（§4.6，两种等价，`address` 优先）：
/// - 原生：`{"address":"D100:u16","value":4321}`（地址须在点表中；类型可省略，
///   省略时用点表类型，声明了就必须与点表一致）
/// - HMI：`{"tag":"点位显示名","value":4321}`（按 `msg.devid` 查启动期索引，
///   本设备重名或全表多义都拒绝）
///
/// 未连接立即 `Err("not connected…")`，不排队。对端 end code 是业务失败
/// （链路保留）；超时/传输/协议错乱拆连接，下个 tick 重连。
#[expect(
    clippy::too_many_arguments,
    reason = "写路径需同时持有点表索引、配置、超时、回读指标与语义 trace 句柄"
)]
async fn handle_write(
    client: Option<&SlmpClient>,
    data: &str,
    devid: &str,
    index: &WriteIndex,
    cfg: &MelsecCfg,
    timeout: Duration,
    verify_metrics: &mut crate::plugin::write_verify::VerifyMetrics,
    sem: crate::io_trace::Semantic<'_>,
) -> (Result<(), String>, bool) {
    let req: serde_json::Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(e) => return (Err(format!("写命令 data 非 JSON: {e}")), false),
    };
    let spec = match resolve_target(&req, devid, index, cfg.profile) {
        Ok(s) => s,
        Err(e) => return (Err(e.msg), e.drop_conn),
    };
    let value = match req.get("value") {
        Some(v) => v,
        None => return (Err("写命令缺少 value".to_string()), false),
    };
    let typed = match convert_value(spec.kind, value) {
        Ok(t) => t,
        Err(e) => return (Err(e), false),
    };
    let Some(c) = client else {
        return (
            Err(format!(
                "not connected: 写命令目标 {} 无法下发（实例未连接 PLC，下个采集 tick 重连）",
                spec.addr
            )),
            false,
        );
    };
    // 语义 trace：写命令与写后回读各一问一答。
    sem.tx(|| semantic::write(spec.kind, &spec, &typed));
    let write_started = std::time::Instant::now();
    match tokio::time::timeout(timeout, send_write(c, &spec, &typed)).await {
        Ok(Ok(())) => {
            sem.rx(|| {
                format!(
                    "WR {} ack ok（{}ms）",
                    spec.addr,
                    write_started.elapsed().as_millis()
                )
            });
        }
        Ok(Err(e)) if e.kind == SlmpErrorKind::PlcEndCode => {
            let code = e.end_code.unwrap_or(0);
            sem.rx(|| {
                format!(
                    "WR {} nak（end code 0x{code:04X}，PLC 拒绝）: {}",
                    spec.addr, e.message
                )
            });
            return (
                Err(format!(
                    "PLC 拒绝写入 {}（end code 0x{code:04X}）: {}",
                    spec.addr, e.message
                )),
                false,
            );
        }
        Ok(Err(e)) => {
            let drop = drops_connection(&e);
            sem.rx(|| format!("WR {} err: {e}", spec.addr));
            return (Err(format!("写 {} 失败: {e}", spec.addr)), drop);
        }
        Err(_) => {
            sem.rx(|| format!("WR {} 超时（{timeout:?}），拆连接", spec.addr));
            return (
                Err(format!(
                    "写 {} 超时（{timeout:?}，PLC 无响应），已拆连接",
                    spec.addr
                )),
                true,
            );
        }
    }
    if cfg.verify_write {
        let verify_started = std::time::Instant::now();
        sem.tx(|| semantic::verify(&spec));
        match tokio::time::timeout(timeout, verify_single(c, &spec, &typed)).await {
            Ok(Ok(())) => {
                sem.rx(|| {
                    format!(
                        "VR {} ok（回读一致，{}ms）",
                        spec.addr,
                        verify_started.elapsed().as_millis()
                    )
                });
                verify_metrics.record_ok(verify_started.elapsed())
            }
            Ok(Err(e)) => {
                sem.rx(|| format!("VR {} mismatch: {}", spec.addr, e.msg));
                verify_metrics.record_fail(verify_started.elapsed());
                let tail = format!(
                    "（累计 {} 次；PLC 未接受写入或地址/宽度不匹配）",
                    verify_metrics.fail_count()
                );
                return (Err(format!("写后校验失败: {}{tail}", e.msg)), e.drop_conn);
            }
            Err(_) => {
                sem.rx(|| format!("VR {} 超时（{timeout:?}），拆连接", spec.addr));
                verify_metrics.record_timeout(verify_started.elapsed());
                return (
                    Err(format!(
                        "写后校验超时（{timeout:?}）：写入已发出但读回无响应（累计 {} 次），已拆连接",
                        verify_metrics.fail_count()
                    )),
                    true,
                );
            }
        }
    }
    (Ok(()), false)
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
impl Source for MelsecClient {
    fn name(&self) -> &'static str {
        "melsecClient"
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
                tracing::warn!("[melsecClient] inst {inst_id} bad config: {e}");
                return;
            }
        };
        let (expanded, acl) = match crate::model::expand::expand_with_acl(&ctx.lux, &inst.devices)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("[melsecClient] inst {inst_id} 绑定展开失败（设备未注册？）: {e}");
                return;
            }
        };
        let devices = build_devices(&expanded, &cfg, inst_id.as_str());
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

        let io_timeout = Duration::from_millis(cfg.timeout_ms);
        let mut client: Option<SlmpClient> = None;
        let mut point_bad: u64 = 0;
        let mut reconnects: u64 = 0;
        let mut verify_metrics = crate::plugin::write_verify::VerifyMetrics::default();
        // 语义 trace 句柄（§4.12）：库自管 socket，报文 trace 激活期间以收发语义行替代裸字节。
        let sem = crate::io_trace::Semantic::new(&ctx.trace_registry, inst_id.as_str());

        loop {
            tokio::select! {
                _ = token.cancelled() => {
                    tracing::info!("[melsecClient] inst {inst_id} stopping");
                    break;
                }
                msg = cmd_rx.recv() => {
                    let Some(m) = msg else { break };
                    let (result, drop_conn) = if m.cmd == "write" {
                        let write = handle_write(
                            client.as_ref(),
                            &m.data,
                            &m.devid,
                            &write_index,
                            &cfg,
                            io_timeout,
                            &mut verify_metrics,
                            sem,
                        );
                        tokio::pin!(write);
                        tokio::select! {
                            r = &mut write => r,
                            _ = token.cancelled() => {
                                tracing::warn!(
                                    "[melsecClient] inst {inst_id} 停机中断写命令 request_id={:?}",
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
                            "[melsecClient] inst {inst_id} cmd {} devid {} 失败: {e}",
                            m.cmd, m.devid
                        );
                    }
                    if drop_conn {
                        if let Some(c) = client.take() {
                            let _ = tokio::time::timeout(Duration::from_secs(1), c.close()).await;
                        }
                    }
                    verify_metrics.apply(&mut tracker);
                    ctx.ctl_registry.finish_write(m.request_id.as_deref(), result);
                }
                _ = status_log_ticker.tick() => {
                    tracing::info!(
                        "[melsecClient] inst {inst_id} 运行状态: session={} health={} ticks={} fails={} point_bad={} reconnects={}",
                        if client.is_some() { "connected" } else { "disconnected" },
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
                    if client.is_none() {
                        let conn = connect(&cfg, sem);
                        tokio::pin!(conn);
                        let conn = tokio::select! {
                            r = &mut conn => r,
                            _ = token.cancelled() => {
                                tracing::info!("[melsecClient] inst {inst_id} 停机中断建连");
                                break;
                            }
                        };
                        match conn {
                            Ok(c) => {
                                reconnects += 1;
                                tracker.extra_insert("reconnect_count", serde_json::json!(reconnects));
                                tracing::info!("[melsecClient] inst {inst_id} connected {}:{}", cfg.host, cfg.port);
                                client = Some(c);
                            }
                            Err(e) => {
                                tracker.tick_fail(&format!("connect failed: {e}"));
                                tracing::warn!("[melsecClient] inst {inst_id} connect failed: {e}");
                                if tracker.should_flush() { tracker.flush().await; }
                                continue;
                            }
                        }
                    }
                    let c = match &client { Some(c) => c, None => continue };
                    let mut tick_ok = true;
                    let mut conn_lost = false;
                    for dev in &devices {
                        let mut values = BTreeMap::new();
                        for plan in &dev.plans {
                            match run_plan(c, plan, io_timeout, sem).await {
                                Ok(items) => {
                                    for (field, res) in items {
                                        match res {
                                            Ok(v) => { values.insert(field, v); }
                                            Err(e) => {
                                                point_bad += 1;
                                                tracing::warn!("[melsecClient] inst {inst_id} dev {} 点 '{field}' 取值失败: {e}（坏值累计 {point_bad}）", dev.devid);
                                                values.insert(field, SampleValue::Null);
                                            }
                                        }
                                    }
                                }
                                Err(ReadErr::Conn(reason)) => {
                                    tracing::warn!("[melsecClient] inst {inst_id} 连接失效: {reason}");
                                    conn_lost = true;
                                    break;
                                }
                                Err(ReadErr::Biz(reason)) => {
                                    tick_ok = false;
                                    point_bad += plan.members.len() as u64;
                                    tracing::warn!(
                                        "[melsecClient] inst {inst_id} dev {} 段 {} x{} 读失败，本段 {} 点标 Null: {reason}",
                                        dev.devid,
                                        plan.start,
                                        plan.points,
                                        plan.members.len()
                                    );
                                    for m in &plan.members {
                                        values.insert(m.field.clone(), SampleValue::Null);
                                    }
                                }
                            }
                        }
                        if conn_lost {
                            for plan in &dev.plans {
                                for m in &plan.members {
                                    values.entry(m.field.clone()).or_insert(SampleValue::Null);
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
                        if let Some(c) = client.take() {
                            let _ = tokio::time::timeout(Duration::from_secs(1), c.close()).await;
                        }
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

        if let Some(c) = client {
            let _ = tokio::time::timeout(Duration::from_secs(1), c.close()).await;
        }
        tracker.set_status("stopped");
        tracker.flush().await;
        tracing::info!("[melsecClient] inst {inst_id} exited");
    }
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "melsecClient",
        create: || Box::new(MelsecClient),
        trace: crate::plugin::registry::TraceKind::Semantic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_cfg_defaults_when_only_endpoint() {
        let c = parse_cfg(&json!({"endpoint": "127.0.0.1"})).unwrap();
        assert_eq!(c.host, "127.0.0.1");
        assert_eq!(c.port, 5006);
        assert_eq!(c.profile, SlmpPlcProfile::QnU);
        assert_eq!(c.target, SlmpTargetAddress::default());
        assert_eq!(c.period_secs, 2);
        assert_eq!(c.timeout_ms, 3000);
        assert_eq!(c.max_merge_gap, collect::DEFAULT_MAX_MERGE_GAP);
    }

    #[test]
    fn parse_cfg_requires_endpoint() {
        assert!(parse_cfg(&json!({})).is_err(), "endpoint 必填");
        assert!(parse_cfg(&json!({"endpoint": "   "})).is_err());
        assert!(
            parse_cfg(&json!({"endpoint": ":5006"})).is_err(),
            "host 不得为空"
        );
    }

    #[test]
    fn parse_cfg_rejects_unknown_profile() {
        assert!(parse_cfg(&json!({"endpoint": "h", "profile": "nope"})).is_err());
    }

    #[test]
    fn parse_cfg_clamps_period_to_at_least_one() {
        let c = parse_cfg(&json!({"endpoint": "h", "period": 0})).unwrap();
        assert_eq!(c.period_secs, 1, "period 最小 1，防 ticker 空转");
    }

    #[test]
    fn parse_cfg_iq_r_profile_selects_4e() {
        let c = parse_cfg(&json!({"endpoint": "h", "profile": "melsec:iq-r"})).unwrap();
        assert_eq!(c.profile, SlmpPlcProfile::IqR);
    }

    #[test]
    fn parse_cfg_endpoint_port_overrides_default() {
        let c = parse_cfg(&json!({"endpoint": "127.0.0.1:6000"})).unwrap();
        assert_eq!(c.port, 6000);
    }

    #[test]
    fn parse_cfg_target_is_configurable_and_validated() {
        let c = parse_cfg(&json!({
            "endpoint": "h",
            "target": {"network": 1, "station": 2, "module_io": 1000, "multidrop": 3}
        }))
        .unwrap();
        assert_eq!(c.target.network, 1);
        assert_eq!(c.target.station, 2);
        assert_eq!(c.target.module_io, 1000);
        assert_eq!(c.target.multidrop, 3);

        let c = parse_cfg(&json!({"endpoint": "h", "target": {"station": 7}})).unwrap();
        assert_eq!(c.target.station, 7);
        assert_eq!(c.target.network, 0);
        assert_eq!(c.target.module_io, SlmpModuleIo::OWN_STATION);

        assert!(parse_cfg(&json!({"endpoint": "h", "target": 1})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "h", "target": {"network": 256}})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "h", "target": {"module_io": 65536}})).is_err());
    }

    #[test]
    fn parse_cfg_clamps_timeout_ms() {
        let c = parse_cfg(&json!({"endpoint": "h", "timeout_ms": 0})).unwrap();
        assert_eq!(c.timeout_ms, 100);
        let c = parse_cfg(&json!({"endpoint": "h", "timeout_ms": 999_999})).unwrap();
        assert_eq!(c.timeout_ms, 120_000);
    }

    #[test]
    fn parse_cfg_verify_write_defaults_true_and_can_disable() {
        let c = parse_cfg(&json!({"endpoint": "h"})).unwrap();
        assert!(c.verify_write, "缺省必须开写后校验");
        let c = parse_cfg(&json!({"endpoint": "h", "verify_write": false})).unwrap();
        assert!(!c.verify_write);
    }

    #[test]
    fn parse_cfg_max_merge_gap_is_configurable() {
        let c = parse_cfg(&json!({"endpoint": "h"})).unwrap();
        assert_eq!(c.max_merge_gap, 16, "合并空洞缺省 16（兼容既有行为）");
        let c = parse_cfg(&json!({"endpoint": "h", "max_merge_gap": 0})).unwrap();
        assert_eq!(c.max_merge_gap, 0, "可配置为不合并");
        let c = parse_cfg(&json!({"endpoint": "h", "max_merge_gap": 64})).unwrap();
        assert_eq!(c.max_merge_gap, 64);
    }

    fn dp(devid: &str, items: &[(&str, &str, Kind)]) -> DevPoints {
        let profile = SlmpPlcProfile::QnU;
        let members: Vec<PointSpec> = items
            .iter()
            .map(|(field, addr, kind)| PointSpec {
                field: (*field).to_string(),
                addr: SlmpAddress::parse(addr, profile).unwrap(),
                kind: *kind,
            })
            .collect();
        DevPoints {
            devid: devid.to_string(),
            plans: vec![ReadPlan {
                start: members[0].addr,
                points: 1,
                bit: false,
                members,
            }],
        }
    }

    #[test]
    fn write_index_prefers_local_tag_and_rejects_ambiguous_global() {
        let idx = WriteIndex::build(
            &[
                dp("dev1", &[("x", "D100", Kind::U16)]),
                dp("dev2", &[("x", "D200", Kind::U16)]),
            ],
            &crate::model::expand::WriteAcl::default(),
        );
        assert_eq!(idx.resolve_tag("dev1", "x").unwrap().addr.number(), 100);
        assert_eq!(idx.resolve_tag("dev2", "x").unwrap().addr.number(), 200);
        let err = idx.resolve_tag("dev3", "x").unwrap_err();
        assert!(err.contains("全表有 2 处"), "全表歧义必须报错: {err}");
        assert!(idx.resolve_tag("dev1", "nope").is_err());
    }

    #[test]
    fn write_index_rejects_duplicate_tag_within_device() {
        let idx = WriteIndex::build(
            &[dp(
                "dev1",
                &[("x", "D100", Kind::U16), ("x", "D101", Kind::U16)],
            )],
            &crate::model::expand::WriteAcl::default(),
        );
        let err = idx.resolve_tag("dev1", "x").unwrap_err();
        assert!(err.contains("重名"), "设备内重名必须报错: {err}");
    }

    #[test]
    fn write_index_resolves_addr_and_rejects_unknown() {
        let idx = WriteIndex::build(
            &[dp("dev1", &[("x", "D100", Kind::U16)])],
            &crate::model::expand::WriteAcl::default(),
        );
        let addr = SlmpAddress::parse("D100", SlmpPlcProfile::QnU).unwrap();
        assert_eq!(idx.resolve_addr(addr).unwrap().field, "x");
        let unknown = SlmpAddress::parse("D999", SlmpPlcProfile::QnU).unwrap();
        let err = idx.resolve_addr(unknown).unwrap_err();
        assert!(err.contains("不在点表"), "未配置地址必须拒绝: {err}");
    }

    /// T2.4：rw=r 的 tag 与地址都拒写。
    #[test]
    fn write_index_rejects_readonly_tag_and_addr() {
        let mut acl = crate::model::expand::WriteAcl::default();
        acl.insert("dev1", "x", crate::model::types::TagRw::R);
        let idx = WriteIndex::build(&[dp("dev1", &[("x", "D100", Kind::U16)])], &acl);
        let e = idx.resolve_tag("dev1", "x").unwrap_err();
        assert!(e.contains("rw=r"), "{e}");
        let addr = SlmpAddress::parse("D100", SlmpPlcProfile::QnU).unwrap();
        let e = idx.resolve_addr(addr).unwrap_err();
        assert!(e.contains("rw=r"), "{e}");
    }

    #[test]
    fn resolve_target_native_addr_type_must_match_point_table() {
        let idx = WriteIndex::build(
            &[dp("dev1", &[("x", "D100", Kind::U16)])],
            &crate::model::expand::WriteAcl::default(),
        );
        let ok = resolve_target(
            &json!({"address": "D100:u16", "value": 1}),
            "dev1",
            &idx,
            SlmpPlcProfile::QnU,
        )
        .unwrap();
        assert_eq!(ok.field, "x");
        // 省略类型 → 用点表类型
        let ok = resolve_target(
            &json!({"address": "D100", "value": 1}),
            "dev1",
            &idx,
            SlmpPlcProfile::QnU,
        )
        .unwrap();
        assert_eq!(ok.kind, Kind::U16);
        // 声明类型与点表不一致 → 拒绝，不猜
        let err = resolve_target(
            &json!({"address": "D100:f32", "value": 1}),
            "dev1",
            &idx,
            SlmpPlcProfile::QnU,
        )
        .unwrap_err();
        assert!(err.msg.contains("不一致"), "类型冲突必须拒绝: {}", err.msg);
    }

    #[test]
    fn convert_value_is_strict_per_kind() {
        assert_eq!(
            convert_value(Kind::U16, &json!(4321)).unwrap(),
            WriteData::Words(vec![4321])
        );
        assert!(convert_value(Kind::U16, &json!(-1)).is_err());
        assert!(convert_value(Kind::U16, &json!(65536)).is_err());
        assert!(convert_value(Kind::U16, &json!(1.5)).is_err());
        assert_eq!(
            convert_value(Kind::I16, &json!(-1)).unwrap(),
            WriteData::Words(vec![0xFFFF])
        );
        assert!(convert_value(Kind::I16, &json!(32768)).is_err());
        assert_eq!(
            convert_value(Kind::U32, &json!(4_000_000_000u64)).unwrap(),
            WriteData::DWords(vec![4_000_000_000])
        );
        assert!(convert_value(Kind::U32, &json!(4_294_967_296u64)).is_err());
        assert_eq!(
            convert_value(Kind::I32, &json!(-2)).unwrap(),
            WriteData::DWords(vec![0xFFFF_FFFE])
        );
        assert_eq!(
            convert_value(Kind::F32, &json!(1.5)).unwrap(),
            WriteData::Floats(vec![1.5])
        );
        assert!(
            convert_value(Kind::F32, &json!(1e300)).is_err(),
            "f64 转 f32 溢出必须拒绝"
        );
        assert_eq!(
            convert_value(Kind::Bit, &json!(true)).unwrap(),
            WriteData::Bits(vec![true])
        );
        assert_eq!(
            convert_value(Kind::Bit, &json!(1)).unwrap(),
            WriteData::Bits(vec![true])
        );
        assert!(convert_value(Kind::Bit, &json!(2)).is_err());
        assert!(convert_value(Kind::Bit, &json!("true")).is_err());
    }

    #[test]
    fn write_error_classification_keeps_link_on_plc_end_code() {
        let mut e = SlmpError::new("end code");
        e.kind = SlmpErrorKind::PlcEndCode;
        assert!(!drops_connection(&e), "对端明确拒绝是业务失败，不拆连接");
        let mut e = SlmpError::new("timeout");
        e.kind = SlmpErrorKind::Timeout;
        assert!(drops_connection(&e), "超时必须拆连接");
        let mut e = SlmpError::new("malformed");
        e.kind = SlmpErrorKind::MalformedResponse;
        assert!(drops_connection(&e), "协议错乱必须拆连接");
    }
    /// 开关开启档：`melsec` feature 打开时 `melsecClient` 必须在注册表里
    /// （反向档——关 feature 后优雅降级——由 `tests/feature_gate_e2e.rs` 覆盖）。
    #[test]
    fn registered_when_feature_enabled() {
        const WANT: &str = "melsecClient";
        let names = crate::plugin::registry::source_names();
        assert!(
            names.contains(&WANT),
            "带 melsec feature 构建应注册 {WANT}，实际: {names:?}"
        );
    }
}
