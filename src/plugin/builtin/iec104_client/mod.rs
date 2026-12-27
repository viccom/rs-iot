//! IEC 60870-5-104 南向采集插件（`iec104Client`）。
//!
//! 事件推送型：库的接收 task 回调 → `Bridge` → 主 task；总召用 `Asdu` 直构
//! （库无 `send_interrogation` 且 `Asdu::parse` 不适用于无 IOA 的系统命令）。
//! 写确认语义（T2.3）：等待对端 `ActCon`（COT=7）即业务确认，不做监视方向回读；
//! 监视方向回读属可选增强，不在统一 `verify_write` 范围内。

mod asdu;
mod points;
mod semantic;
mod write;

use crate::host::HostContext;
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::traits::Source;
use crate::types::{CtlMessage, Sample, SampleValue};
use async_trait::async_trait;
use iec104::asdu::Asdu;
use iec104::client::{Client, ClientCallback};
use iec104::config::{ClientConfig, ProtocolConfig};
use points::{CommandAck, Event, PointType};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

/// 采集插件（注册名 `iec104Client`）。
#[derive(Debug)]
pub struct Iec104Client;

#[derive(Debug, Clone)]
pub(crate) struct Iec104Cfg {
    host: String,
    port: u16,
    ca: u16,
    originator: u8,
    timeout_ms: u64,
    t0_secs: u64,
    t1_secs: u64,
    t2_secs: u64,
    t3_secs: u64,
    k: u16,
    w: u16,
    gi_on_start: bool,
    gi_interval_secs: u64,
    /// 选择-执行（SBO）两段下发：先 `select`（S/E=1，对端只登记不生效），
    /// 收到正向确认后再 `execute`。缺省 false = 单帧直接执行（现场多数设备语义）。
    select_before_operate: bool,
}

impl Iec104Cfg {
    fn io_timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }
}

pub(crate) fn parse_cfg(app: &serde_json::Value) -> Result<Iec104Cfg, String> {
    let endpoint = app
        .get("endpoint")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "app_config.endpoint missing".to_string())?;
    let (host, port) = parse_endpoint(endpoint, 2404)?;
    let ca = app
        .get("ca")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if ca > u64::from(u16::MAX) {
        return Err(format!("ca={ca} 超出 u16"));
    }
    let originator = app
        .get("originator_address")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if originator > 255 {
        return Err(format!("originator_address={originator} 超出 u8"));
    }
    let timeout_ms = app
        .get("timeout_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(3000)
        .clamp(100, 120_000);
    let t0_secs = json_secs(app, "t0", 10)?;
    let t1_secs = json_secs(app, "t1", 15)?;
    let t2_secs = json_secs(app, "t2", 10)?;
    let t3_secs = json_secs(app, "t3", 20)?;
    if !(t2_secs < t1_secs && t1_secs < t3_secs) {
        return Err(format!(
            "IEC104 时间参数必须 t2 < t1 < t3（当前 {t2_secs}/{t1_secs}/{t3_secs}）"
        ));
    }
    let k = app
        .get("k")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(12);
    let w = app
        .get("w")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(8);
    if !(1..=u64::from(u16::MAX)).contains(&k) || !(1..=u64::from(u16::MAX)).contains(&w) {
        return Err(format!("IEC104 k/w 必须在 1..=65535（当前 {k}/{w}）"));
    }
    if w > (k * 2) / 3 {
        return Err(format!("IEC104 w={w} 超过规范上限 ⌊2k/3⌋={}", (k * 2) / 3));
    }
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
    Ok(Iec104Cfg {
        host,
        port,
        ca: ca as u16,
        originator: originator as u8,
        timeout_ms,
        t0_secs,
        t1_secs,
        t2_secs,
        t3_secs,
        k: k as u16,
        w: w as u16,
        gi_on_start,
        gi_interval_secs,
        select_before_operate,
    })
}

fn json_secs(app: &serde_json::Value, key: &str, default: u64) -> Result<u64, String> {
    let Some(raw) = app.get(key) else {
        return Ok(default);
    };
    let n = raw
        .as_u64()
        .ok_or_else(|| format!("app_config.{key} 必须是整数秒"))?;
    if !(1..=86_400).contains(&n) {
        return Err(format!("app_config.{key}={n} 超出 1..=86400 秒"));
    }
    Ok(n)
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

#[derive(Debug, Clone)]
struct PointSpec {
    field: String,
    ca: u16,
    ioa: u32,
    kind: PointType,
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
                    "[iec104Client] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 非法，跳过: {e}",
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
                    .entry((p.ca, p.ioa, p.kind.type_id() as u8))
                    .or_default()
                    .push((dev.devid.clone(), p.field.clone()));
            }
        }
        idx
    }

    fn hits(&self, p: &points::PointUpdate) -> Option<&[(String, String)]> {
        self.map.get(&(p.ca, p.ioa, p.tid as u8)).map(Vec::as_slice)
    }
}

/// 库回调 → 插件主 task 的非阻塞桥。
///
/// **L-1**：`on_new_objects` 在库接收循环内被 `.await`，只能 `try_send`；
/// 队满/关闭计数丢弃，绝不能用 `send().await` 反压接收循环。
#[derive(Clone)]
pub(crate) struct Bridge {
    tx: mpsc::Sender<Event>,
    ack_tx: Option<mpsc::Sender<CommandAck>>,
    hits: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    started: watch::Sender<bool>,
    stopped: watch::Sender<bool>,
    /// 实例 ID：回调跑在库自己的 task 里（不在实例 span 内），日志必须显式带它，
    /// 才能被 `/logs/recent?inst_id=` 与前端实例详情归属到本实例。
    inst_id: String,
    /// 报文 trace 开关：激活期间输出语义日志（`TraceKind::Semantic`，§4.12）。
    trace: crate::io_trace::TraceRegistry,
}

