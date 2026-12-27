//! DL/T 645-2007 电能表南向采集插件（`dlt645Client`，feature `dlt645`）。
//!
//! 首版范围（TODO §2，D1/D2）：只实现 2007 版；独立 feature，不并入 `proto-extra`。
//! 传输支持串口（8E1 缺省，2400bps）与 TCP（默认端口 2404，可用 `tcp://host:port`
//! 或裸 `host:port`）。纯自研 sans-I/O 帧/DI 编解码，零新增依赖。
//!
//! **配置（`app_config`）**：
//! - `transport`: `"serial"`（缺省）或 `"tcp"`；
//! - `serial`: 串口路径（serial 必填）；`baud` 2400、`data_bits` 8、`parity` even、`stop_bits` 1；
//! - `endpoint`: `host:port`（tcp 必填，缺省端口 2404，可带 `tcp://` 前缀）；
//! - `station`: 表地址（1..=12 位十进制数字，左补 0 为 12 位 BCD，必填）；
//! - `period`（秒，缺省 2，可被 `bind.interval_ms` 覆盖）、`timeout_ms`（缺省 1000）；
//! - `preamble`（缺省 true：发送 4 个 FE 前导字节）；
//! - `password`（8 位十六进制 `PA P0 P1 P2`，缺省 `00000000`）、`operator`（8 位十六进制，缺省 `00000000`）；
//! - `verify_write`（写后回读校验，缺省 false，沿用 T2.1 口径）。
//!
//! **点位地址**：`[dlt645:]<DI8>[:<type>]`，例如 `dlt645:00010000:f32`（正向有功总电能）、
//! `02010100:f32`（A 相电压）、`04000402:str`（表号）、`04000103:u16`（最大需量周期，可写）。
//! 未知 DI / FF 数据块 / 字符串格式配数值类型在装配期 warn 跳过；可写 DI 受 `WriteAcl` 约束。
//! 首版只支持单 DI 读（C=0x11）与写（C=0x14），不实现 0x12 后续帧、广播校时/冻结与 1997 版。

mod address;
mod frame;
mod link;

use crate::host::HostContext;
use crate::plugin::collect_group::{CollectGroup, GroupScheduler};
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::stat_tracker::StatTracker;
use crate::plugin::traits::Source;
use crate::plugin::write_verify::{verify_value, VerifyMetrics, VerifyOutcome, DEFAULT_FLOAT_RTOL};
use crate::types::{CtlMessage, Sample, SampleValue};
use address::{DataId, PointSpec};
use async_trait::async_trait;
use frame::MeterAddr;
use link::Dlt645Link;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// 采集插件（注册名 `dlt645Client`）。
#[derive(Debug)]
pub struct Dlt645Client;

pub(crate) const DEFAULT_PERIOD_SECS: u64 = 2;
pub(crate) const DEFAULT_TIMEOUT_MS: u64 = 1000;
pub(crate) const DEFAULT_TCP_PORT: u16 = 2404;
/// 串口缺省波特率（国标 5.3.5 标准速率，缺省 2400bps）。
pub(crate) const DEFAULT_BAUD: u32 = 2400;
pub(crate) const DEFAULT_DATA_BITS: u8 = 8;
pub(crate) const DEFAULT_STOP_BITS: u8 = 1;
pub(crate) const DEFAULT_PASSWORD: &str = "00000000";
pub(crate) const DEFAULT_OPERATOR: &str = "00000000";

/// 传输类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportKind {
    Tcp,
    Serial,
}

/// 串口校验位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SerialParity {
    None,
    Even,
    Odd,
}

/// 插件配置（`InstConfig.app_config` 解析结果）。
#[derive(Debug, Clone)]
pub(crate) struct Dlt645Cfg {
    pub(crate) transport: TransportKind,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) serial: String,
    pub(crate) baud: u32,
    pub(crate) data_bits: u8,
    pub(crate) parity: SerialParity,
    pub(crate) stop_bits: u8,
    pub(crate) station: MeterAddr,
    pub(crate) period: u64,
    pub(crate) timeout_ms: u64,
    pub(crate) preamble: bool,
    pub(crate) password: [u8; 4],
    pub(crate) operator: [u8; 4],
    pub(crate) verify_write: bool,
}

