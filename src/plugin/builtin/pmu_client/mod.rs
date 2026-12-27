//! GB/T 26865.2-2011（PMU V3）南向采集插件（`pmuClient`）。
//!
//! 双管道：管理口（CMD/CFG）+ 数据口（DATA，默认管理口端口 +1）。会话状态机：
//! `GetCfg1 → 校验 FORMAT/IDCODE/通道表 → OpenData → 连数据口 → 读 DATA`；
//! 任一管道出错 → 尽力 Close → 按 `reconnect_secs` 全量重建。
//!
//! **只读**：PMU 是测量流协议，没有点位写入语义；`cmd="write"` 明确回错，
//! 不声明写回执（REST 层直接按不支持处理）。CFG-1 是启动闸门：`FORMAT != 0`
//! 整会话拒绝（不猜测极坐标/浮点布局）；点表引用不存在的通道 → 该点 warn 跳过。

mod codec;

use crate::host::HostContext;
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::stat_tracker::StatTracker;
use crate::plugin::traits::Source;
use crate::types::{CtlMessage, Sample, SampleValue};
use async_trait::async_trait;
use codec::{Cfg1, DataFrame, FrameCut, FrameKind};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// 采集插件（注册名 `pmuClient`）。
#[derive(Debug)]
pub struct PmuClient;

/// 插件配置（`app_config` JSON）。
#[derive(Debug, Clone)]
pub(crate) struct PmuCfg {
    host: String,
    port: u16,
    /// 0 → `port + 1`。
    data_port: u16,
    /// 非空则校验 CFG-1 的 IDCODE，不匹配拒绝会话。
    idcode: String,
    /// >0 时周期发心跳（0x4000）。
    heartbeat_secs: u64,
    reconnect_secs: u64,
    /// `standard` = raw × unit24 × 1e-5；`none` = raw 原值。
    unit_standard: bool,
    timeout_ms: u64,
}

impl PmuCfg {
    fn io_timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }

    fn effective_data_port(&self) -> u16 {
        if self.data_port == 0 {
            self.port.saturating_add(1)
        } else {
            self.data_port
        }
    }
}

pub(crate) fn parse_cfg(app: &serde_json::Value) -> Result<PmuCfg, String> {
    let endpoint = app
        .get("endpoint")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "app_config.endpoint missing（形如 127.0.0.1:8000）".to_string())?;
    let (host, port) = parse_endpoint(endpoint, 8000)?;
    let data_port = app
        .get("data_port")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if data_port > u64::from(u16::MAX) {
        return Err(format!("data_port={data_port} 超出 u16"));
    }
    let idcode = app
        .get("idcode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !idcode.is_empty() && (!idcode.is_ascii() || idcode.len() > 8) {
        return Err(format!("idcode='{idcode}' 必须是 ≤8 字节 ASCII"));
    }
    let heartbeat_secs = app
        .get("heartbeat_secs")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if heartbeat_secs > 3_600 {
        return Err(format!("heartbeat_secs={heartbeat_secs} 超出 0..=3600"));
    }
    let reconnect_secs = app
        .get("reconnect_secs")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(2)
        .clamp(1, 3_600);
    let unit_standard = match app
        .get("unit_scaling")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("none")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "standard" => true,
        "none" => false,
        other => return Err(format!("unit_scaling='{other}' 非法（standard/none）")),
    };
    let timeout_ms = app
        .get("timeout_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(3_000)
        .clamp(100, 120_000);
    Ok(PmuCfg {
        host,
        port,
        data_port: data_port as u16,
        idcode,
        heartbeat_secs,
        reconnect_secs,
        unit_standard,
        timeout_ms,
    })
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

/// 点表地址。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PmuAddr {
    Freq,
    Dfreq,
    Phasor {
        name: String,
        /// `true` = 虚部（im）。
        im: bool,
    },
    Analog(String),
    Digital(String),
}