impl Bridge {
    #[cfg(test)]
    pub(crate) fn new(tx: mpsc::Sender<Event>) -> Self {
        Self::build(
            tx,
            None,
            "test".into(),
            crate::io_trace::TraceRegistry::new(),
        )
    }

    pub(crate) fn with_ack(
        tx: mpsc::Sender<Event>,
        ack_tx: mpsc::Sender<CommandAck>,
        inst_id: String,
        trace: crate::io_trace::TraceRegistry,
    ) -> Self {
        Self::build(tx, Some(ack_tx), inst_id, trace)
    }

    fn build(
        tx: mpsc::Sender<Event>,
        ack_tx: Option<mpsc::Sender<CommandAck>>,
        inst_id: String,
        trace: crate::io_trace::TraceRegistry,
    ) -> Self {
        let (started, _) = watch::channel(false);
        let (stopped, _) = watch::channel(false);
        Self {
            tx,
            ack_tx,
            hits: Arc::new(AtomicU64::new(0)),
            dropped: Arc::new(AtomicU64::new(0)),
            started,
            stopped,
            inst_id,
            trace,
        }
    }

    /// 语义 trace 句柄（绑定本实例）。
    fn sem(&self) -> crate::io_trace::Semantic<'_> {
        crate::io_trace::Semantic::new(&self.trace, &self.inst_id)
    }

    /// 连接是否处于 STARTDT 已启动且其后未停运的状态（周期摘要 `session=` 用）。
    pub(crate) fn link_up(&self) -> bool {
        *self.started.borrow() && !*self.stopped.borrow()
    }

    pub(crate) fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn started_subscribe(&self) -> watch::Receiver<bool> {
        self.started.subscribe()
    }

    pub(crate) async fn on_asdu(&self, asdu: &Asdu) {
        let events = points::to_updates(asdu);
        // 语义 trace（库自管 socket，拿不到裸字节）：每个收到的 ASDU 一行解码摘要。
        if crate::io_trace::active(&self.trace, &self.inst_id) {
            self.sem().rx(|| semantic::describe_asdu(asdu, &events));
        }
        for ev in events {
            match ev {
                Event::Point(p) => match self.tx.try_send(Event::Point(p)) {
                    Ok(()) => {
                        self.hits.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => {
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                },
                Event::CommandAck(ack) => {
                    if let Some(tx) = &self.ack_tx {
                        if tx.try_send(ack).is_err() {
                            self.dropped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }

    pub(crate) async fn wait_started(&self, timeout: Duration) -> bool {
        let mut rx = self.started.subscribe();
        let res = tokio::time::timeout(timeout, rx.wait_for(|v| *v)).await;
        let ok = matches!(&res, Ok(Ok(_)));
        drop(res);
        ok
    }

    pub(crate) async fn wait_stopped(&self, timeout: Duration) -> bool {
        let mut rx = self.stopped.subscribe();
        let res = tokio::time::timeout(timeout, rx.wait_for(|v| *v)).await;
        let ok = matches!(&res, Ok(Ok(_)));
        drop(res);
        ok
    }
}

#[async_trait]
impl ClientCallback for Bridge {
    async fn on_new_objects(&self, asdu: Asdu) {
        self.on_asdu(&asdu).await;
    }

    async fn on_connection_started(&self) {
        self.started.send_replace(true);
        // 重连成功即清停运标记：`link_up()` 与停机时的 `wait_stopped` 都以最近一次
        // 状态为准（此前 stopped 置位后永不复位）。
        self.stopped.send_replace(false);
        // 回调不在实例 span 内：inst_id 既要进文本（落盘日志可读），也要进字段
        //（ring buffer 按实例过滤 / 前端实例详情归属）。
        tracing::info!(
            inst_id = %self.inst_id,
            "[iec104Client] inst {} connection started（STARTDT con）",
            self.inst_id
        );
        self.sem()
            .evt(|| "连接已建立：STARTDT con，数据传输启动".into());
    }

    async fn on_connection_stopped(&self) {
        self.stopped.send_replace(true);
        tracing::info!(
            inst_id = %self.inst_id,
            "[iec104Client] inst {} connection stopped",
            self.inst_id
        );
        self.sem().evt(|| "连接已停止（库按 t0 重连）".into());
    }

    async fn on_reconnecting(&self) {
        tracing::warn!(
            inst_id = %self.inst_id,
            "[iec104Client] inst {} reconnecting",
            self.inst_id
        );
        self.sem().evt(|| "链路断开，库重连中".into());
    }

    async fn on_error(&self, error: iec104::error::Error) {
        tracing::warn!(
            inst_id = %self.inst_id,
            "[iec104Client] inst {} library error: {error}",
            self.inst_id
        );
        self.sem().evt(|| format!("库错误: {error}"));
    }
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

/// 消费一批事件并按设备聚合投递；返回 false 表示 hub 已关闭。
async fn process_events(
    batch: Vec<Event>,
    index: &PointIndex,
    tx: &SampleSender,
    hwid: &crate::types::Hwid,
    unknown: &mut u64,
    sem: crate::io_trace::Semantic<'_>,
) -> bool {
    let mut pending: BTreeMap<String, BTreeMap<String, SampleValue>> = BTreeMap::new();
    for ev in batch {
        let Event::Point(p) = ev else { continue };
        let Some(hits) = index.hits(&p) else {
            *unknown = unknown.saturating_add(1);
            // 点表错位 / 漏点最常见的一手证据：收得到、但没映射到任何点位。
            sem.rx(|| semantic::unmapped(p.ca, p.ioa, p.tid));
            continue;
        };
        // R4：质量位 IV=1 的值不可信，投 Null（框架 F-3：显式标记"本拍没有可信值"，
        // rtdata 跳过该 field 保留上次有效值），绝不把坏质量数据当正常值入库。
        let value = if p.invalid {
            SampleValue::Null
        } else {
            json_to_sample(&p.value)
        };
        for (devid, field) in hits {
            pending
                .entry(devid.clone())
                .or_default()
                .insert(field.clone(), value.clone());
        }
    }
    for (devid, values) in pending {
        if !send_device_sample(tx, hwid, &devid, values).await {
            return false;
        }
    }
    true
}

async fn send_gi(
    client: &Client<Bridge>,
    cfg: &Iec104Cfg,
    inst_id: &str,
    sem: crate::io_trace::Semantic<'_>,
) -> bool {
    let mut a = asdu::interrogation_asdu(cfg.ca);
    a.originator_address = cfg.originator;
    sem.tx(|| semantic::interrogation(cfg.ca, cfg.originator));
    match client.send_asdu(a).await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("[iec104Client] inst {inst_id} 总召发送失败: {e}");
            false
        }
    }
}

/// 写命令链路失败后的接收恢复。
///
/// **R1**：`stop_receiving()` 让库状态机回到 `WaitingForStart`，此后必须再
/// `start_receiving()` 才会重新收帧——只 stop 不 start 会让实例永久停采
/// （库会自己重连 TCP 并回调 `on_connection_started`，但接收循环不会重启，
/// 表现为"日志像在跑、数据不再更新"）。这里固定为完整序列：
/// 停 → 等 stopped → 重启 → 等 started。
///
/// 未连接/正在重连时库会拒绝 stop，此时无需恢复（接收循环尚未启动），
/// 返回 `Ok(false)` 表示"无需处理"，由调用方依赖库自身的重连。
async fn restart_receiving(
    client: &mut Client<Bridge>,
    bridge: &Bridge,
    timeout: Duration,
) -> Result<bool, String> {
    match client.stop_receiving().await {
        Ok(()) => {}
        Err(e) => {
            // 库在 Reconnecting / 未连接时拒绝 stop：接收循环本来就不在跑，无需恢复。
            let msg = e.to_string();
            if msg.contains("reconnecting") || msg.contains("not connected") {
                return Ok(false);
            }
            return Err(format!("stop_receiving 失败: {e}"));
        }
    }
    if !bridge.wait_stopped(timeout).await {
        return Err("stop_receiving 后未等到 connection stopped".to_string());
    }
    tokio::time::timeout(timeout, client.start_receiving())
        .await
        .map_err(|_| format!("start_receiving 超时（{timeout:?}）"))?
        .map_err(|e| format!("start_receiving 失败: {e}"))?;
    if !bridge.wait_started(timeout).await {
        return Err("start_receiving 后未等到 connection started".to_string());
    }
    Ok(true)
}

/// 写目标索引（§4.6）：启动期建好；设备内重名或全表多义都拒绝。
#[derive(Debug, Default)]
struct WriteIndex {
    entries: Vec<WriteEntry>,
    by_tag: HashMap<String, Vec<usize>>,
    by_addr: HashMap<(u16, u32, PointType), Vec<usize>>,
}

#[derive(Debug, Clone)]
struct WriteEntry {
    devid: String,
    field: String,
    ca: u16,
    ioa: u32,
    kind: PointType,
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

fn resolve_target(
    req: &serde_json::Value,
    devid: &str,
    index: &WriteIndex,
) -> Result<WriteEntry, WriteErr> {
    if let Some(raw) = req.get("address").and_then(|v| v.as_str()) {
        let addr = points::parse(raw)
            .map_err(|e| WriteErr::biz(format!("写命令 address '{raw}' 非法: {e}")))?;
        return index.resolve_addr(addr).map_err(WriteErr::biz);
    }
    let tag = req.get("tag").and_then(|v| v.as_str()).ok_or_else(|| {
        WriteErr::biz(
            "写命令缺少 address/tag（HMI 发 tag=点位显示名，原生客户端发 address）".to_string(),
        )
    })?;
    index.resolve_tag(devid, tag).map_err(WriteErr::biz)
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
    Err(format!(
        "写值 {v} 不能写入 bool 点位（只接受 true/false 或 0/1）"
    ))
}

/// 双点命令值 → On/Off。
///
/// 口径与**读方向一致**：`dp` 点读回来就是 DPI 数字（0=不确定 / 1=分 / 2=合 /
/// 3=无效，见 `points::to_updates`），所以写回 1/2 能原样往返；HMI 开关习惯发
/// bool，也接受（true→合）。**0/3 必须拒绝**——它们是监视态，不是可命令状态
/// （IEC 60870-5-101 §7.2.6.2），把它当「关」下发等于凭猜测动一次真设备。
fn json_double_point(v: &serde_json::Value) -> Result<bool, String> {
    if let Some(b) = v.as_bool() {
        return Ok(b);
    }
    if let Some(n) = v.as_i64() {
        return match n {
            1 => Ok(false),
            2 => Ok(true),
            other => Err(format!(
                "写值 {other} 不能写入双点（dp）点位：只接受 1=分 / 2=合\
                 （或 true/false）；0=不确定、3=无效 是监视态，不可命令"
            )),
        };
    }
    Err(format!(
        "写值 {v} 不能写入双点（dp）点位（只接受 1/2 或 true/false）"
    ))
}

/// 步调节值 → 方向（true = 增）。
///
/// `C_RC_NA_1` 的 RCS 是**方向**：1 = 减一档、2 = 增一档。这里沿用线上口径
/// （与 `dp` 的 DPI 拼写一致），另接受 bool（true = 增），拒绝 0/3——
/// 0 是 "not allowed"、3 是 "invalid"，把它们当方向下发等于凭空动一次设备。
fn json_step_direction(v: &serde_json::Value) -> Result<bool, String> {
    if let Some(b) = v.as_bool() {
        return Ok(b);
    }
    if let Some(n) = v.as_i64() {
        return match n {
            1 => Ok(false),
            2 => Ok(true),
            other => Err(format!(
                "写值 {other} 不能作为步调节方向：只接受 1=减 / 2=增（或 true/false）；\
                 这不是位置目标值"
            )),
        };
    }
    Err(format!(
        "写值 {v} 不能作为步调节方向（只接受 1/2 或 true/false）"
    ))
}

/// 归一化设定值：−1.0 ..= 1.0 的工程值 → 线上 NVA（×32767）。
///
/// 与读方向同一口径（`nva / 32767`），所以写回的 NVA 能原样读回。
/// 越界直接拒绝：归一化满量程是硬约定，静默夹取会把别的量程写进设备。
fn json_normalized(v: &serde_json::Value) -> Result<i16, String> {
    let Some(f) = v.as_f64() else {
        return Err(format!(
            "写值 {v} 不能写入归一化（na）点位（需 -1.0..=1.0 的数值）"
        ));
    };
    if !f.is_finite() {
        return Err(format!("写值 {f} 不是有限数值，不能写入归一化点位"));
    }
    if !(-1.0..=1.0).contains(&f) {
        return Err(format!(
            "写值 {f} 超出归一化范围 -1.0..=1.0（na 点位满量程即 ±1）"
        ));
    }
    Ok((f * f64::from(32_767)).round() as i16)
}

/// 标度化设定值：i16 整数，越界/小数一律拒绝。
fn json_scaled(v: &serde_json::Value) -> Result<i16, String> {
    let Some(f) = v.as_f64() else {
        return Err(format!(
            "写值 {v} 不能写入标度化（nb）点位（需 -32768..=32767 的整数）"
        ));
    };
    if !f.is_finite() || f.fract() != 0.0 {
        return Err(format!("写值 {f} 必须是整数才能写入标度化（nb）点位"));
    }
    if !(f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&f) {
        return Err(format!("写值 {f} 超出标度化（nb）点位范围 -32768..=32767"));
    }
    Ok(f as i16)
}

/// 位串写值：u32 位型（0..=4294967295）。
fn json_bitstring(v: &serde_json::Value) -> Result<u32, String> {
    let Some(n) = v.as_u64() else {
        return Err(format!(
            "写值 {v} 不能写入位串（bo）点位（需 0..=4294967295 的无符号整数）"
        ));
    };
    u32::try_from(n).map_err(|_| format!("写值 {n} 超出位串（bo）点位范围 0..=4294967295"))
}

/// 处理 write 命令并回报业务成败（F-2）。返回 `(结果, 是否丢链路)`。
async fn handle_write(
    client: &Client<Bridge>,
    ack_rx: &mut mpsc::Receiver<CommandAck>,
    data: &str,
    devid: &str,
    index: &WriteIndex,
    cfg: &Iec104Cfg,
    sem: crate::io_trace::Semantic<'_>,
) -> (Result<(), String>, bool) {
    let req: serde_json::Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(e) => return (Err(format!("写命令 data 非 JSON: {e}")), false),
    };
    let target = match resolve_target(&req, devid, index) {
        Ok(t) => t,
        Err(e) => return (Err(e.msg), e.drop_conn),
    };
    let value = match req.get("value") {
        Some(v) => v,
        None => return (Err("写命令缺少 value".to_string()), false),
    };
    // 值先落到载荷枚举：SBO 的 select / execute 两半程共用同一载荷。
    let payload = match target.kind {
        PointType::Sp => match json_bool(value) {
            Ok(on) => CommandPayload::Single(on),
            Err(e) => return (Err(e), false),
        },
        PointType::Dp => match json_double_point(value) {
            Ok(on) => CommandPayload::Double(on),
            Err(e) => return (Err(e), false),
        },
        PointType::St => match json_step_direction(value) {
            Ok(up) => CommandPayload::Step(up),
            Err(e) => return (Err(e), false),
        },
        PointType::Bo => match json_bitstring(value) {
            Ok(bits) => CommandPayload::Bitstring(bits),
            Err(e) => return (Err(e), false),
        },
        PointType::Na => match json_normalized(value) {
            Ok(nva) => CommandPayload::Normalized(nva),
            Err(e) => return (Err(e), false),
        },
        PointType::Nb => match json_scaled(value) {
            Ok(sva) => CommandPayload::Scaled(sva),
            Err(e) => return (Err(e), false),
        },
        PointType::Nc => match value.as_f64() {
            Some(f) if f.is_finite() => CommandPayload::Setpoint(f as f32),
            Some(f) => {
                return (
                    Err(format!("写值 {f} 不能写入 f32 设定值（非有限浮点）")),
                    false,
                )
            }
            None => {
                return (
                    Err(format!("写值 {value} 不能写入 f32 设定值（需数值）")),
                    false,
                )
            }
        },
    };
    let oa = cfg.originator;
    let build = |select: bool| {
        let mut a = match payload {
            CommandPayload::Single(on) => {
                asdu::single_command_asdu(target.ca, target.ioa, on, select)
            }
            CommandPayload::Double(on) => {
                asdu::double_command_asdu(target.ca, target.ioa, on, select)
            }
            CommandPayload::Step(up) => asdu::step_command_asdu(target.ca, target.ioa, up, select),
            CommandPayload::Bitstring(bits) => asdu::bitstring_asdu(target.ca, target.ioa, bits),
            CommandPayload::Normalized(nva) => {
                asdu::normalized_setpoint_asdu(target.ca, target.ioa, nva, select)
            }
            CommandPayload::Scaled(sva) => {
                asdu::scaled_setpoint_asdu(target.ca, target.ioa, sva, select)
            }
            CommandPayload::Setpoint(f) => asdu::setpoint_asdu(target.ca, target.ioa, f, select),
        };
        a.originator_address = oa;
        a
    };

    // `C_BO_NA_1` 线上没有 S/E 位：不能选择-执行两段。配置要求 SBO 时明确
    // 拒绝，而不是悄悄退化成单帧执行——操作员开 SBO 就是为了那半程确认。
    if cfg.select_before_operate && matches!(payload, CommandPayload::Bitstring(_)) {
        return (
            Err(format!(
                "IEC104 位串命令（bo，IOA {}）没有 S/E 位，无法 select-before-operate；\
                 请对该点关闭 select_before_operate 或改用不要求 SBO 的实例",
                target.ioa
            )),
            false,
        );
    }

    // 选择半程：对端只登记（不生效），因此它的确认失败必须**只**回执失败，
    // 绝不能继续发 execute——否则一次被拒的选择会变成一次未登记的写入。
    if cfg.select_before_operate {
        let select = build(true);
        sem.tx(|| semantic::command(select.type_id, target.ca, target.ioa, payload, true));
        if let Err(e) = client.send_asdu(select).await {
            return (
                Err(format!(
                    "IEC104 select 发送失败（{} ca={} ioa={}）: {e}",
                    target.field, target.ca, target.ioa
                )),
                true,
            );
        }
        let started = std::time::Instant::now();
        let acked = write::wait_ack(ack_rx, target.ca, target.ioa, cfg.io_timeout()).await;
        sem.rx(|| {
            semantic::ack(
                target.ca,
                target.ioa,
                "select",
                started.elapsed().as_millis(),
                &acked,
            )
        });
        if let Err(e) = acked {
            return (Err(format!("select 阶段未获正向确认: {e}")), false);
        }
    }

    let execute = build(false);
    sem.tx(|| semantic::command(execute.type_id, target.ca, target.ioa, payload, false));
    if let Err(e) = client.send_asdu(execute).await {
        return (
            Err(format!(
                "IEC104 命令发送失败（{} ca={} ioa={}）: {e}",
                target.field, target.ca, target.ioa
            )),
            true,
        );
    }
    let started = std::time::Instant::now();
    let acked = write::wait_ack(ack_rx, target.ca, target.ioa, cfg.io_timeout()).await;
    sem.rx(|| {
        semantic::ack(
            target.ca,
            target.ioa,
            "execute",
            started.elapsed().as_millis(),
            &acked,
        )
    });
    match acked {
        Ok(()) => (Ok(()), false),
        Err(e) => (Err(e), false),
    }
}

/// 已按点位类型解析、可重复下发（select / execute）的命令载荷。
#[derive(Debug, Clone, Copy)]
enum CommandPayload {
    Single(bool),
    Double(bool),
    Step(bool),
    Bitstring(u32),
    Normalized(i16),
    Scaled(i16),
    Setpoint(f32),
}

#[async_trait]
impl Source for Iec104Client {
    fn name(&self) -> &'static str {
        "iec104Client"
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
                tracing::warn!("[iec104Client] inst {inst_id} bad config: {e}");
                return;
            }
        };
        let (expanded, acl) = match crate::model::expand::expand_with_acl(&ctx.lux, &inst.devices)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("[iec104Client] inst {inst_id} 绑定展开失败（设备未注册？）: {e}");
                return;
            }
        };
        let devices = build_devices(&expanded, inst_id.as_str());
        let index = PointIndex::build(&devices);
        let write_index = WriteIndex::build(&devices, &acl);
        ctx.ctl_registry.declare_write_ack(inst_id.as_str());

        let (event_tx, mut event_rx) = mpsc::channel::<Event>(1024);
        let (ack_tx, mut ack_rx) = mpsc::channel::<CommandAck>(32);
        let bridge = Bridge::with_ack(
            event_tx,
            ack_tx,
            inst_id.to_string(),
            ctx.trace_registry.clone(),
        );
        // 语义 trace 句柄（§4.12）：库自管 socket，报文 trace 激活期间以收发语义行替代裸字节。
        let sem = crate::io_trace::Semantic::new(&ctx.trace_registry, inst_id.as_str());
        let mut started_rx = bridge.started_subscribe();
        let client_cfg = ClientConfig {
            address: cfg.host.clone(),
            port: cfg.port,
            protocol: ProtocolConfig {
                t0: Duration::from_secs(cfg.t0_secs),
                t1: Duration::from_secs(cfg.t1_secs),
                t2: Duration::from_secs(cfg.t2_secs),
                t3: Duration::from_secs(cfg.t3_secs),
                k: cfg.k,
                w: cfg.w,
                max_pending_outgoing_asdu: 1024,
                originator_address: cfg.originator,
            },
            tls: None,
        };
        let mut client = Client::new(client_cfg, bridge.clone());
        let connect_timeout = cfg.io_timeout();
        sem.evt(|| {
            format!(
                "建连 {}:{}（t0={}s t1={}s t2={}s t3={}s k={} w={}，超时 {connect_timeout:?}）",
                cfg.host,
                cfg.port,
                cfg.t0_secs,
                cfg.t1_secs,
                cfg.t2_secs,
                cfg.t3_secs,
                cfg.k,
                cfg.w
            )
        });
        match tokio::time::timeout(connect_timeout, client.connect()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!("[iec104Client] inst {inst_id} connect failed: {e}");
                return;
            }
            Err(_) => {
                tracing::warn!("[iec104Client] inst {inst_id} connect 超时（{connect_timeout:?}）");
                return;
            }
        }
        match tokio::time::timeout(connect_timeout, client.start_receiving()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!("[iec104Client] inst {inst_id} start_receiving failed: {e}");
                return;
            }
            Err(_) => {
                tracing::warn!(
                    "[iec104Client] inst {inst_id} start_receiving 超时（{connect_timeout:?}）"
                );
                return;
            }
        }

        let mut tracker =
            crate::plugin::stat_tracker::StatTracker::new(inst_id.to_string(), ctx.lux.clone());
        let mut flush_ticker = crate::plugin::stat_tracker::flush_ticker(inst_id.as_str());
        tracker.flush().await;

        let mut gi_count: u64 = 0;
        let mut unknown_updates: u64 = 0;
        if bridge.wait_started(cfg.io_timeout()).await {
            if cfg.gi_on_start && send_gi(&client, &cfg, inst_id.as_str(), sem).await {
                gi_count += 1;
            }
        } else {
            tracing::warn!("[iec104Client] inst {inst_id} STARTDT 未在期限内就绪（等待重连）");
        }

        // 周期运行摘要（§4.8.1 helper：60s 周期、首拍在 60s 后、按 inst_id 散相）。
        // 注：`app_config.period`（原 debug 状 ticker 节拍）已不再影响日志节奏，忽略。
        let mut status_ticker = crate::plugin::stat_tracker::status_log_ticker(inst_id.as_str());
        let gi_period = Duration::from_secs(cfg.gi_interval_secs.max(1));
        let mut gi_ticker =
            tokio::time::interval_at(tokio::time::Instant::now() + gi_period, gi_period);

        loop {
            tokio::select! {
                _ = token.cancelled() => {
                    tracing::info!("[iec104Client] inst {inst_id} stopping");
                    break;
                }
                msg = cmd_rx.recv() => {
                    let Some(m) = msg else { break };
                    let (result, drop_conn) = if m.cmd == "write" {
                        let write = handle_write(
                            &client,
                            &mut ack_rx,
                            &m.data,
                            &m.devid,
                            &write_index,
                            &cfg,
                            sem,
                        );
                        tokio::pin!(write);
                        tokio::select! {
                            r = &mut write => r,
                            _ = token.cancelled() => {
                                tracing::warn!(
                                    "[iec104Client] inst {inst_id} 停机中断写命令 request_id={:?}",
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
                            "[iec104Client] inst {inst_id} cmd {} devid {} 失败: {e}",
                            m.cmd, m.devid
                        );
                    }
                    if drop_conn {
                        tracing::warn!("[iec104Client] inst {inst_id} 写命令链路异常，恢复接收");
                        match restart_receiving(&mut client, &bridge, Duration::from_secs(2)).await {
                            Ok(true) => tracing::info!(
                                "[iec104Client] inst {inst_id} 接收已恢复（重发总召）"
                            ),
                            Ok(false) => {}
                            Err(e) => tracing::warn!(
                                "[iec104Client] inst {inst_id} 恢复接收失败: {e}（依赖库重连）"
                            ),
                        }
                    }
                    ctx.ctl_registry.finish_write(m.request_id.as_deref(), result);
                }
                ev = event_rx.recv() => {
                    let Some(first) = ev else { break };
                    let mut batch = vec![first];
                    while let Ok(e) = event_rx.try_recv() {
                        batch.push(e);
                        if batch.len() >= 256 {
                            break;
                        }
                    }
                    if !process_events(
                        batch,
                        &index,
                        &tx,
                        &ctx.hwid,
                        &mut unknown_updates,
                        sem,
                    )
                    .await
                    {
                        break;
                    }
                    tracker.tick_ok(0);
                }
                changed = started_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    if *started_rx.borrow()
                        && cfg.gi_on_start
                        && send_gi(&client, &cfg, inst_id.as_str(), sem).await
                    {
                        gi_count += 1;
                    }
                }
                _ = gi_ticker.tick(), if cfg.gi_interval_secs > 0 => {
                    if send_gi(&client, &cfg, inst_id.as_str(), sem).await {
                        gi_count += 1;
                    }
                }
                _ = status_ticker.tick() => {
                    // 周期运行摘要（§4.8.1）：info 级，稳态期实例详情「运行日志」不能长期为空。
                    tracing::info!(
                        "[iec104Client] inst {inst_id} 运行状态: session={} health={} ticks={} fails={} gi={} hits={} dropped={} unknown={unknown_updates}",
                        if bridge.link_up() { "started" } else { "stopped" },
                        tracker.status(),
                        tracker.tick_count(),
                        tracker.fail_count(),
                        gi_count,
                        bridge.hits(),
                        bridge.dropped()
                    );
                }
                _ = flush_ticker.tick() => {
                    tracker.extra_insert("gi_count", serde_json::json!(gi_count));
                    tracker.extra_insert("bridge_dropped", serde_json::json!(bridge.dropped()));
                    tracker.extra_insert("unknown_updates", serde_json::json!(unknown_updates));
                    tracker.flush_if_due().await;
                }
            }
        }

        // L-2/L-3：库无 Drop，必须显式 stop_receiving 并等 on_connection_stopped。
        if let Err(e) = tokio::time::timeout(Duration::from_secs(2), client.stop_receiving()).await
        {
            tracing::warn!("[iec104Client] inst {inst_id} stop_receiving 超时: {e}");
        }
        if !bridge.wait_stopped(Duration::from_secs(2)).await {
            tracing::warn!(
                "[iec104Client] inst {inst_id} 未等到 connection stopped（接收任务可能残留）"
            );
        }
        drop(client);
        tracker.set_status("stopped");
        tracker.extra_insert("gi_count", serde_json::json!(gi_count));
        tracker.extra_insert("bridge_dropped", serde_json::json!(bridge.dropped()));
        tracker.extra_insert("unknown_updates", serde_json::json!(unknown_updates));
        tracker.flush().await;
        tracing::info!("[iec104Client] inst {inst_id} exited");
    }
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "iec104Client",
        create: || Box::new(Iec104Client),
        trace: crate::plugin::registry::TraceKind::Semantic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    /// 语义 trace 真实通路（`TraceKind::Semantic`）：trace 激活后，库回调收到的
    /// ASDU 在 ring buffer 里变成一行语义日志（target=proto_trace，带 inst_id）；
    /// 未激活时不输出。链路回调跑在库 task 里（不在实例 span 内），其 info 日志
    /// 必须自带 inst_id 字段，否则前端实例详情归属不到本实例。
    #[tokio::test]
    async fn bridge_emits_semantic_line_only_when_trace_active() {
        use tracing_subscriber::prelude::*;
        let buf = Arc::new(crate::log_ringbuffer::LogRingBuffer::new(32));
        let layer = crate::log_ringbuffer::RingBufferLayer::new(
            buf.clone(),
            crate::event_bus::EventBus::dummy(),
        )
        .with_filter(tracing_subscriber::EnvFilter::new(
            crate::RING_BUFFER_FILTER,
        ));
        let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));

        let (tx, _rx) = mpsc::channel(4);
        let trace = crate::io_trace::TraceRegistry::new();
        let bridge = Bridge::build(tx, None, "i-sem".into(), trace.clone());
        // 命令确认 ASDU（COT=7，P/N=0）→ CommandAck
        let mut asdu = asdu::single_command_asdu(1, 100, true, false);
        asdu.cot = iec104::cot::Cot::ActivationConfirmation;

        let sem_lines = || {
            let mut v = buf.query(
                crate::log_ringbuffer::LogQuery {
                    inst_id: Some("i-sem"),
                    target: Some(crate::io_trace::SEMANTIC_TARGET),
                    ..Default::default()
                },
                10,
            );
            v.reverse(); // 最近在前 → 时间顺序
            v
        };
        bridge.on_new_objects(asdu.clone()).await; // 未激活：不输出
        assert!(sem_lines().is_empty(), "trace 未激活时不得输出语义行");

        trace.activate(
            "i-sem",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64
                + 60_000,
        );
        bridge.on_new_objects(asdu).await;
        ClientCallback::on_connection_started(&bridge).await;

        let lines = sem_lines();
        let msgs: Vec<&str> = lines.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(
            msgs,
            [
                "C_SC_NA_1 cot=actcon ca=1 oa=0 neg=0  ack: actcon ca=1 ioa=100",
                "连接已建立：STARTDT con，数据传输启动",
            ]
        );
        assert!(lines
            .iter()
            .all(|e| e.level == "DEBUG" && e.fields.contains_key("dir")));

        // 链路回调的常规 info 日志自带 inst_id（/logs/recent?inst_id= 能筛到）
        let info = buf.recent(None, None, 50);
        let started = info
            .iter()
            .find(|e| e.message.contains("connection started"))
            .expect("connection started 日志存在");
        assert_eq!(
            started.fields.get("inst_id").map(String::as_str),
            Some("i-sem"),
            "库 task 里的回调日志必须带 inst_id 字段"
        );
    }

    #[tokio::test]
    async fn bridge_callback_returns_promptly_even_when_consumer_is_slow() {
        let (tx, _rx) = mpsc::channel(4);
        let bridge = Bridge::new(tx);
        let push = async {
            for i in 0..100u32 {
                let a = i.to_le_bytes();
                let raw = vec![1, 0x01, 0x03, 0x00, 0x01, 0x00, a[0], a[1], a[2], 0x01];
                let asdu = Asdu::parse(&raw).unwrap();
                bridge.on_asdu(&asdu).await;
            }
        };
        let t0 = Instant::now();
        tokio::time::timeout(Duration::from_millis(500), push)
            .await
            .expect("回调必须 try_send 立即返回，不得 await 阻塞");
        assert!(
            t0.elapsed() < Duration::from_millis(50),
            "回调耗时 {:?}",
            t0.elapsed()
        );
        assert!(bridge.dropped() > 0, "队满必须计数丢弃，而非静默");
    }

    #[test]
    fn parse_cfg_defaults_and_validates_timing() {
        let c = parse_cfg(&serde_json::json!({"endpoint": "127.0.0.1"})).unwrap();
        assert_eq!((c.host.as_str(), c.port), ("127.0.0.1", 2404));
        assert_eq!((c.ca, c.originator), (1, 1));
        assert_eq!(
            (c.t0_secs, c.t1_secs, c.t2_secs, c.t3_secs),
            (10, 15, 10, 20)
        );
        assert_eq!((c.k, c.w), (12, 8));
        assert!(c.gi_on_start);
        assert_eq!(c.gi_interval_secs, 0);

        assert!(parse_cfg(&serde_json::json!({})).is_err());
        assert!(
            parse_cfg(&serde_json::json!({"endpoint": "h", "originator_address": 256})).is_err()
        );
        assert!(
            parse_cfg(&serde_json::json!({"endpoint": "h", "t1": 2, "t2": 3, "t3": 20})).is_err(),
            "t2 < t1 < t3 必须校验"
        );
        assert!(
            parse_cfg(&serde_json::json!({"endpoint": "h", "k": 4, "w": 4})).is_err(),
            "w <= 2k/3 必须校验"
        );
    }

    #[test]
    fn json_values_map_to_sample_values() {
        assert_eq!(
            json_to_sample(&serde_json::json!(true)),
            SampleValue::Bool(true)
        );
        assert_eq!(json_to_sample(&serde_json::json!(7)), SampleValue::Int(7));
        assert_eq!(
            json_to_sample(&serde_json::json!(1.5)),
            SampleValue::Float(1.5)
        );
        assert_eq!(json_to_sample(&serde_json::json!("bad")), SampleValue::Null);
    }

    #[test]
    fn write_index_resolves_tag_and_addr() {
        let idx = WriteIndex::build(
            &[DevPoints {
                devid: "devI".into(),
                points: vec![PointSpec {
                    field: "sw".into(),
                    ca: 1,
                    ioa: 7,
                    kind: PointType::Sp,
                }],
            }],
            &crate::model::expand::WriteAcl::default(),
        );
        assert_eq!(idx.resolve_tag("devI", "sw").unwrap().ioa, 7);
        assert_eq!(
            idx.resolve_addr(points::PointAddr {
                ca: 1,
                ioa: 7,
                kind: PointType::Sp,
            })
            .unwrap()
            .field,
            "sw"
        );
        assert!(idx.resolve_tag("devI", "nope").is_err());
    }

    /// R1 回归（形状）：未连接时恢复序列必须判为「无需恢复」——
    /// 不 panic、不误发 Stop、不把实例推进失败态。
    ///
    /// 正向恢复（停 → 等 stopped → 重启 → 等 started → 回调恢复）由 simulator e2e
    /// `iec104_recovers_after_receive_stop` 用真实从站覆盖；这里不写假从站。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restart_receiving_on_disconnected_is_noop() {
        let (tx, _rx) = mpsc::channel(4);
        let bridge = Bridge::new(tx);
        let mut client = Client::new(
            ClientConfig {
                address: "127.0.0.1".into(),
                port: 1,
                protocol: ProtocolConfig::default(),
                tls: None,
            },
            bridge.clone(),
        );
        let resumed = restart_receiving(&mut client, &bridge, Duration::from_millis(200))
            .await
            .expect("未连接不得视为错误");
        assert!(!resumed, "未连接时没有接收循环可恢复");
    }

    /// 双点写值口径：1/2 与读写方向往返，bool 兼容 HMI 开关，0/3 一律拒绝。
    /// 把 0 当「关」或 3 当「开」都是凭猜测下发一次真实动作。
    #[test]
    fn json_double_point_accepts_dpi_1_2_and_bool_only() {
        use serde_json::json;
        assert_eq!(json_double_point(&json!(2)), Ok(true), "2 = 合");
        assert_eq!(json_double_point(&json!(1)), Ok(false), "1 = 分");
        assert_eq!(json_double_point(&json!(true)), Ok(true));
        assert_eq!(json_double_point(&json!(false)), Ok(false));

        for bad in [json!(0), json!(3), json!(4), json!(-1)] {
            let e = json_double_point(&bad).unwrap_err();
            assert!(
                e.contains("只接受 1=分 / 2=合"),
                "{bad} 必须被拒绝并说明口径，实际: {e}"
            );
        }
        for bad in [json!("on"), json!(null), json!(1.5)] {
            assert!(json_double_point(&bad).is_err(), "{bad} 不是合法双点值");
        }
    }

    /// 步调节写值是**方向**（1=减 / 2=增），不是位置目标；0/3 是监视态。
    #[test]
    fn json_step_direction_accepts_rcs_1_2_and_bool_only() {
        assert_eq!(json_step_direction(&json!(2)), Ok(true), "2 = 增");
        assert_eq!(json_step_direction(&json!(1)), Ok(false), "1 = 减");
        assert_eq!(json_step_direction(&json!(true)), Ok(true));
        assert_eq!(json_step_direction(&json!(false)), Ok(false));
        for bad in [json!(0), json!(3), json!(5), json!(-1)] {
            let e = json_step_direction(&bad).unwrap_err();
            assert!(e.contains("1=减 / 2=增"), "{bad} 必须说明方向口径: {e}");
        }
        assert!(json_step_direction(&json!(1.5)).is_err());
    }

    /// 归一化写值：−1.0..=1.0 的工程值，×32767 成 NVA；越界拒绝而不是夹取。
    #[test]
    fn json_normalized_scales_full_scale_and_rejects_out_of_range() {
        assert_eq!(json_normalized(&json!(0.5)), Ok(16384), "round(0.5×32767)");
        assert_eq!(json_normalized(&json!(1.0)), Ok(32767));
        assert_eq!(json_normalized(&json!(-1.0)), Ok(-32767));
        assert_eq!(json_normalized(&json!(0)), Ok(0));
        let e = json_normalized(&json!(1.5)).unwrap_err();
        assert!(e.contains("超出归一化范围"), "{e}");
        assert!(json_normalized(&json!(-1.0001)).is_err());
        assert!(json_normalized(&json!("x")).is_err());
        assert!(json_normalized(&json!(null)).is_err());
    }

    /// 标度化写值：i16 整数。小数与越界必须拒绝——静默取整会改掉操作员的意图。
    #[test]
    fn json_scaled_requires_i16_integer() {
        assert_eq!(json_scaled(&json!(-1234)), Ok(-1234));
        assert_eq!(json_scaled(&json!(32767)), Ok(32767));
        assert_eq!(json_scaled(&json!(-32768)), Ok(-32768));
        assert!(json_scaled(&json!(1.5)).is_err(), "小数必须拒绝");
        assert!(json_scaled(&json!(32768)).is_err(), "越上界必须拒绝");
        assert!(json_scaled(&json!(-32769)).is_err(), "越下界必须拒绝");
        assert!(json_scaled(&json!("7")).is_err());
    }

    /// 位串写值：0..=u32::MAX 的无符号整数。
    #[test]
    fn json_bitstring_requires_u32() {
        assert_eq!(json_bitstring(&json!(0x9234_56F8u32)), Ok(0x9234_56F8));
        assert_eq!(json_bitstring(&json!(0)), Ok(0));
        assert_eq!(json_bitstring(&json!(4_294_967_295u64)), Ok(u32::MAX));
        assert!(json_bitstring(&json!(-1)).is_err(), "负数必须拒绝");
        assert!(
            json_bitstring(&json!(4_294_967_296u64)).is_err(),
            "越界必须拒绝"
        );
        assert!(json_bitstring(&json!(1.5)).is_err(), "小数必须拒绝");
        assert!(json_bitstring(&json!("0x1")).is_err());
    }

    /// 计划 §（iec104 写）声明的两段下发开关：缺省关闭（单帧直接执行），
    /// 显式 true 才走 select→execute。
    #[test]
    fn parse_cfg_select_before_operate_defaults_off_and_configurable() {
        let c = parse_cfg(&json!({"endpoint": "h"})).unwrap();
        assert!(
            !c.select_before_operate,
            "缺省必须单帧执行（现场多数设备不做 SBO）"
        );
        let c = parse_cfg(&json!({"endpoint": "h", "select_before_operate": true})).unwrap();
        assert!(c.select_before_operate);
        let c = parse_cfg(&json!({"endpoint": "h", "select_before_operate": "yes"})).unwrap();
        assert!(!c.select_before_operate, "非布尔值按缺省处理，不猜");
    }

    #[test]
    fn registered_when_feature_enabled() {
        const WANT: &str = "iec104Client";
        let names = crate::plugin::registry::source_names();
        assert!(
            names.contains(&WANT),
            "带 iec104 feature 构建应注册 {WANT}，实际: {names:?}"
        );
    }
}