impl Dlt645Cfg {
    pub(crate) fn io_timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }
}

/// 解析 `app_config`；必填或非法配置在装配期直接报错。
pub(crate) fn parse_cfg(app: &serde_json::Value) -> Result<Dlt645Cfg, String> {
    let transport = match app
        .get("transport")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("serial")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "serial" => TransportKind::Serial,
        "tcp" => TransportKind::Tcp,
        other => {
            return Err(format!(
                "未知 DL/T 645 transport '{other}'（支持 serial/tcp）"
            ))
        }
    };

    let station_raw = app
        .get("station")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "app_config.station missing（表地址，1..=12 位十进制数字）".to_string())?;
    let station = MeterAddr::parse(station_raw)?;

    let mut host = String::new();
    let mut port = DEFAULT_TCP_PORT;
    let mut serial = String::new();
    let mut baud: u32 = DEFAULT_BAUD;
    let mut data_bits = DEFAULT_DATA_BITS;
    let mut parity = SerialParity::Even;
    let mut stop_bits = DEFAULT_STOP_BITS;

    match transport {
        TransportKind::Tcp => {
            let endpoint = app
                .get("endpoint")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "transport=tcp 时必须配置 app_config.endpoint（host:port）".to_string()
                })?;
            let (h, p) = parse_endpoint(endpoint, DEFAULT_TCP_PORT)?;
            host = h;
            port = p;
        }
        TransportKind::Serial => {
            serial = app
                .get("serial")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "transport=serial 时必须配置 app_config.serial".to_string())?
                .to_string();
            let baud_raw = app
                .get("baud")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(u64::from(DEFAULT_BAUD));
            if !(300..=4_000_000).contains(&baud_raw) {
                return Err(format!("baud={baud_raw} 超出 300..=4000000"));
            }
            baud = baud_raw as u32;
            let data_bits_raw = app
                .get("data_bits")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(u64::from(DEFAULT_DATA_BITS));
            if !(5..=8).contains(&data_bits_raw) {
                return Err(format!("data_bits={data_bits_raw} 非法（只支持 5..=8）"));
            }
            data_bits = data_bits_raw as u8;
            parity = match app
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
            let stop_bits_raw = app
                .get("stop_bits")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(u64::from(DEFAULT_STOP_BITS));
            if !(1..=2).contains(&stop_bits_raw) {
                return Err(format!("stop_bits={stop_bits_raw} 非法（只支持 1/2）"));
            }
            stop_bits = stop_bits_raw as u8;
        }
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
        .clamp(100, 120_000);
    let preamble = app
        .get("preamble")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let password = parse_code4(app, "password", DEFAULT_PASSWORD)?;
    let operator = parse_code4(app, "operator", DEFAULT_OPERATOR)?;
    let verify_write = app
        .get("verify_write")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok(Dlt645Cfg {
        transport,
        host,
        port,
        serial,
        baud,
        data_bits,
        parity,
        stop_bits,
        station,
        period,
        timeout_ms,
        preamble,
        password,
        operator,
        verify_write,
    })
}

fn parse_endpoint(raw: &str, default_port: u16) -> Result<(String, u16), String> {
    let s = raw.trim();
    let s = s
        .strip_prefix("tcp://")
        .or_else(|| s.strip_prefix("TCP://"))
        .unwrap_or(s);
    if s.is_empty() {
        return Err("DL/T 645 endpoint 为空".to_string());
    }
    match s.rsplit_once(':') {
        Some((host, port)) => {
            let host = host.trim();
            if host.is_empty() {
                return Err(format!("DL/T 645 endpoint '{raw}' 缺少主机名"));
            }
            let port: u16 = port
                .trim()
                .parse()
                .map_err(|_| format!("DL/T 645 endpoint '{raw}' 的端口非法"))?;
            if port == 0 {
                return Err(format!("DL/T 645 endpoint '{raw}' 的端口不能是 0"));
            }
            Ok((host.to_string(), port))
        }
        None => Ok((s.to_string(), default_port)),
    }
}