/// 解析 `pmu:` 前缀可省的通道地址。
pub(crate) fn parse_addr(raw: &str) -> Result<PmuAddr, String> {
    let raw = raw.trim();
    let rest = raw.strip_prefix("pmu:").unwrap_or(raw);
    let parts: Vec<&str> = rest.split(':').map(str::trim).collect();
    match parts.as_slice() {
        ["freq"] => Ok(PmuAddr::Freq),
        ["dfreq"] => Ok(PmuAddr::Dfreq),
        ["phasor", name, comp] => {
            if name.is_empty() {
                return Err(format!("PMU 地址 '{raw}' 的通道名为空"));
            }
            let im = match comp.to_ascii_lowercase().as_str() {
                "re" => false,
                "im" => true,
                other => {
                    return Err(format!(
                        "PMU 地址 '{raw}' 的分量 '{other}' 非法（只支持 re/im）"
                    ))
                }
            };
            Ok(PmuAddr::Phasor {
                name: (*name).to_string(),
                im,
            })
        }
        ["analog", name] if !name.is_empty() => Ok(PmuAddr::Analog((*name).to_string())),
        ["digital", name] if !name.is_empty() => Ok(PmuAddr::Digital((*name).to_string())),
        _ => Err(format!(
            "PMU 地址 '{raw}' 非法（支持 pmu:freq / pmu:dfreq / pmu:phasor:<NAME>:re|im \
             / pmu:analog:<NAME> / pmu:digital:<NAME>）"
        )),
    }
}

#[derive(Debug, Clone)]
struct PmuPoint {
    field: String,
    addr: PmuAddr,
}