fn parse_code4(app: &serde_json::Value, key: &str, default: &str) -> Result<[u8; 4], String> {
    let raw = match app.get(key) {
        None | Some(serde_json::Value::Null) => default,
        Some(v) => v
            .as_str()
            .ok_or_else(|| format!("app_config.{key} 必须是 8 位十六进制字符串"))?,
    };
    let s = raw.trim();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "app_config.{key}='{raw}' 非法（应为 8 位十六进制，如 00000000 / 04000000）"
        ));
    }
    let mut out = [0u8; 4];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("app_config.{key}='{raw}' 含非法十六进制"))?;
    }
    Ok(out)
}

/// 一个已装配点位。
#[derive(Debug, Clone)]
struct PointEntry {
    field: String,
    addr: String,
    spec: PointSpec,
}

/// 每设备点位表。
#[derive(Debug)]
struct DevPoints {
    devid: String,
    points: Vec<PointEntry>,
}

/// 展开后的设备点表 → 插件内部点表（坏点 warn 跳过）。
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
            match address::parse_with_fallback(&c.value, &c.r#type) {
                Ok(spec) => points.push(PointEntry {
                    field,
                    addr: c.value.clone(),
                    spec,
                }),
                Err(e) => tracing::warn!(
                    "[dlt645Client] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 类型 '{}' 非法，跳过: {e}",
                    dev.value,
                    c.value,
                    c.r#type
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

/// 写目标索引（tag / DI → 点位规约 + 写权限）。
#[derive(Debug, Default)]
struct WriteIndex {
    acl: crate::model::expand::WriteAcl,
    by_devid: HashMap<String, HashMap<String, PointEntry>>,
    global: HashMap<String, Vec<(String, PointEntry)>>,
    addr_by_devid: HashMap<String, HashMap<DataId, PointEntry>>,
    addr_global: HashMap<DataId, Vec<(String, PointEntry)>>,
}

impl WriteIndex {
    fn new(acl: crate::model::expand::WriteAcl) -> Self {
        Self {
            acl,
            ..Self::default()
        }
    }

    fn insert(&mut self, devid: &str, entry: PointEntry) {
        self.by_devid
            .entry(devid.to_string())
            .or_default()
            .insert(entry.field.clone(), entry.clone());
        self.global
            .entry(entry.field.clone())
            .or_default()
            .push((devid.to_string(), entry.clone()));
        self.addr_by_devid
            .entry(devid.to_string())
            .or_default()
            .insert(entry.spec.di, entry.clone());
        self.addr_global
            .entry(entry.spec.di)
            .or_default()
            .push((devid.to_string(), entry));
    }

    fn by_tag(&self, devid: &str, tag: &str) -> Result<PointEntry, String> {
        if let Some(entry) = self.by_devid.get(devid).and_then(|m| m.get(tag)) {
            self.acl.check(devid, &entry.field)?;
            return Ok(entry.clone());
        }
        match self.global.get(tag).map(Vec::as_slice) {
            Some([(d, entry)]) => {
                self.acl.check(d, &entry.field)?;
                Ok(entry.clone())
            }
            Some(hits) => Err(format!(
                "写命令 tag '{tag}' 在设备 {devid} 不存在，且全表有 {} 处同名点位（{:?}），无法确定目标",
                hits.len(),
                hits.iter().map(|(d, _)| d.as_str()).collect::<Vec<_>>()
            )),
            None => Err(format!(
                "写命令 tag '{tag}' 在设备 {devid} 与全表均无此点位"
            )),
        }
    }

    fn by_addr(&self, devid: &str, di: DataId) -> Result<Option<PointEntry>, String> {
        if let Some(entry) = self.addr_by_devid.get(devid).and_then(|m| m.get(&di)) {
            self.acl.check(devid, &entry.field)?;
            return Ok(Some(entry.clone()));
        }
        match self.addr_global.get(&di).map(Vec::as_slice) {
            Some([(d, entry)]) => {
                self.acl.check(d, &entry.field)?;
                Ok(Some(entry.clone()))
            }
            Some(hits) => Err(format!(
                "写命令 DI {di} 在设备 {devid} 不存在，且全表有 {} 处同名 DI（{:?}），无法确定目标",
                hits.len(),
                hits.iter().map(|(d, _)| d.as_str()).collect::<Vec<_>>()
            )),
            None => Ok(None),
        }
    }
}

#[derive(Debug)]
struct PreparedWrite {
    entry: PointEntry,
    payload: Vec<u8>,
    expected: SampleValue,
}

impl PreparedWrite {
    fn build(data: &str, devid: &str, index: &WriteIndex) -> Result<Self, String> {
        let req: serde_json::Value =
            serde_json::from_str(data).map_err(|e| format!("写命令 data 非 JSON: {e}"))?;
        let entry = if let Some(raw) = req.get("address").and_then(|v| v.as_str()) {
            let di = address::parse_di(raw)?;
            index.by_addr(devid, di)?.ok_or_else(|| {
                format!("写命令地址 {di} 不在点表中（未配置为采集点/未绑定权限，拒绝写入）")
            })?
        } else if let Some(tag) = req.get("tag").and_then(|v| v.as_str()) {
            index.by_tag(devid, tag)?
        } else {
            return Err(
                "写命令缺少 address/tag（HMI 发 tag=点位显示名，原生客户端发 address）".to_string(),
            );
        };
        let value = match req.get("value") {
            Some(v) => json_to_sample_value(v),
            None => return Err("写命令缺少 value".to_string()),
        };
        let payload = entry.spec.encode_write(&value)?;
        let expected = entry.spec.decode(&payload)?;
        Ok(Self {
            entry,
            payload,
            expected,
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

async fn handle_write(
    link: &mut Option<Dlt645Link>,
    cfg: &Dlt645Cfg,
    data: &str,
    devid: &str,
    index: &WriteIndex,
    verify_metrics: &mut VerifyMetrics,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let prepared = PreparedWrite::build(data, devid, index)?;
    let io_timeout = cfg.io_timeout();
    let di = prepared.entry.spec.di;
    let write_res = {
        let Some(conn) = link.as_mut() else {
            return Err(format!(
                "写命令目标 DI {di} 无法下发：实例未连接电表（下个采集 tick 重连）"
            ));
        };
        conn.write_point(
            &prepared.entry.spec,
            &prepared.payload,
            cfg.password,
            cfg.operator,
            io_timeout,
            cancel,
        )
        .await
    };
    if let Err(e) = write_res {
        if e.is_connection_loss() {
            *link = None;
        }
        return Err(format!("写 DI {di} 失败: {e}"));
    }

    if cfg.verify_write {
        let started = std::time::Instant::now();
        let verify_res = {
            let conn = link.as_mut().expect("写成功后链路仍在");
            conn.read_point(&prepared.entry.spec, io_timeout, cancel)
                .await
        };
        match verify_res {
            Ok(got) => {
                let outcome: VerifyOutcome =
                    verify_value(&prepared.expected, &got, DEFAULT_FLOAT_RTOL);
                if outcome.is_match() {
                    verify_metrics.record_ok(started.elapsed());
                } else {
                    verify_metrics.record_fail(started.elapsed());
                    let reason = match outcome {
                        VerifyOutcome::Match => String::new(),
                        VerifyOutcome::Mismatch { reason } => reason,
                    };
                    return Err(format!(
                        "写后校验失败: DI {di} {reason}（累计 {} 次；电表未接受写入或地址/宽度不匹配）",
                        verify_metrics.fail_count()
                    ));
                }
            }
            Err(e) => {
                let lost = e.is_connection_loss();
                if lost {
                    *link = None;
                }
                if e.is_timeout() {
                    verify_metrics.record_timeout(started.elapsed());
                    return Err(format!(
                        "写后校验超时（{io_timeout:?}）：写入已发出但读回无响应（累计 {} 次）",
                        verify_metrics.fail_count()
                    ));
                }
                verify_metrics.record_fail(started.elapsed());
                return Err(format!("写后校验失败: DI {di} 读回失败: {e}"));
            }
        }
    }
    Ok(())
}

#[async_trait]
impl Source for Dlt645Client {
    fn name(&self) -> &'static str {
        "dlt645Client"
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
                tracing::warn!("[dlt645Client] inst {inst_id} bad config: {e}");
                return;
            }
        };
        let (expanded, acl) = match crate::model::expand::expand_with_acl(&ctx.lux, &inst.devices)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("[dlt645Client] inst {inst_id} 绑定展开失败（设备未注册？）: {e}");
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
                tracing::error!("[dlt645Client] inst {inst_id} 采集组配置非法: {e}");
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

        let mut link: Option<Dlt645Link> = None;
        let mut reconnects: u64 = 0;
        let mut point_bad: u64 = 0;
        let mut exception_count: u64 = 0;
        let mut verify_metrics = VerifyMetrics::default();
        let io_timeout = cfg.io_timeout();

        loop {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    tracing::info!("[dlt645Client] inst {inst_id} stopping");
                    break;
                }
                msg = cmd_rx.recv() => {
                    let Some(m) = msg else { break };
                    let result = if m.cmd == "write" {
                        handle_write(
                            &mut link,
                            &cfg,
                            &m.data,
                            &m.devid,
                            &write_index,
                            &mut verify_metrics,
                            &token,
                        )
                        .await
                    } else {
                        tracing::info!("[dlt645Client] inst {inst_id} unknown cmd: {}", m.cmd);
                        Err(format!("实例不支持命令 '{}'（仅 write）", m.cmd))
                    };
                    if let Err(e) = &result {
                        tracing::warn!(
                            "[dlt645Client] inst {inst_id} cmd {} devid {} 失败: {e}",
                            m.cmd,
                            m.devid
                        );
                    }
                    verify_metrics.apply(&mut tracker);
                    ctx.ctl_registry.finish_write(m.request_id.as_deref(), result);
                }
                _ = status_log_ticker.tick() => {
                    tracing::info!(
                        "[dlt645Client] inst {inst_id} 运行状态: session={} health={} ticks={} fails={} point_bad={} reconnects={}",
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
                _ = crate::plugin::collect_group::wait_until(scheduler.next_deadline()) => {
                    let Some(gi) = scheduler.take_due(std::time::Instant::now()) else {
                        continue;
                    };
                    let group_interval = scheduler.interval(gi);
                    let tick_started = std::time::Instant::now();
                    if link.is_none() {
                        match Dlt645Link::connect(&cfg, &token, inst_id.as_str(), &ctx.trace_registry)
                            .await
                        {
                            Ok(conn) => {
                                reconnects = reconnects.saturating_add(1);
                                tracker.extra_insert(
                                    "reconnect_count",
                                    serde_json::json!(reconnects),
                                );
                                tracing::info!(
                                    "[dlt645Client] inst {inst_id} 645 链路已建立（第 {reconnects} 次）"
                                );
                                link = Some(conn);
                            }
                            Err(e) => {
                                if token.is_cancelled() {
                                    break;
                                }
                                tracker.tick_fail(&format!("connect failed: {e}"));
                                tracing::warn!(
                                    "[dlt645Client] inst {inst_id} 连接电表失败: {e}"
                                );
                                scheduler.record(gi, false, tick_started.elapsed());
                                scheduler.sync_extra(&mut tracker);
                                continue;
                            }
                        }
                    }
                    let mut tick_ok = true;
                    let mut conn_lost = false;
                    let mut cancelled = false;
                    {
                        let conn = link.as_mut().expect("link 刚建立");
                        for &di in &group_devs[gi] {
                            let dev = &devices[di];
                            if dev.points.is_empty() {
                                continue;
                            }
                            let mut values = BTreeMap::new();
                            for (idx, p) in dev.points.iter().enumerate() {
                                let res = conn
                                    .read_point(&p.spec, io_timeout, &token)
                                    .await;
                                match res {
                                    Ok(v) => {
                                        values.insert(p.field.clone(), v);
                                    }
                                    Err(e) if e.is_cancelled() => {
                                        cancelled = true;
                                        break;
                                    }
                                    Err(e) if e.is_connection_loss() => {
                                        tick_ok = false;
                                        conn_lost = true;
                                        tracing::warn!(
                                            "[dlt645Client] inst {inst_id} 点位 '{}'({}) 读失败: {e}",
                                            p.field,
                                            p.addr
                                        );
                                        for rest in &dev.points[idx..] {
                                            values.insert(rest.field.clone(), SampleValue::Null);
                                        }
                                        break;
                                    }
                                    Err(e) => {
                                        point_bad = point_bad.saturating_add(1);
                                        if e.is_exception() {
                                            exception_count = exception_count.saturating_add(1);
                                        }
                                        tracing::warn!(
                                            "[dlt645Client] inst {inst_id} 点位 '{}'({}) 读取失败: {e}；投递 Null",
                                            p.field,
                                            p.addr
                                        );
                                        values.insert(p.field.clone(), SampleValue::Null);
                                    }
                                }
                            }
                            if cancelled {
                                break;
                            }
                            if conn_lost {
                                let _ = send_device_sample(&tx, &ctx.hwid, &dev.devid, values).await;
                                break;
                            }
                            if !send_device_sample(&tx, &ctx.hwid, &dev.devid, values).await {
                                break;
                            }
                        }
                    }
                    if cancelled {
                        break;
                    }
                    if conn_lost {
                        link = None;
                        tracker.tick_fail("connection lost");
                    }
                    let elapsed = tick_started.elapsed();
                    if tick_ok {
                        tracker.tick_ok(elapsed.as_millis() as u64);
                    }
                    scheduler.record(gi, tick_ok, elapsed);
                    scheduler.sync_extra(&mut tracker);
                    if point_bad > 0 {
                        tracker.extra_insert("point_bad_count", serde_json::json!(point_bad));
                    }
                    if exception_count > 0 {
                        tracker.extra_insert(
                            "exception_count",
                            serde_json::json!(exception_count),
                        );
                    }
                    if elapsed > group_interval {
                        tracing::warn!(
                            "[dlt645Client] inst {inst_id} 采集组 '{}' 本拍耗时 {elapsed:?} 超过组周期 {group_interval:?}",
                            scheduler.name(gi)
                        );
                    }
                    if tracker.should_flush() {
                        tracker.flush().await;
                    }
                }
            }
        }

        drop(link);
        tracker.set_status("stopped");
        tracker.flush().await;
        tracing::info!("[dlt645Client] inst {inst_id} exited");
    }
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "dlt645Client",
        create: || Box::new(Dlt645Client),
        trace: crate::plugin::registry::TraceKind::Raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::TagRw;
    use serde_json::json;

    fn cfg_from(v: serde_json::Value) -> Dlt645Cfg {
        parse_cfg(&v).expect("配置应合法")
    }

    #[test]
    fn parse_cfg_defaults_match_645_2007_serial() {
        let cfg = cfg_from(json!({"serial": "/dev/ttyUSB0", "station": "111111111111"}));
        assert_eq!(cfg.transport, TransportKind::Serial);
        assert_eq!(cfg.baud, 2400);
        assert_eq!(cfg.data_bits, 8);
        assert_eq!(cfg.parity, SerialParity::Even);
        assert_eq!(cfg.stop_bits, 1);
        assert_eq!(cfg.station.to_string(), "111111111111");
        assert_eq!(cfg.period, 2);
        assert_eq!(cfg.timeout_ms, 1000);
        assert!(cfg.preamble);
        assert_eq!(cfg.password, [0, 0, 0, 0]);
        assert_eq!(cfg.operator, [0, 0, 0, 0]);
        assert!(!cfg.verify_write);
    }

    #[test]
    fn parse_cfg_accepts_tcp_and_rejects_bad_values() {
        let cfg = cfg_from(json!({
            "transport": "tcp",
            "endpoint": "tcp://127.0.0.1:2404",
            "station": "1",
            "password": "04000000",
            "verify_write": true,
        }));
        assert_eq!(cfg.transport, TransportKind::Tcp);
        assert_eq!((cfg.host.as_str(), cfg.port), ("127.0.0.1", 2404));
        assert_eq!(cfg.station.to_string(), "000000000001");
        assert_eq!(cfg.password, [0x04, 0, 0, 0]);
        assert!(cfg.verify_write);

        assert!(parse_cfg(&json!({})).is_err());
        assert!(parse_cfg(&json!({"serial": "x"})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "station": "12A"})).is_err());
        assert!(parse_cfg(&json!({"transport": "tcp", "station": "1"})).is_err());
        assert!(parse_cfg(&json!({"transport": "foo", "station": "1"})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "station": "1", "baud": 100})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "station": "1", "parity": "mark"})).is_err());
        assert!(parse_cfg(&json!({"serial": "x", "station": "1", "password": "04"})).is_err());
        assert!(
            parse_cfg(&json!({"transport": "tcp", "endpoint": "127.0.0.1:0", "station": "1"}))
                .is_err()
        );
    }

    fn point_entry(field: &str, addr: &str, ty: &str) -> PointEntry {
        PointEntry {
            field: field.to_string(),
            addr: addr.to_string(),
            spec: address::parse_with_fallback(addr, ty).unwrap(),
        }
    }

    #[test]
    fn prepared_write_resolves_tag_address_and_acl() {
        let mut index = WriteIndex::default();
        index.insert("devM", point_entry("period", "04000103", "u16"));
        index.insert("devM", point_entry("energy", "00010000", "f32"));
        index.acl.insert("devM", "energy", TagRw::R);

        let by_tag = PreparedWrite::build(r#"{"tag":"period","value":15}"#, "devM", &index)
            .expect("tag 应解析到 04000103");
        assert_eq!(by_tag.entry.spec.di.to_string(), "04000103");
        assert_eq!(by_tag.payload, vec![0x15]);
        assert_eq!(by_tag.expected, SampleValue::UInt(15));

        let by_addr = PreparedWrite::build(
            r#"{"address":"dlt645:04000103:u16","value":16}"#,
            "devM",
            &index,
        )
        .expect("address 应解析");
        assert_eq!(by_addr.payload, vec![0x16]);

        let err = PreparedWrite::build(r#"{"tag":"energy","value":1}"#, "devM", &index)
            .expect_err("rw=r 必须拒绝写入");
        assert!(err.contains("只读"), "错误文本应含只读: {err}");

        let err = PreparedWrite::build(r#"{"tag":"period","value":1.5}"#, "devM", &index)
            .expect_err("精度超限必须拒绝");
        assert!(err.contains("精度"), "错误文本应含精度: {err}");

        let err = PreparedWrite::build(r#"{"address":"04000104","value":1}"#, "devM", &index)
            .expect_err("未配置点位必须拒绝");
        assert!(err.contains("不在点表"), "错误文本应含不在点表: {err}");

        let err = PreparedWrite::build(r#"{"tag":"energy","value":1}"#, "devM", &index)
            .expect_err("只读 DI 也必须拒绝");
        assert!(err.contains("只读"), "错误文本应含只读: {err}");
    }

    #[test]
    fn build_devices_skips_unknown_di_and_keeps_valid() {
        use crate::types::{ChildSpec, DeviceSpec};
        let dev = DeviceSpec {
            label: "meter".into(),
            value: "devM".into(),
            children: vec![
                ChildSpec {
                    label: "voltage".into(),
                    value: "dlt645:02010100:f32".into(),
                    r#type: "f32".into(),
                    props: None,
                },
                ChildSpec {
                    label: "bad".into(),
                    value: "99000000".into(),
                    r#type: "f32".into(),
                    props: None,
                },
            ],
            slave_id: None,
        };
        let devices = build_devices(&[dev], "inst1");
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].points.len(), 1);
        assert_eq!(devices[0].points[0].field, "voltage");
        assert_eq!(devices[0].points[0].spec.output, address::ValueKind::Float);
    }
}