struct DevPoints {
    devid: String,
    points: Vec<PmuPoint>,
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
            match parse_addr(&c.value) {
                Ok(addr) => points.push(PmuPoint { field, addr }),
                Err(e) => tracing::warn!(
                    "[pmuClient] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 非法，跳过: {e}",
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

/// 按 CFG-1 解析通道索引后的点位。
#[derive(Debug, Clone)]
enum Resolved {
    Freq,
    Dfreq,
    Phasor { index: usize, im: bool, unit: u32 },
    Analog { index: usize, unit: u32 },
    Digital { word: usize, bit: u8 },
}

#[derive(Debug, Clone)]
struct BoundPoint {
    devid: String,
    field: String,
    resolved: Resolved,
}

/// 把点表绑定到 CFG-1 的通道布局；不存在的通道 → 该点 warn 跳过。
fn bind_points(devices: &[DevPoints], cfg: &Cfg1, inst_id: &str) -> Vec<BoundPoint> {
    let mut out = Vec::new();
    for dev in devices {
        for p in &dev.points {
            let resolved = match &p.addr {
                PmuAddr::Freq => Some(Resolved::Freq),
                PmuAddr::Dfreq => Some(Resolved::Dfreq),
                PmuAddr::Phasor { name, im } => cfg
                    .phasor_names
                    .iter()
                    .position(|n| n == name)
                    .map(|index| Resolved::Phasor {
                        index,
                        im: *im,
                        unit: cfg.phasor_units.get(index).copied().unwrap_or(0),
                    }),
                PmuAddr::Analog(name) => {
                    cfg.analog_names
                        .iter()
                        .position(|n| n == name)
                        .map(|index| Resolved::Analog {
                            index,
                            unit: cfg.analog_units.get(index).copied().unwrap_or(0),
                        })
                }
                PmuAddr::Digital(name) => {
                    cfg.digital_names
                        .iter()
                        .position(|n| n == name)
                        .map(|pos| Resolved::Digital {
                            word: pos / 16,
                            bit: (pos % 16) as u8,
                        })
                }
            };
            match resolved {
                Some(resolved) => out.push(BoundPoint {
                    devid: dev.devid.clone(),
                    field: p.field.clone(),
                    resolved,
                }),
                None => tracing::warn!(
                    "[pmuClient] inst {inst_id} dev {} 点位 '{}' 的通道在 CFG-1 中不存在，跳过",
                    dev.devid,
                    p.field
                ),
            }
        }
    }
    out
}

/// 会话前校验 CFG-1：IDCODE（若配置）与 FORMAT=0。
fn validate_cfg(cfg1: &Cfg1, want_idcode: &str) -> Result<(), String> {
    if !want_idcode.is_empty() && cfg1.idcode != want_idcode {
        return Err(format!(
            "CFG-1 IDCODE '{}' 与配置 '{want_idcode}' 不一致",
            cfg1.idcode
        ));
    }
    if cfg1.format != 0 {
        return Err(format!(
            "CFG-1 FORMAT={}（非矩形 int16），本插件不支持极坐标/浮点布局",
            cfg1.format
        ));
    }
    Ok(())
}

/// 一帧 DATA → 每设备一组值。
fn frame_to_values(
    frame: &DataFrame,
    bound: &[BoundPoint],
    unit_standard: bool,
) -> BTreeMap<String, BTreeMap<String, SampleValue>> {
    let mut out: BTreeMap<String, BTreeMap<String, SampleValue>> = BTreeMap::new();
    for p in bound {
        let value = match &p.resolved {
            Resolved::Freq => SampleValue::Float(50.0 + f64::from(frame.freq_raw) / 1000.0),
            Resolved::Dfreq => SampleValue::Float(f64::from(frame.dfreq_raw) / 100.0),
            Resolved::Phasor { index, im, unit } => {
                let Some((re, imv)) = frame.phasors.get(*index).copied() else {
                    continue;
                };
                let raw = if *im { imv } else { re };
                SampleValue::Float(codec::scale_value(raw, *unit, unit_standard))
            }
            Resolved::Analog { index, unit } => {
                let Some(raw) = frame.analogs.get(*index).copied() else {
                    continue;
                };
                SampleValue::Float(codec::scale_value(raw, *unit, unit_standard))
            }
            Resolved::Digital { word, bit } => {
                let Some(w) = frame.digitals.get(*word).copied() else {
                    continue;
                };
                SampleValue::Bool((w >> bit) & 1 == 1)
            }
        };
        out.entry(p.devid.clone())
            .or_default()
            .insert(p.field.clone(), value);
    }
    out
}

#[derive(Debug, Default)]
struct Counters {
    frames: u64,
    bad_frames: u64,
    corrupt_bytes: u64,
    reconnects: u64,
    trigger_frames: u64,
}

fn flush_counters(tracker: &mut StatTracker, c: &Counters) {
    tracker.extra_insert("frames", serde_json::json!(c.frames));
    tracker.extra_insert("bad_frames", serde_json::json!(c.bad_frames));
    tracker.extra_insert("corrupt_bytes", serde_json::json!(c.corrupt_bytes));
    tracker.extra_insert("reconnects", serde_json::json!(c.reconnects));
    tracker.extra_insert("trigger_frames", serde_json::json!(c.trigger_frames));
}

enum SessionOutcome {
    Token,
    CmdClosed,
    Reconnect(String),
}

fn now_soc() -> u32 {
    u32::try_from(chrono::Utc::now().timestamp()).unwrap_or(0)
}

async fn connect(
    host: &str,
    port: u16,
    timeout: Duration,
    what: &str,
    inst_id: &str,
    trace_registry: &crate::io_trace::TraceRegistry,
) -> Result<crate::io_trace::TraceIo<TcpStream>, String> {
    let stream = tokio::time::timeout(timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| format!("连接{what} {host}:{port} 超时（{timeout:?}）"))?
        .map_err(|e| format!("连接{what} {host}:{port}: {e}"))?;
    let _ = stream.set_nodelay(true);
    // 报文 trace（§4.12）：自己持有 socket 的裸报文协议必须接入。
    Ok(crate::io_trace::TraceIo::new(
        stream,
        inst_id.to_string(),
        trace_registry.clone(),
    ))
}

/// 等一帧 CFG-1（管理口）。
async fn read_cfg_frame(
    mgmt: &mut crate::io_trace::TraceIo<TcpStream>,
    buf: &mut Vec<u8>,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut chunk = [0u8; 1024];
    loop {
        match codec::take_frame(buf, FrameKind::Cfg1) {
            FrameCut::Ready(frame) => return Ok(frame),
            FrameCut::Corrupt { .. } => continue,
            FrameCut::Need => {}
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return Err(format!("CFG-1 在 {timeout:?} 内未到达"));
        }
        let n = tokio::time::timeout(left, mgmt.read(&mut chunk))
            .await
            .map_err(|_| format!("CFG-1 读取超时（{timeout:?}）"))?
            .map_err(|e| format!("读取 CFG-1 失败: {e}"))?;
        if n == 0 {
            return Err("管理口在 CFG-1 前关闭".to_string());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// 一次完整会话：CFG → OpenData → DATA 流。
#[expect(clippy::too_many_arguments)]
async fn run_session(
    cfg: &PmuCfg,
    devices: &[DevPoints],
    tx: &SampleSender,
    hwid: &crate::types::Hwid,
    cmd_rx: &mut mpsc::Receiver<CtlMessage>,
    token: &CancellationToken,
    tracker: &mut StatTracker,
    counters: &mut Counters,
    ctx: &HostContext,
    inst_id: &str,
    status_log_ticker: &mut tokio::time::Interval,
) -> SessionOutcome {
    let mut mgmt = match connect(
        &cfg.host,
        cfg.port,
        cfg.io_timeout(),
        "管理口",
        inst_id,
        &ctx.trace_registry,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return SessionOutcome::Reconnect(e),
    };
    let probe_idcode = cfg.idcode.clone();
    let mut cfg_buf: Vec<u8> = Vec::new();
    if let Err(e) = mgmt
        .write_all(&codec::build_cmd(
            &probe_idcode,
            now_soc(),
            codec::CMD_GET_CFG1,
        ))
        .await
    {
        return SessionOutcome::Reconnect(format!("发送 GetCfg1 失败: {e}"));
    }
    let frame = match read_cfg_frame(&mut mgmt, &mut cfg_buf, cfg.io_timeout()).await {
        Ok(f) => f,
        Err(e) => return SessionOutcome::Reconnect(e),
    };
    let cfg1 = match codec::parse_cfg(&frame, FrameKind::Cfg1) {
        Ok(c) => c,
        Err(e) => return SessionOutcome::Reconnect(format!("CFG-1 解析失败: {e}")),
    };
    if let Err(e) = validate_cfg(&cfg1, &cfg.idcode) {
        return SessionOutcome::Reconnect(e);
    }
    let bound = bind_points(devices, &cfg1, inst_id);
    if bound.is_empty() {
        tracing::warn!(
            "[pmuClient] inst {inst_id} 点表没有任何通道匹配 CFG-1（PHNMR={} ANNMR={} DGNMR={}），继续空转",
            cfg1.phnmr,
            cfg1.annmr,
            cfg1.dgnmr
        );
    }
    tracing::info!(
        "[pmuClient] inst {inst_id} CFG-1 ok: idcode={} stn={} phnmr={} annmr={} dgnmr={} fnom={} period={}",
        cfg1.idcode,
        cfg1.stn,
        cfg1.phnmr,
        cfg1.annmr,
        cfg1.dgnmr,
        cfg1.fnom,
        cfg1.period
    );

    // OpenData 后才连数据口（simulator 在 OpenData 前不推流）。
    if let Err(e) = mgmt
        .write_all(&codec::build_cmd(
            &cfg1.idcode,
            now_soc(),
            codec::CMD_OPEN_DATA,
        ))
        .await
    {
        return SessionOutcome::Reconnect(format!("发送 OpenData 失败: {e}"));
    }
    let data_port = cfg.effective_data_port();
    let mut data = match connect(
        &cfg.host,
        data_port,
        cfg.io_timeout(),
        "数据口",
        inst_id,
        &ctx.trace_registry,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return SessionOutcome::Reconnect(e),
    };

    let mut data_buf: Vec<u8> = Vec::new();
    let mut mgmt_buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut mgmt_chunk = [0u8; 512];
    let heartbeat_period = Duration::from_secs(cfg.heartbeat_secs.max(1));
    let mut heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + heartbeat_period,
        heartbeat_period,
    );
    let mut flush_ticker = crate::plugin::stat_tracker::flush_ticker(inst_id);

    loop {
        tokio::select! {
            _ = token.cancelled() => {
                let _ = tokio::time::timeout(
                    Duration::from_millis(200),
                    mgmt.write_all(&codec::build_cmd(&cfg1.idcode, now_soc(), codec::CMD_CLOSE_DATA)),
                ).await;
                return SessionOutcome::Token;
            }
            msg = cmd_rx.recv() => {
                match msg {
                    None => return SessionOutcome::CmdClosed,
                    Some(m) => {
                        // 不声明写回执：REST 层不会等 slot；这里仍回报（无 slot 时为 no-op）。
                        let e = format!("PMU 为测量流协议，不支持命令 '{}'", m.cmd);
                        ctx.ctl_registry.finish_write(m.request_id.as_deref(), Err(e.clone()));
                        tracing::warn!("[pmuClient] inst {inst_id} {e}");
                    }
                }
            }
            r = data.read(&mut chunk) => {
                match r {
                    Ok(0) => return SessionOutcome::Reconnect("数据口 EOF".to_string()),
                    Ok(n) => {
                        data_buf.extend_from_slice(&chunk[..n]);
                        loop {
                            match codec::take_frame(&mut data_buf, FrameKind::Data) {
                                FrameCut::Need => break,
                                FrameCut::Corrupt { dropped } => {
                                    counters.corrupt_bytes += dropped as u64;
                                    counters.bad_frames += 1;
                                }
                                FrameCut::Ready(frame) => {
                                    match codec::parse_data(&frame, &cfg1) {
                                        Ok(f) => {
                                            if f.stat & 0x0800 != 0 {
                                                counters.trigger_frames += 1;
                                                tracing::debug!(
                                                    "[pmuClient] inst {inst_id} DATA 帧带 trigger 标志（STAT=0x{:04X}）",
                                                    f.stat
                                                );
                                            }
                                            let values = frame_to_values(&f, &bound, cfg.unit_standard);
                                            for (devid, vals) in values {
                                                let sample = Sample {
                                                    hwid: hwid.clone(),
                                                    devid,
                                                    values: vals,
                                                    timestamp: i64::from(f.soc),
                                                        quality: BTreeMap::new(),
                                                };
                                                if tx.send(sample).await.is_err() {
                                                    return SessionOutcome::Reconnect(
                                                        "hub 已关闭".to_string(),
                                                    );
                                                }
                                            }
                                            counters.frames += 1;
                                            tracker.tick_ok(0);
                                        }
                                        Err(e) => {
                                            counters.bad_frames += 1;
                                            tracing::warn!(
                                                "[pmuClient] inst {inst_id} DATA 帧解析失败: {e}"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => return SessionOutcome::Reconnect(format!("数据口读失败: {e}")),
                }
            }
            r = mgmt.read(&mut mgmt_chunk) => {
                match r {
                    Ok(0) => return SessionOutcome::Reconnect("管理口 EOF".to_string()),
                    Ok(n) => {
                        // 心跳回显等管理口帧：按 CMD 帧切走，忽略。
                        mgmt_buf.extend_from_slice(&mgmt_chunk[..n]);
                        loop {
                            match codec::take_frame(&mut mgmt_buf, FrameKind::Cmd) {
                                FrameCut::Need => break,
                                FrameCut::Corrupt { .. } => continue,
                                FrameCut::Ready(_) => {}
                            }
                        }
                    }
                    Err(e) => return SessionOutcome::Reconnect(format!("管理口读失败: {e}")),
                }
            }
            _ = heartbeat.tick(), if cfg.heartbeat_secs > 0 => {
                if let Err(e) = mgmt
                    .write_all(&codec::build_cmd(&cfg1.idcode, now_soc(), codec::CMD_HEARTBEAT))
                    .await
                {
                    return SessionOutcome::Reconnect(format!("心跳发送失败: {e}"));
                }
            }
            _ = status_log_ticker.tick() => {
                tracing::info!(
                    "[pmuClient] inst {inst_id} 运行状态: session=open health={} ticks={} fails={} data_port={} frames={} bad_frames={} corrupt_bytes={} reconnects={}",
                    tracker.status(),
                    tracker.tick_count(),
                    tracker.fail_count(),
                    data_port,
                    counters.frames,
                    counters.bad_frames,
                    counters.corrupt_bytes,
                    counters.reconnects,
                );
            }
            _ = flush_ticker.tick() => {
                flush_counters(tracker, counters);
                tracker.flush_if_due().await;
            }
        }
    }
}

#[async_trait]
impl Source for PmuClient {
    fn name(&self) -> &'static str {
        "pmuClient"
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
                tracing::warn!("[pmuClient] inst {inst_id} bad config: {e}");
                return;
            }
        };
        let expanded = match crate::model::expand::expand_to_specs(&ctx.lux, &inst.devices).await {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("[pmuClient] inst {inst_id} 绑定展开失败（设备未注册？）: {e}");
                return;
            }
        };
        let devices = build_devices(&expanded, inst_id.as_str());

        let mut tracker = StatTracker::new(inst_id.to_string(), ctx.lux.clone());
        tracker.flush().await;
        let mut counters = Counters::default();
        // 周期运行摘要（§4.8.1）：ticker 建在会话之外——不随 run_session 每次重连
        // 重建（重连后立即再打一条摘要的旧行为）。（首拍在 60s 后 + 相位散列）
        let mut status_log_ticker =
            crate::plugin::stat_tracker::status_log_ticker(inst_id.as_str());

        loop {
            if token.is_cancelled() {
                break;
            }
            match run_session(
                &cfg,
                &devices,
                &tx,
                &ctx.hwid,
                &mut cmd_rx,
                &token,
                &mut tracker,
                &mut counters,
                &ctx,
                inst_id.as_str(),
                &mut status_log_ticker,
            )
            .await
            {
                SessionOutcome::Token => break,
                SessionOutcome::CmdClosed => break,
                SessionOutcome::Reconnect(reason) => {
                    counters.reconnects += 1;
                    flush_counters(&mut tracker, &counters);
                    tracker.flush().await;
                    tracing::warn!("[pmuClient] inst {inst_id} 会话中断: {reason}");
                    tokio::select! {
                        _ = token.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(cfg.reconnect_secs)) => {}
                    }
                }
            }
        }

        tracker.set_status("stopped");
        flush_counters(&mut tracker, &counters);
        tracker.flush().await;
        tracing::info!("[pmuClient] inst {inst_id} exited");
    }
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "pmuClient",
        create: || Box::new(PmuClient),
        trace: crate::plugin::registry::TraceKind::Raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_cfg_defaults() {
        let cfg = parse_cfg(&json!({"endpoint": "127.0.0.1:24050"})).expect("minimal config");
        assert_eq!(cfg.host, "127.0.0.1");
        assert_eq!(cfg.port, 24050);
        assert_eq!(cfg.effective_data_port(), 24051);
        assert_eq!(cfg.idcode, "");
        assert_eq!(cfg.heartbeat_secs, 0);
        assert_eq!(cfg.reconnect_secs, 2);
        assert!(!cfg.unit_standard, "默认 none（设计期不拍 standard）");
        assert_eq!(cfg.timeout_ms, 3000);
    }

    #[test]
    fn parse_cfg_validates_endpoint_idcode_and_scaling() {
        assert!(parse_cfg(&json!({})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "  "})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "h:0"})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "h:1", "idcode": "TOO-LONG-ID"})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "h:1", "unit_scaling": "weird"})).is_err());
        assert!(parse_cfg(&json!({"endpoint": "h:1", "data_port": 70000})).is_err());
    }

    #[test]
    fn parse_addr_supports_every_form() {
        assert_eq!(parse_addr("pmu:freq"), Ok(PmuAddr::Freq));
        assert_eq!(parse_addr("dfreq"), Ok(PmuAddr::Dfreq));
        assert_eq!(
            parse_addr("pmu:phasor:Ua:re"),
            Ok(PmuAddr::Phasor {
                name: "Ua".into(),
                im: false
            })
        );
        assert_eq!(
            parse_addr("phasor:Ua:im"),
            Ok(PmuAddr::Phasor {
                name: "Ua".into(),
                im: true
            })
        );
        assert_eq!(
            parse_addr("pmu:analog:Ua_an"),
            Ok(PmuAddr::Analog("Ua_an".into()))
        );
        assert_eq!(
            parse_addr("pmu:digital:dg0"),
            Ok(PmuAddr::Digital("dg0".into()))
        );
        assert!(parse_addr("pmu:phasor:Ua:xx").is_err());
        assert!(parse_addr("pmu:analog:").is_err());
        assert!(parse_addr("pmu:unknown").is_err());
    }

    fn cfg1() -> Cfg1 {
        Cfg1 {
            idcode: "SIMPMU1".into(),
            stn: "SIM-STN".into(),
            time_base: 1_000_000,
            format: 0,
            phnmr: 1,
            annmr: 1,
            dgnmr: 1,
            phasor_names: vec!["Ua".into()],
            analog_names: vec!["Ua_an".into()],
            digital_names: {
                let mut v = vec!["dg0".into()];
                v.extend(std::iter::repeat_n(String::new(), 15));
                v
            },
            phasor_units: vec![100_000],
            analog_units: vec![100_000],
            digital_units: vec![0],
            fnom: 1,
            period: 200,
        }
    }

    fn frame() -> DataFrame {
        DataFrame {
            idcode: "SIMPMU1".into(),
            soc: 1000,
            fracsec: 0,
            stat: 0,
            phasors: vec![(226, 1234)],
            freq_raw: 20,
            dfreq_raw: 12,
            analogs: vec![300],
            digitals: vec![0b0101],
        }
    }

    #[test]
    fn bind_points_maps_names_and_skips_missing_channels() {
        let devices = vec![DevPoints {
            devid: "devP".into(),
            points: vec![
                PmuPoint {
                    field: "freq".into(),
                    addr: PmuAddr::Freq,
                },
                PmuPoint {
                    field: "ua_re".into(),
                    addr: PmuAddr::Phasor {
                        name: "Ua".into(),
                        im: false,
                    },
                },
                PmuPoint {
                    field: "an".into(),
                    addr: PmuAddr::Analog("Ua_an".into()),
                },
                PmuPoint {
                    field: "dg".into(),
                    addr: PmuAddr::Digital("dg0".into()),
                },
                PmuPoint {
                    field: "ghost".into(),
                    addr: PmuAddr::Analog("nope".into()),
                },
            ],
        }];
        let bound = bind_points(&devices, &cfg1(), "t");
        assert_eq!(bound.len(), 4, "不存在的通道必须跳过");
        assert!(matches!(bound[0].resolved, Resolved::Freq));
        assert!(matches!(
            bound[1].resolved,
            Resolved::Phasor {
                index: 0,
                im: false,
                unit: 100_000
            }
        ));
        assert!(matches!(
            bound[2].resolved,
            Resolved::Analog {
                index: 0,
                unit: 100_000
            }
        ));
        assert!(matches!(
            bound[3].resolved,
            Resolved::Digital { word: 0, bit: 0 }
        ));
    }

    #[test]
    fn frame_values_follow_scaling_mode() {
        let devices = vec![DevPoints {
            devid: "devP".into(),
            points: vec![
                PmuPoint {
                    field: "freq".into(),
                    addr: PmuAddr::Freq,
                },
                PmuPoint {
                    field: "dfreq".into(),
                    addr: PmuAddr::Dfreq,
                },
                PmuPoint {
                    field: "ua_re".into(),
                    addr: PmuAddr::Phasor {
                        name: "Ua".into(),
                        im: false,
                    },
                },
                PmuPoint {
                    field: "an".into(),
                    addr: PmuAddr::Analog("Ua_an".into()),
                },
                PmuPoint {
                    field: "dg".into(),
                    addr: PmuAddr::Digital("dg0".into()),
                },
            ],
        }];
        let bound = bind_points(&devices, &cfg1(), "t");
        let f = frame();
        let none = frame_to_values(&f, &bound, false);
        let vals = &none["devP"];
        match vals.get("freq") {
            Some(SampleValue::Float(v)) => assert!((v - 50.02).abs() < 1e-9),
            other => panic!("freq: {other:?}"),
        }
        match vals.get("dfreq") {
            Some(SampleValue::Float(v)) => assert!((v - 0.12).abs() < 1e-9),
            other => panic!("dfreq: {other:?}"),
        }
        assert!(matches!(vals.get("ua_re"), Some(SampleValue::Float(v)) if *v == 226.0));
        assert!(matches!(vals.get("an"), Some(SampleValue::Float(v)) if *v == 300.0));
        assert!(matches!(vals.get("dg"), Some(SampleValue::Bool(true))));

        // standard + unit=100000 → 恒等。
        let std = frame_to_values(&f, &bound, true);
        assert!(matches!(&std["devP"]["ua_re"], SampleValue::Float(v) if *v == 226.0));
    }

    #[test]
    fn standard_scaling_shrinks_a_unit_1_channel_by_1e5() {
        let mut c = cfg1();
        c.phasor_units = vec![1];
        let devices = vec![DevPoints {
            devid: "devP".into(),
            points: vec![PmuPoint {
                field: "ua_re".into(),
                addr: PmuAddr::Phasor {
                    name: "Ua".into(),
                    im: false,
                },
            }],
        }];
        let bound = bind_points(&devices, &c, "t");
        let std = frame_to_values(&frame(), &bound, true);
        assert!(
            matches!(&std["devP"]["ua_re"], SampleValue::Float(v) if (*v - 0.00226).abs() < 1e-12)
        );
    }

    #[test]
    fn validate_cfg_rejects_foreign_idcode_and_non_rectangular_format() {
        let c = cfg1();
        assert!(validate_cfg(&c, "").is_ok());
        assert!(validate_cfg(&c, "SIMPMU1").is_ok());
        assert!(validate_cfg(&c, "OTHER").is_err());
        let mut bad = cfg1();
        bad.format = 1;
        assert!(validate_cfg(&bad, "").is_err());
    }
}
