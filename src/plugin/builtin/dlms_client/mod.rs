//! DLMS/COSEM 南向采集插件（`dlmsClient`）。
//!
//! 路线 B：`dlms-cosem-kit` 的 sans-I/O `ClientSession` + 自建 tokio TCP 传输
//! （库的 `WrapperTransport` 是同步阻塞的）；wrapper 分帧/关联状态机见 `link.rs`。

mod address;
mod link;

use crate::host::HostContext;
use crate::plugin::sample_sender::SampleSender;
use crate::plugin::traits::Source;
use crate::types::{CtlMessage, Sample, SampleValue};
use address::ObisAddr;
use async_trait::async_trait;
use dlms_cosem_kit::acse::AuthMechanism;
use dlms_cosem_kit::axdr::Data;
use dlms_cosem_kit::client::{ClientConfig, ClientSession, Response, SessionState};
use dlms_cosem_kit::security::{KeyRing, OsRandom, RustCryptoProvider, Secret};
use dlms_cosem_kit::xdlms::{AttributeDescriptorWithSelection, GetDataResult};
use link::{wrap_sap, AssocState, DlmsDecoder, DlmsErr, MAX_APDU};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// 采集插件（注册名 `dlmsClient`）。
#[derive(Debug)]
pub struct DlmsClient;

type Provider = RustCryptoProvider<OsRandom>;
type Session = ClientSession<Provider, 1024>;

/// 插件配置（`InstConfig.app_config` 解析结果）。
#[derive(Debug, Clone)]
pub(crate) struct DlmsCfg {
    host: String,
    port: u16,
    /// 客户端 wrapper 端口（public client 惯用 `0x10`，允许 1..=255）。
    client_sap: u8,
    /// 电表逻辑设备 wrapper 端口（通常为 1，允许 1..=65535）。
    server_sap: u16,
    low_auth: bool,
    password: Option<String>,
    period_secs: u64,
    timeout_ms: u64,
    batch_size: usize,
    reassociate_every: u64,
    max_apdu: u16,
    /// 写后读回校验（T2.3）：写成功后读回同一 OBIS 属性比对。缺省 **false**。
    verify_write: bool,
}

impl DlmsCfg {
    fn io_timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }
}

/// R9：`password` 支持宿主密钥引用（`secret:<ref>`），字面值原样。
///
/// 解析发生在 `run()` 装配期、连接前；明文只留在内存配置里，不写日志。
/// `secret:` 引用在 lux 无值时 `resolve_ref` 返回 `None`——low 认证下必须
/// 拒绝启动（配置了凭据但没写入，不允许静默退回匿名关联）。
async fn resolve_password(cfg: &mut DlmsCfg, lux: &lux::EmbeddedClient) -> Result<(), String> {
    let Some(raw) = cfg.password.clone() else {
        return Ok(());
    };
    match crate::db::secrets::resolve_ref(Some(&raw), lux).await {
        Ok(Some(plain)) => {
            cfg.password = Some(plain);
            Ok(())
        }
        Ok(None) if cfg.low_auth => Err(format!(
            "DLMS password 引用 '{raw}' 已配置但 lux secrets 中无值"
        )),
        Ok(None) => {
            cfg.password = None;
            Ok(())
        }
        Err(e) => Err(format!("DLMS password 解析失败: {e}")),
    }
}

/// 解析 `app_config`；必填/非法项在装配期报错。
pub(crate) fn parse_cfg(app: &serde_json::Value) -> Result<DlmsCfg, String> {
    let endpoint = app
        .get("endpoint")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "app_config.endpoint missing".to_string())?;
    let (host, port) = parse_endpoint(endpoint, 4059)?;
    let client_sap = app
        .get("client_sap")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(link::CLIENT_SAP));
    if !(1..=255).contains(&client_sap) {
        return Err(format!("client_sap={client_sap} 超出 1..=255"));
    }
    let server_sap = app
        .get("server_sap")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(link::SERVER_SAP));
    if !(1..=u16::MAX as u64).contains(&server_sap) {
        return Err(format!("server_sap={server_sap} 超出 1..=65535"));
    }
    let low_auth = match app.get("auth").and_then(serde_json::Value::as_str) {
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "none" => false,
            "low" => true,
            other => return Err(format!("未知 DLMS auth '{other}'（支持 none/low）")),
        },
        None => false,
    };
    let password = app
        .get("password")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    if low_auth && password.as_deref().is_none_or(str::is_empty) {
        return Err("auth=low 时必须配置非空 password".to_string());
    }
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
    let batch_size = app
        .get("batch_size")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(32)
        .clamp(1, 64) as usize;
    let reassociate_every = app
        .get("reassociate_every")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let max_apdu = app
        .get("max_apdu")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(MAX_APDU))
        .clamp(64, 2048) as u16;
    let verify_write = app
        .get("verify_write")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok(DlmsCfg {
        host,
        port,
        client_sap: client_sap as u8,
        server_sap: server_sap as u16,
        low_auth,
        password,
        period_secs,
        timeout_ms,
        batch_size,
        reassociate_every,
        max_apdu,
        verify_write,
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

/// 点位期望的工程值类型（取自 `ChildSpec.r#type`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    U16,
    I16,
    U32,
    I32,
    F32,
    Bool,
    Str,
}

impl ValueKind {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "u16" => Ok(Self::U16),
            "i16" => Ok(Self::I16),
            "u32" => Ok(Self::U32),
            "i32" => Ok(Self::I32),
            "f32" => Ok(Self::F32),
            "bool" => Ok(Self::Bool),
            "str" => Ok(Self::Str),
            other => Err(format!(
                "不支持的 DLMS 类型 '{other}'（支持 u16/i16/u32/i32/f32/bool/str）"
            )),
        }
    }
}

#[derive(Debug, Clone)]
struct PointSpec {
    field: String,
    addr: ObisAddr,
    kind: ValueKind,
}

struct DevPoints {
    devid: String,
    points: Vec<PointSpec>,
}

/// 解析点表；坏点 warn 跳过。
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
            let parsed = address::parse(&c.value)
                .and_then(|addr| ValueKind::parse(&c.r#type).map(|kind| (addr, kind)));
            match parsed {
                Ok((addr, kind)) => points.push(PointSpec { field, addr, kind }),
                Err(e) => tracing::warn!(
                    "[dlmsClient] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' 类型 '{}' 非法，跳过: {e}",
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

/// 自建 tokio 传输 + sans-I/O 会话。
struct DlmsLink {
    stream: crate::io_trace::TraceIo<TcpStream>,
    decoder: DlmsDecoder,
    session: Session,
    client_sap: u16,
    server_sap: u16,
    /// 响应解包缓冲（库的 `handle_response` 把解保护后的 APDU 写入调用方缓冲，
    /// 并借用它返回 `Response<'_>`）。作为字段持有，才能在 GBT 续传循环里
    /// 反复借用而不与跨迭代的借用冲突（库参考驱动同款布局）。
    response_buf: Vec<u8>,
}

impl DlmsLink {
    async fn connect(
        cfg: &DlmsCfg,
        inst_id: &str,
        trace_registry: &crate::io_trace::TraceRegistry,
    ) -> Result<Self, String> {
        let connect_timeout = cfg.io_timeout();
        let stream = tokio::time::timeout(
            connect_timeout,
            TcpStream::connect((cfg.host.as_str(), cfg.port)),
        )
        .await
        .map_err(|_| {
            format!(
                "DLMS connect {}:{} 超时（{connect_timeout:?}）",
                cfg.host, cfg.port
            )
        })?
        .map_err(|e| format!("DLMS connect {}:{}: {e}", cfg.host, cfg.port))?;
        stream
            .set_nodelay(true)
            .map_err(|e| format!("DLMS set_nodelay: {e}"))?;
        // 报文 trace（§4.12）：DLMS/HDLC-over-TCP 是自持 socket 的裸报文协议。
        let stream =
            crate::io_trace::TraceIo::new(stream, inst_id.to_string(), trace_registry.clone());
        let password = match &cfg.password {
            Some(p) => {
                Some(Secret::new(p.as_bytes()).map_err(|e| format!("DLMS password 非法: {e}"))?)
            }
            None => None,
        };
        let client_cfg = ClientConfig {
            client_sap: cfg.client_sap,
            mechanism: if cfg.low_auth {
                AuthMechanism::Low
            } else {
                AuthMechanism::None
            },
            password,
            max_pdu_size: cfg.max_apdu,
            ..Default::default()
        };
        let session = ClientSession::new(
            client_cfg,
            RustCryptoProvider::with_rng(KeyRing::default(), OsRandom),
        );
        Ok(Self {
            stream,
            decoder: DlmsDecoder::with_ports(
                u16::from(cfg.client_sap),
                cfg.server_sap,
                cfg.max_apdu,
            ),
            session,
            client_sap: u16::from(cfg.client_sap),
            server_sap: cfg.server_sap,
            response_buf: vec![0u8; 8192],
        })
    }

    async fn connect_and_associate(
        cfg: &DlmsCfg,
        inst_id: &str,
        trace_registry: &crate::io_trace::TraceRegistry,
    ) -> Result<Self, String> {
        let mut link = Self::connect(cfg, inst_id, trace_registry).await?;
        let mut state = AssocState::Disconnected;
        link.associate(
            cfg.io_timeout(),
            &mut state,
            cfg.password.as_deref().map(str::as_bytes),
        )
        .await?;
        Ok(link)
    }

    /// 发 AARQ 并等 AARE。`password` 是 LLS 认证口令字节（用于 TX dump 脱敏：
    /// 口令以明文出现在 AARQ 的认证值里，真实帧照发，dump 副本把口令字节置 0）。
    async fn associate(
        &mut self,
        timeout: Duration,
        state: &mut AssocState,
        password: Option<&[u8]>,
    ) -> Result<(), String> {
        let mut out = [0u8; 1024];
        let n = self
            .session
            .associate_request(&mut out)
            .map_err(|e| format!("构造 DLMS AARQ 失败: {e}"))?;
        *state = state.begin();
        // R8：send 与 recv 共享同一关联预算；否则对端只收不回（或只写不动）时
        // 关联阶段没有总时限，采集循环与停机都会被拖住。
        let apdu = tokio::time::timeout(timeout, async {
            let framed = wrap_sap(self.client_sap, self.server_sap, &out[..n])?;
            let redacted = match password {
                Some(pw) if !pw.is_empty() => crate::io_trace::redact_bytes(&framed, pw),
                _ => framed.clone(),
            };
            self.stream
                .write_all_redacted(&framed, &redacted)
                .await
                .map_err(|e| format!("DLMS 发送失败: {e}"))?;
            Self::recv(&mut self.stream, &mut self.decoder, timeout)
                .await
                .map_err(DlmsErr::msg)
        })
        .await
        .map_err(|_| format!("DLMS 关联超时（{timeout:?}）"))??;
        let step = self
            .session
            .handle_associate_response(&apdu)
            .map_err(|e| format!("DLMS AARE 解析失败: {e}"))?;
        let (next, result) = state.apply_step(step);
        *state = next;
        result
    }

    /// 只借用传输字段（`stream`/`decoder`/SAP），不借整个 `self`——
    /// 这样 `exchange` 的 GBT 循环里可与借用 `response_buf`/`session` 的
    /// `handle_response` 共存（库参考驱动的 transport 与 session 同样分离）。
    async fn send(
        stream: &mut crate::io_trace::TraceIo<TcpStream>,
        client_sap: u16,
        server_sap: u16,
        apdu: &[u8],
    ) -> Result<(), DlmsErr> {
        let framed = wrap_sap(client_sap, server_sap, apdu).map_err(DlmsErr::Conn)?;
        stream
            .write_all(&framed)
            .await
            .map_err(|e| DlmsErr::Conn(format!("DLMS 发送失败: {e}")))
    }

    /// 读一个 APDU。`budget` 是**整次交换剩余的时限**（R7），不是每次 read 的时限。
    async fn recv(
        stream: &mut crate::io_trace::TraceIo<TcpStream>,
        decoder: &mut DlmsDecoder,
        budget: Duration,
    ) -> Result<Vec<u8>, DlmsErr> {
        if let Some(apdu) = decoder.pop() {
            return Ok(apdu);
        }
        let deadline = tokio::time::Instant::now() + budget;
        let mut buf = [0u8; 4096];
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return Err(DlmsErr::Conn(format!(
                    "DLMS 接收超时（{budget:?}，对端无响应）"
                )));
            }
            let n = tokio::time::timeout(left, stream.read(&mut buf))
                .await
                .map_err(|_| DlmsErr::Conn(format!("DLMS 接收超时（{budget:?}，对端无响应）")))?
                .map_err(|e| DlmsErr::Conn(format!("DLMS 接收失败: {e}")))?;
            if n == 0 {
                return Err(DlmsErr::Conn("DLMS 连接被对端关闭".to_string()));
            }
            if let Some(apdu) = decoder.feed(&buf[..n]).map_err(DlmsErr::Conn)? {
                return Ok(apdu);
            }
        }
    }

    /// with-list 批量读；单点 `DataError` 不影响同批其它点。
    async fn read_values(
        &mut self,
        items: &[PointSpec],
        timeout: Duration,
    ) -> Result<Vec<(String, Result<SampleValue, String>)>, DlmsErr> {
        if self.session.state() != SessionState::Associated {
            return Err(DlmsErr::Conn("DLMS 会话未关联".to_string()));
        }
        let descriptors: Vec<AttributeDescriptorWithSelection<'_>> = items
            .iter()
            .map(|p| AttributeDescriptorWithSelection {
                descriptor: p.addr.descriptor(),
                access: None,
            })
            .collect();
        let mut req = [0u8; 1024];
        let n = self
            .session
            .get_request_with_list(&descriptors, &mut req)
            .map_err(|e| DlmsErr::Conn(format!("构造 DLMS with-list 读失败: {e}")))?;
        self.exchange(&req[..n], timeout, |response| match response {
            Response::DataList(list) => {
                let mut out = Vec::with_capacity(items.len());
                let mut iter = list.iter();
                for p in items {
                    let result = match iter.next() {
                        Some(Ok(GetDataResult::Data(data))) => data_to_sample(data, p.kind),
                        Some(Ok(GetDataResult::Error(e))) => {
                            Err(format!("DLMS 数据访问失败: {e:?}"))
                        }
                        Some(Err(e)) => Err(format!("DLMS 列表元素解码失败: {e}")),
                        None => Err("DLMS with-list 响应项数不足".to_string()),
                    };
                    out.push((p.field.clone(), result));
                }
                Ok(out)
            }
            Response::DataError(e) => Err(DlmsErr::Biz(format!("DLMS with-list 被拒绝: {e:?}"))),
            other => Err(DlmsErr::Conn(format!("DLMS 读响应类型意外: {other:?}"))),
        })
        .await
    }

    /// 单属性写；对端拒绝归业务失败。
    async fn write_value(
        &mut self,
        addr: ObisAddr,
        value: Data<'static>,
        timeout: Duration,
    ) -> Result<(), DlmsErr> {
        if self.session.state() != SessionState::Associated {
            return Err(DlmsErr::Conn("DLMS 会话未关联".to_string()));
        }
        let mut req = [0u8; 1024];
        let n = self
            .session
            .set_request(addr.descriptor(), None, value, &mut req)
            .map_err(|e| DlmsErr::Conn(format!("构造 DLMS 写请求失败: {e}")))?;
        self.exchange(&req[..n], timeout, |response| match response {
            Response::Ok => Ok(()),
            Response::DataError(e) => Err(DlmsErr::Biz(format!("DLMS 写被拒绝: {e:?}"))),
            other => Err(DlmsErr::Conn(format!("DLMS 写响应类型意外: {other:?}"))),
        })
        .await
    }

    /// 发一个请求并收齐它的响应，**整次交换共用一个总时限**（R7）。
    ///
    /// **R3 GBT**：分块响应按库参考驱动（`client/driver.rs` 的 `run`）处理——
    /// `Pending` 继续收、`Acknowledge` 回发确认字节、非 GBT 的
    /// `get-response-with-datablock` 续发 `get_next_block_request`，
    /// 直到拿到最终响应。此前这些变体落入兜底分支被当成连接失效，导致误重连。
    /// 发一个请求并收齐它的响应，用 `finish` 就地把最终响应转成 owned 的 `T`。
    ///
    /// **R7**：整次交换共用一个总时限（对端"每隔 timeout-ε 滴一个字节"不能拖住采集）。
    /// **R3**：GBT 按库参考驱动（`client/driver.rs` 的 `run`）处理——`Pending` 续收、
    /// `Acknowledge` 回发确认、非 GBT 的 `get-response-with-datablock` 续发续块请求。
    /// GBT 完成帧**不可重复解包**（接收游标已清 → UnexpectedMessage），故全程只解包一次。
    ///
    /// `finish` 在循环内被调用：`Response<'_>` 借用 `response_buf`，不能逃出循环
    /// （局部缓冲会 E0515、放回 self 会 E0505），所以在此就地转成 owned——
    /// 这也是库参考驱动用 `step` 回调消费响应的原因。
    async fn exchange<T>(
        &mut self,
        request: &[u8],
        timeout: Duration,
        finish: impl Fn(Response<'_>) -> Result<T, DlmsErr>,
    ) -> Result<T, DlmsErr> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut pending: Option<Vec<u8>> = Some(request.to_vec());
        loop {
            if let Some(req) = pending.take() {
                Self::send(&mut self.stream, self.client_sap, self.server_sap, &req).await?;
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return Err(DlmsErr::Conn(format!(
                    "DLMS 交换总超时（{timeout:?}）：对端未在期限内给齐响应"
                )));
            }
            let apdu = Self::recv(&mut self.stream, &mut self.decoder, left).await?;
            let response = self
                .session
                .handle_response(&apdu, self.response_buf.as_mut_slice())
                .map_err(|e| DlmsErr::Conn(format!("DLMS 响应解析失败: {e}")))?;
            // 续传所需信息必须先拷出（ack 字节 / 续块请求），使借用随本次迭代结束。
            enum Next {
                Nothing,
                Send(Vec<u8>),
            }
            let next = match response {
                Response::Pending => Next::Nothing,
                Response::Acknowledge(ack) => Next::Send(ack.as_bytes().to_vec()),
                Response::Block { last, number, .. } if !last => {
                    let mut out = [0u8; 1024];
                    let n = self
                        .session
                        .get_next_block_request(number, &mut out)
                        .map_err(|e| DlmsErr::Conn(format!("构造 DLMS 续块请求失败: {e}")))?;
                    Next::Send(out[..n].to_vec())
                }
                done => return finish(done),
            };
            if let Next::Send(bytes) = next {
                pending = Some(bytes);
            }
        }
    }

    /// 停机时尽力 RELEASE（最多等 1s），失败不影响退出。
    async fn release(&mut self, timeout: Duration) {
        let mut out = [0u8; 1024];
        let Ok(n) = self.session.release_request(&mut out) else {
            return;
        };
        let (c, s) = (self.client_sap, self.server_sap);
        let (stream, decoder) = (&mut self.stream, &mut self.decoder);
        let _ = tokio::time::timeout(timeout, async move {
            let _ = Self::send(stream, c, s, &out[..n]).await;
            let _ = Self::recv(stream, decoder, timeout).await;
        })
        .await;
    }
}

fn data_to_sample(data: Data<'_>, kind: ValueKind) -> Result<SampleValue, String> {
    match kind {
        ValueKind::U16 => data
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .map(|v| SampleValue::UInt(u64::from(v)))
            .ok_or_else(|| format!("DLMS 值不能安全转换为 u16: {data:?}")),
        ValueKind::I16 => data
            .as_i64()
            .and_then(|v| i16::try_from(v).ok())
            .map(|v| SampleValue::Int(i64::from(v)))
            .ok_or_else(|| format!("DLMS 值不能安全转换为 i16: {data:?}")),
        ValueKind::U32 => data
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .map(|v| SampleValue::UInt(u64::from(v)))
            .ok_or_else(|| format!("DLMS 值不能安全转换为 u32: {data:?}")),
        ValueKind::I32 => data
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .map(|v| SampleValue::Int(i64::from(v)))
            .ok_or_else(|| format!("DLMS 值不能安全转换为 i32: {data:?}")),
        ValueKind::F32 => match data {
            Data::Float32(v) => Ok(SampleValue::Float(f64::from(v))),
            Data::Float64(v) => {
                let narrowed = v as f32;
                if narrowed.is_finite() {
                    Ok(SampleValue::Float(f64::from(narrowed)))
                } else {
                    Err(format!("DLMS Float64 超出 f32 范围: {v}"))
                }
            }
            _ => data
                .as_i64()
                .map(|v| SampleValue::Float(v as f64))
                .ok_or_else(|| format!("DLMS 值不能安全转换为 f32: {data:?}")),
        },
        ValueKind::Bool => data
            .as_bool()
            .map(SampleValue::Bool)
            .ok_or_else(|| format!("DLMS 值不能安全转换为 bool: {data:?}")),
        ValueKind::Str => data
            .as_str()
            .map(|s| SampleValue::Str(s.to_string()))
            .or_else(|| {
                data.as_bytes()
                    .map(|b| SampleValue::Str(String::from_utf8_lossy(b).to_string()))
            })
            .ok_or_else(|| format!("DLMS 值不能安全转换为 str: {data:?}")),
    }
}

/// 写目标索引（§4.6）：启动期建好；设备内重名或全表多义都拒绝。
#[derive(Debug, Default)]
struct WriteIndex {
    entries: Vec<WriteEntry>,
    by_tag: HashMap<String, Vec<usize>>,
    by_addr: HashMap<ObisAddr, Vec<usize>>,
}

#[derive(Debug, Clone)]
struct WriteEntry {
    devid: String,
    field: String,
    addr: ObisAddr,
    kind: ValueKind,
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
                    addr: p.addr,
                    kind: p.kind,
                    rw: acl
                        .get(&dev.devid, &p.field)
                        .unwrap_or(crate::model::types::TagRw::Rw),
                });
                idx.by_tag.entry(p.field.clone()).or_default().push(i);
                idx.by_addr.entry(p.addr).or_default().push(i);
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
        self.check_rw(pick, &format!("tag '{tag}'"))?;
        Ok(self.entries[pick].clone())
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

    fn resolve_addr(&self, addr: ObisAddr) -> Result<WriteEntry, String> {
        match self.by_addr.get(&addr).map(Vec::as_slice) {
            None | Some([]) => Err(format!(
                "写命令地址 {}:{}:{} 不在点表中（未配置为采集点，拒绝写）",
                addr.class_id, addr.obis, addr.attr
            )),
            Some([i]) => {
                self.check_rw(
                    *i,
                    &format!("地址 {}:{}:{}", addr.class_id, addr.obis, addr.attr),
                )?;
                Ok(self.entries[*i].clone())
            }
            Some(hits) => Err(format!(
                "写命令地址 {}:{}:{} 在点表中重复 {} 处（{}），无法确定类型",
                addr.class_id,
                addr.obis,
                addr.attr,
                hits.len(),
                hits.iter()
                    .map(|&i| self.entries[i].field.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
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
        let addr = address::parse(raw)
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

/// JSON 写值 → A-XDR Data（string 写首版不支持）。
fn convert_write(kind: ValueKind, v: &serde_json::Value) -> Result<Data<'static>, String> {
    match kind {
        ValueKind::U16 => {
            let n = v
                .as_u64()
                .ok_or_else(|| format!("写值 {v} 不能写入 u16 点位（需 0..=65535 整数）"))?;
            let n = u16::try_from(n).map_err(|_| format!("写值 {v} 超出 u16 范围（0..=65535）"))?;
            Ok(Data::LongUnsigned(n))
        }
        ValueKind::I16 => {
            let n = v
                .as_i64()
                .ok_or_else(|| format!("写值 {v} 不能写入 i16 点位（需 -32768..=32767 整数）"))?;
            let n = i16::try_from(n)
                .map_err(|_| format!("写值 {v} 超出 i16 范围（-32768..=32767）"))?;
            Ok(Data::Long(n))
        }
        ValueKind::U32 => {
            let n = v
                .as_u64()
                .ok_or_else(|| format!("写值 {v} 不能写入 u32 点位（需 0..=4294967295 整数）"))?;
            let n = u32::try_from(n)
                .map_err(|_| format!("写值 {v} 超出 u32 范围（0..=4294967295）"))?;
            Ok(Data::DoubleLongUnsigned(n))
        }
        ValueKind::I32 => {
            let n = v.as_i64().ok_or_else(|| {
                format!("写值 {v} 不能写入 i32 点位（需 -2147483648..=2147483647 整数）")
            })?;
            let n = i32::try_from(n)
                .map_err(|_| format!("写值 {v} 超出 i32 范围（-2147483648..=2147483647）"))?;
            Ok(Data::DoubleLong(n))
        }
        ValueKind::F32 => {
            let f = v
                .as_f64()
                .ok_or_else(|| format!("写值 {v} 不能写入 f32 点位（需数值）"))?;
            let f = f as f32;
            if !f.is_finite() {
                return Err(format!("写值 {v} 不能写入 f32 点位（非有限浮点）"));
            }
            Ok(Data::Float32(f))
        }
        ValueKind::Bool => Ok(Data::Boolean(json_bool(v)?)),
        ValueKind::Str => Err("DLMS 字符串写首版不支持".to_string()),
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
    link: Option<&mut DlmsLink>,
    data: &str,
    devid: &str,
    index: &WriteIndex,
    cfg: &DlmsCfg,
    verify_metrics: &mut crate::plugin::write_verify::VerifyMetrics,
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
    let typed = match convert_write(target.kind, value) {
        Ok(v) => v,
        Err(e) => return (Err(e), false),
    };
    let Some(link) = link else {
        return (
            Err(format!(
                "not connected: 写命令目标 {}:{}:{} 无法下发（实例未关联电表，下个采集 tick 重连）",
                target.addr.class_id, target.addr.obis, target.addr.attr
            )),
            false,
        );
    };
    match link.write_value(target.addr, typed, cfg.io_timeout()).await {
        Ok(()) => {
            if !cfg.verify_write {
                return (Ok(()), false);
            }
            // T2.3：写应答成功后读回同一 OBIS 属性，与写入值比较。
            let verify_started = std::time::Instant::now();
            let spec = PointSpec {
                field: target.field.clone(),
                addr: target.addr,
                kind: target.kind,
            };
            let got = match link.read_values(&[spec], cfg.io_timeout()).await {
                Ok(mut items) => match items.pop() {
                    Some((_, Ok(v))) => v,
                    Some((_, Err(e))) => {
                        verify_metrics.record_fail(verify_started.elapsed());
                        return (
                            Err(format!(
                                "写后校验失败：读回 {}:{}:{} 失败: {e}（写入已发出，电表状态未知）",
                                target.addr.class_id, target.addr.obis, target.addr.attr
                            )),
                            false,
                        );
                    }
                    None => {
                        verify_metrics.record_fail(verify_started.elapsed());
                        return (
                            Err("写后校验失败：读回无结果（写入已发出，电表状态未知）".to_string()),
                            false,
                        );
                    }
                },
                Err(DlmsErr::Biz(e)) => {
                    verify_metrics.record_fail(verify_started.elapsed());
                    return (
                        Err(format!(
                            "写后校验失败：读回 {}:{}:{} 失败: {e}（写入已发出，电表状态未知）",
                            target.addr.class_id, target.addr.obis, target.addr.attr
                        )),
                        false,
                    );
                }
                Err(err @ DlmsErr::Conn(_)) => {
                    if err.is_timeout() {
                        verify_metrics.record_timeout(verify_started.elapsed());
                    } else {
                        verify_metrics.record_fail(verify_started.elapsed());
                    }
                    return (
                        Err(format!(
                            "写后校验失败：读回 {}:{}:{} 失败: {}（写入已发出，电表状态未知）",
                            target.addr.class_id,
                            target.addr.obis,
                            target.addr.attr,
                            err.msg()
                        )),
                        true,
                    );
                }
            };
            let expected = match data_to_sample(typed, target.kind) {
                Ok(v) => v,
                Err(e) => {
                    verify_metrics.record_fail(verify_started.elapsed());
                    return (Err(format!("写后校验失败：期望值转换失败: {e}")), false);
                }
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
                        "写后校验失败：{}:{}:{} {reason}（写入已发出，电表状态未知）",
                        target.addr.class_id, target.addr.obis, target.addr.attr
                    )),
                    false,
                );
            }
            verify_metrics.record_ok(verify_started.elapsed());
            (Ok(()), false)
        }
        Err(DlmsErr::Biz(e)) => (Err(e), false),
        Err(DlmsErr::Conn(e)) => (Err(e), true),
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
impl Source for DlmsClient {
    fn name(&self) -> &'static str {
        "dlmsClient"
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
        let mut cfg = match parse_cfg(&inst.app_config) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("[dlmsClient] inst {inst_id} bad config: {e}");
                return;
            }
        };
        if let Err(e) = resolve_password(&mut cfg, &ctx.lux).await {
            tracing::warn!("[dlmsClient] inst {inst_id} bad config: {e}");
            return;
        }
        let (expanded, acl) = match crate::model::expand::expand_with_acl(&ctx.lux, &inst.devices)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("[dlmsClient] inst {inst_id} 绑定展开失败（设备未注册？）: {e}");
                return;
            }
        };
        let devices = build_devices(&expanded, inst_id.as_str());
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

        let mut link: Option<DlmsLink> = None;
        let mut point_bad: u64 = 0;
        let mut associates: u64 = 0;
        let mut rounds: u64 = 0;
        // T2.5：写后回读观测（失败/超时分类/耗时，进 stat extra）。
        let mut verify_metrics = crate::plugin::write_verify::VerifyMetrics::default();

        loop {
            tokio::select! {
                _ = token.cancelled() => {
                    tracing::info!("[dlmsClient] inst {inst_id} stopping");
                    break;
                }
                msg = cmd_rx.recv() => {
                    let Some(m) = msg else { break };
                    let (result, drop_conn) = if m.cmd == "write" {
                        let write = handle_write(
                            link.as_mut(),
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
                                    "[dlmsClient] inst {inst_id} 停机中断写命令 request_id={:?}",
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
                            "[dlmsClient] inst {inst_id} cmd {} devid {} 失败: {e}",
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
                        "[dlmsClient] inst {inst_id} 运行状态: session={} health={} ticks={} fails={} point_bad={} associates={}",
                        if link.is_some() { "connected" } else { "disconnected" },
                        tracker.status(),
                        tracker.tick_count(),
                        tracker.fail_count(),
                        point_bad,
                        associates,
                    );
                }
                _ = flush_ticker.tick() => {
                    tracker.flush_if_due().await;
                }
                _ = ticker.tick() => {
                    let tick_started = std::time::Instant::now();
                    if link.is_none() {
                        let conn = DlmsLink::connect_and_associate(
                            &cfg,
                            inst_id.as_str(),
                            &ctx.trace_registry,
                        );
                        tokio::pin!(conn);
                        let conn = tokio::select! {
                            r = &mut conn => r,
                            _ = token.cancelled() => {
                                tracing::info!("[dlmsClient] inst {inst_id} 停机中断建连/关联");
                                break;
                            }
                        };
                        match conn {
                            Ok(l) => {
                                associates += 1;
                                tracker.extra_insert("associate_count", serde_json::json!(associates));
                                tracing::info!(
                                    "[dlmsClient] inst {inst_id} associated {}:{} (sap {}→{})",
                                    cfg.host, cfg.port, cfg.client_sap, cfg.server_sap
                                );
                                link = Some(l);
                                rounds = 0;
                            }
                            Err(e) => {
                                tracker.tick_fail(&format!("associate failed: {e}"));
                                tracing::warn!("[dlmsClient] inst {inst_id} associate failed: {e}");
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
                        for chunk in dev.points.chunks(cfg.batch_size) {
                            match l.read_values(chunk, cfg.io_timeout()).await {
                                Ok(items) => {
                                    for (field, res) in items {
                                        match res {
                                            Ok(v) => { values.insert(field, v); }
                                            Err(e) => {
                                                point_bad += 1;
                                                tracing::warn!(
                                                    "[dlmsClient] inst {inst_id} dev {} 点 '{field}' 取值失败: {e}（坏值累计 {point_bad}）",
                                                    dev.devid
                                                );
                                                values.insert(field, SampleValue::Null);
                                            }
                                        }
                                    }
                                }
                                Err(DlmsErr::Conn(reason)) => {
                                    tracing::warn!("[dlmsClient] inst {inst_id} 连接失效: {reason}");
                                    conn_lost = true;
                                    break;
                                }
                                Err(DlmsErr::Biz(reason)) => {
                                    tick_ok = false;
                                    point_bad += chunk.len() as u64;
                                    tracing::warn!(
                                        "[dlmsClient] inst {inst_id} dev {} 读批失败，本批 {} 点标 Null: {reason}",
                                        dev.devid,
                                        chunk.len()
                                    );
                                    for p in chunk {
                                        values.insert(p.field.clone(), SampleValue::Null);
                                    }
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
                            tick_ok = false;
                            break;
                        }
                    }
                    if conn_lost {
                        tick_ok = false;
                        tracker.tick_fail("association lost");
                        link = None;
                    } else if cfg.reassociate_every > 0 {
                        rounds += 1;
                        if rounds >= cfg.reassociate_every {
                            if let Some(mut l) = link.take() {
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(1),
                                    l.release(Duration::from_secs(1)),
                                )
                                .await;
                            }
                            rounds = 0;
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

        if let Some(mut l) = link.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), l.release(Duration::from_secs(1)))
                .await;
        }
        tracker.set_status("stopped");
        tracker.flush().await;
        tracing::info!("[dlmsClient] inst {inst_id} exited");
    }
}

inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "dlmsClient",
        create: || Box::new(DlmsClient),
        trace: crate::plugin::registry::TraceKind::Raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::builtin::dlms_client::link::{CLIENT_SAP, SERVER_SAP};
    use dlms_cosem_kit::Obis;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    async fn test_lux(tag: &str) -> lux::EmbeddedClient {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("dlms-{tag}-{}-{nanos}", std::process::id()))
                    .to_str()
                    .expect("utf8")
                    .to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("test lux");
        let client = handle.client();
        std::mem::forget(handle);
        client
    }

    /// R9：`password` 的 `secret:<ref>` 走 lux secrets 表；字面值原样；
    /// low 认证下引用无值必须装配失败（不静默匿名关联）。
    #[tokio::test]
    async fn password_secret_ref_is_resolved_from_lux() {
        let client = test_lux("pw").await;
        crate::db::secrets::set(&client, "secret:meter_pw", "pw-123")
            .await
            .unwrap();

        let mut c = parse_cfg(&json!({
            "endpoint": "h", "auth": "low", "password": "secret:meter_pw"
        }))
        .unwrap();
        resolve_password(&mut c, &client).await.unwrap();
        assert_eq!(c.password.as_deref(), Some("pw-123"));

        let mut c = parse_cfg(&json!({
            "endpoint": "h", "auth": "low", "password": "literal-pw"
        }))
        .unwrap();
        resolve_password(&mut c, &client).await.unwrap();
        assert_eq!(c.password.as_deref(), Some("literal-pw"));

        let mut c = parse_cfg(&json!({
            "endpoint": "h", "auth": "low", "password": "secret:absent"
        }))
        .unwrap();
        assert!(
            resolve_password(&mut c, &client).await.is_err(),
            "low 认证引用无值必须拒绝启动"
        );
    }

    /// R8：TCP 建连成功但对端不回 AARE 时，关联必须在预算内失败。
    #[tokio::test]
    async fn associate_times_out_on_silent_peer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (_sock, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let cfg = parse_cfg(&json!({
            "endpoint": addr.to_string(), "timeout_ms": 100
        }))
        .unwrap();
        let mut link = DlmsLink::connect(&cfg, "t", &crate::io_trace::TraceRegistry::new())
            .await
            .expect("TCP connect 应成功");
        let mut state = AssocState::Disconnected;
        let started = std::time::Instant::now();
        let err = match link.associate(cfg.io_timeout(), &mut state, None).await {
            Err(e) => e,
            Ok(()) => panic!("对端不回 AARE 必须超时失败"),
        };
        assert!(err.contains("超时"), "错误应说明关联/接收超时，实际: {err}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "关联超时耗时 {:?}",
            started.elapsed()
        );
        server.abort();
    }

    /// 2026-12-27 审查：DLMS 关联请求（AARQ）里的 LLS 口令在线缆上明文——真实帧照发，
    /// 报文 trace 的 TX dump 必须脱敏（口令字节置 0）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn associate_trace_dump_masks_lls_password() {
        use dlms_cosem_kit::acse::{
            Aare, AssociationResult, AuthMechanism, Diagnostic, UserDiagnostic,
        };
        use dlms_cosem_kit::codec::Encode;
        use dlms_cosem_kit::xdlms::Apdu;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        fn wrap(apdu: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            dlms_cosem_kit::transport::wrapper::Wpdu::new(SERVER_SAP, CLIENT_SAP, apdu)
                .unwrap()
                .encode(&mut out)
                .unwrap();
            out
        }
        let mut aare_apdu = Vec::new();
        Apdu::Aare(Aare {
            result: AssociationResult::Accepted,
            diagnostic: Diagnostic::User(UserDiagnostic::Null),
            // 客户端以 low 机制关联时，AARE 必须回同样的 mechanism_name，否则库判
            // AuthenticationRequired（session.rs:576）。
            mechanism_name: Some(AuthMechanism::Low),
            ..Default::default()
        })
        .encode(&mut aare_apdu)
        .unwrap();
        let aare = wrap(&aare_apdu);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (raw_tx, raw_rx) = tokio::sync::oneshot::channel::<Vec<u8>>();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut h = [0u8; 8];
            sock.read_exact(&mut h).await.unwrap();
            let len = u16::from_be_bytes([h[6], h[7]]) as usize;
            let mut payload = vec![0u8; len];
            sock.read_exact(&mut payload).await.unwrap();
            let mut raw = h.to_vec();
            raw.extend_from_slice(&payload);
            let _ = raw_tx.send(raw);
            sock.write_all(&aare).await.unwrap();
            tokio::time::sleep(Duration::from_secs(2)).await;
        });

        let cfg = parse_cfg(&json!({
            "endpoint": format!("127.0.0.1:{port}"),
            "timeout_ms": 2000,
            "auth": "low",
            "password": "S3CRET",
        }))
        .unwrap();
        let bus = crate::event_bus::EventBus::new(16);
        let mut rx = bus.subscribe();
        let registry = crate::io_trace::TraceRegistry::with_sender(bus);
        let deadline = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
            + 60_000;
        registry.activate("inst", deadline);
        let mut link = DlmsLink::connect(&cfg, "inst", &registry).await.unwrap();
        let mut state = AssocState::Disconnected;
        link.associate(cfg.io_timeout(), &mut state, Some(b"S3CRET"))
            .await
            .unwrap();
        assert_eq!(state, AssocState::Associated);

        let raw = raw_rx.await.unwrap();
        assert!(
            raw.windows(6).any(|w| w == b"S3CRET"),
            "线缆上的 AARQ 必须带口令（真实帧不脱敏）"
        );
        // 总线里先 TX 后 RX（关联请求先发、AARE 后收）；取 TX 那条断言。
        loop {
            match rx.recv().await.unwrap() {
                crate::event_bus::EventPayload::Packet {
                    dir,
                    hex,
                    total_len,
                    ..
                } => {
                    if dir != "tx" {
                        continue;
                    }
                    assert_eq!(total_len, raw.len(), "total_len = 真实帧长");
                    assert!(
                        !hex.contains("53 33 43 52 45 54"),
                        "TX dump 不得含口令 hex（S3CRET）: {hex}"
                    );
                    assert!(
                        hex.contains("00 00 00 00 00 00"),
                        "口令 6 字节应被置 0: {hex}"
                    );
                    break;
                }
                other => panic!("应收到 Packet 事件,实得 {other:?}"),
            }
        }
    }

    #[test]
    fn parse_cfg_defaults() {
        let c = parse_cfg(&json!({"endpoint": "127.0.0.1"})).unwrap();
        assert_eq!(c.host, "127.0.0.1");
        assert_eq!(c.port, 4059);
        assert_eq!(c.client_sap, 0x10);
        assert_eq!(c.server_sap, 1);
        assert!(!c.low_auth);
        assert_eq!(c.period_secs, 2);
        assert_eq!(c.timeout_ms, 2000);
        assert_eq!(c.batch_size, 32);
        assert_eq!(c.reassociate_every, 0);
        assert_eq!(c.max_apdu, MAX_APDU);
        assert!(!c.verify_write, "verify_write 缺省关闭（T2.3）");
        let c = parse_cfg(&json!({"endpoint": "127.0.0.1", "verify_write": true})).unwrap();
        assert!(c.verify_write);
    }

    #[test]
    fn parse_cfg_validates_auth_and_clamps() {
        assert!(parse_cfg(&json!({})).is_err(), "endpoint 必填");
        assert!(parse_cfg(&json!({"endpoint": "h", "auth": "high_gmac"})).is_err());
        assert!(
            parse_cfg(&json!({"endpoint": "h", "auth": "low"})).is_err(),
            "low 必须带 password"
        );
        let c = parse_cfg(&json!({
            "endpoint": "h:4060",
            "auth": "low",
            "password": "secret",
            "batch_size": 999,
            "timeout_ms": 0
        }))
        .unwrap();
        assert!(c.low_auth);
        assert_eq!(c.batch_size, 64);
        assert_eq!(c.timeout_ms, 100);
    }

    #[test]
    fn data_to_sample_converts_expected_types() {
        assert_eq!(
            data_to_sample(Data::DoubleLongUnsigned(12345), ValueKind::U32).unwrap(),
            SampleValue::UInt(12345)
        );
        assert_eq!(
            data_to_sample(Data::Float32(1.5), ValueKind::F32).unwrap(),
            SampleValue::Float(1.5)
        );
        assert_eq!(
            data_to_sample(Data::Boolean(true), ValueKind::Bool).unwrap(),
            SampleValue::Bool(true)
        );
        assert_eq!(
            data_to_sample(Data::VisibleString(b"SIM"), ValueKind::Str).unwrap(),
            SampleValue::Str("SIM".to_string())
        );
        assert_eq!(
            data_to_sample(Data::LongUnsigned(7), ValueKind::U32).unwrap(),
            SampleValue::UInt(7),
            "u16 → u32 属安全加宽，允许"
        );
        assert!(
            data_to_sample(Data::Long(-1), ValueKind::U32).is_err(),
            "负数不能安全转换为 u32"
        );
    }

    #[test]
    fn convert_write_is_strict_and_typed() {
        assert_eq!(
            convert_write(ValueKind::U32, &json!(4321)).unwrap(),
            Data::DoubleLongUnsigned(4321)
        );
        assert_eq!(
            convert_write(ValueKind::Bool, &json!(1)).unwrap(),
            Data::Boolean(true)
        );
        assert!(convert_write(ValueKind::U32, &json!(-1)).is_err());
        assert!(convert_write(ValueKind::U32, &json!(4_294_967_296u64)).is_err());
        assert!(convert_write(ValueKind::Str, &json!("x")).is_err());
    }

    #[test]
    fn write_index_resolves_tag_and_addr() {
        let addr = address::parse("3:1-0:2.8.0*255:2").unwrap();
        let idx = WriteIndex::build(
            &[DevPoints {
                devid: "devD".into(),
                points: vec![PointSpec {
                    field: "setp".into(),
                    addr,
                    kind: ValueKind::U32,
                }],
            }],
            &crate::model::expand::WriteAcl::default(),
        );
        assert_eq!(
            idx.resolve_tag("devD", "setp").unwrap().kind,
            ValueKind::U32
        );
        assert_eq!(idx.resolve_addr(addr).unwrap().field, "setp");
        assert!(idx
            .resolve_addr(address::parse("3:1-0:9.9.9*255:2").unwrap())
            .is_err());
        assert!(idx.resolve_tag("devD", "nope").is_err());
    }

    /// T2.4：rw=r 的 tag 与地址都拒写。
    #[test]
    fn write_index_rejects_readonly_tag_and_addr() {
        let addr = address::parse("3:1-0:2.8.0*255:2").unwrap();
        let mut acl = crate::model::expand::WriteAcl::default();
        acl.insert("devD", "setp", crate::model::types::TagRw::R);
        let idx = WriteIndex::build(
            &[DevPoints {
                devid: "devD".into(),
                points: vec![PointSpec {
                    field: "setp".into(),
                    addr,
                    kind: ValueKind::U32,
                }],
            }],
            &acl,
        );
        assert!(idx
            .resolve_tag("devD", "setp")
            .unwrap_err()
            .contains("rw=r"));
        assert!(idx.resolve_addr(addr).unwrap_err().contains("rw=r"));
    }

    #[test]
    fn addr_parse_canonical_obis() {
        let a = address::parse("3:1-0:1.8.0*255:2").unwrap();
        assert_eq!(a.obis, Obis::new(1, 0, 1, 8, 0, 255));
        assert_eq!(a.attr, 2);
    }

    /// R3 回归：驱动**插件自己的 `exchange`**——GBT 分块响应要被续传收齐，
    /// 不能被兜底分支当成连接失效而误重连。
    ///
    /// 对端是测试内的最小 TCP 回放器：AARE 与 GBT 帧都由库类型/编码器生成，
    /// 它只按序回放字节、不含协议判断；被测对象是插件的续传循环。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exchange_reassembles_gbt_response() {
        use dlms_cosem_kit::acse::{Aare, AssociationResult, Diagnostic, UserDiagnostic};
        use dlms_cosem_kit::codec::Encode;
        use dlms_cosem_kit::xdlms::{
            Apdu, BlockControl, GeneralBlockTransfer, GetResponse, InvokeId, List,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        fn wrap(apdu: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            dlms_cosem_kit::transport::wrapper::Wpdu::new(SERVER_SAP, CLIENT_SAP, apdu)
                .unwrap()
                .encode(&mut out)
                .unwrap();
            out
        }
        fn encode(apdu: Apdu<'_>) -> Vec<u8> {
            let mut out = Vec::new();
            apdu.encode(&mut out).unwrap();
            out
        }
        // 所有帧在 spawn 前预生成（owned）。
        let aare = wrap(&encode(Apdu::Aare(Aare {
            result: AssociationResult::Accepted,
            diagnostic: Diagnostic::User(UserDiagnostic::Null),
            ..Default::default()
        })));
        let whole = encode(Apdu::GetResponse(GetResponse::WithList {
            invoke_id: InvokeId::confirmed(1),
            results: List::from_raw(
                2,
                &[
                    0x00, 0x06, 0x00, 0x00, 0x00, 0x07, 0x00, 0x06, 0x00, 0x00, 0x00, 0x09,
                ],
            ),
        }));
        let gbt = |num: u16, last: bool, data: &[u8]| {
            wrap(&encode(Apdu::GeneralBlockTransfer(GeneralBlockTransfer {
                control: BlockControl::new(last, false, 4),
                block_number: num,
                block_number_ack: 0,
                block_data: data,
            })))
        };
        let mid = whole.len() / 2;
        let first = gbt(1, false, &whole[..mid]);
        let last = gbt(2, true, &whole[mid..]);

        async fn read_one(s: &mut tokio::net::TcpStream) -> Vec<u8> {
            let mut h = [0u8; 8];
            s.read_exact(&mut h).await.unwrap();
            let len = u16::from_be_bytes([h[6], h[7]]) as usize;
            let mut b = vec![0u8; len];
            s.read_exact(&mut b).await.unwrap();
            b
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ack_seen = Arc::new(AtomicBool::new(false));
        let ack_flag = ack_seen.clone();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _aarq = read_one(&mut sock).await;
            sock.write_all(&aare).await.unwrap();
            let _req = read_one(&mut sock).await;
            sock.write_all(&first).await.unwrap();
            let ack = read_one(&mut sock).await;
            // read_one 已剥 wrapper 头；GBT ack 的 APDU tag = 0xE0。
            if ack.first() == Some(&0xE0) {
                ack_flag.store(true, Ordering::SeqCst);
            }
            sock.write_all(&last).await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let cfg = parse_cfg(&json!({
            "endpoint": format!("127.0.0.1:{port}"),
            "timeout_ms": 2000,
        }))
        .unwrap();
        let mut link = DlmsLink::connect(&cfg, "t", &crate::io_trace::TraceRegistry::new())
            .await
            .unwrap();
        let mut state = AssocState::Disconnected;
        link.associate(cfg.io_timeout(), &mut state, None)
            .await
            .unwrap();
        assert_eq!(state, AssocState::Associated);

        let items = vec![
            PointSpec {
                field: "a".into(),
                addr: address::parse("3:1-0:1.8.0*255:2").unwrap(),
                kind: ValueKind::U32,
            },
            PointSpec {
                field: "b".into(),
                addr: address::parse("3:1-0:2.8.0*255:2").unwrap(),
                kind: ValueKind::U32,
            },
        ];
        let got = link.read_values(&items, cfg.io_timeout()).await.unwrap();
        assert_eq!(got.len(), 2, "GBT 两块必须被续传重组为 2 项，实际 {got:?}");
        assert_eq!(got[0].1.as_ref().unwrap(), &SampleValue::UInt(7));
        assert_eq!(got[1].1.as_ref().unwrap(), &SampleValue::UInt(9));
        assert!(
            ack_seen.load(Ordering::SeqCst),
            "首块后插件必须回发 GBT ack（对齐库参考驱动）"
        );
    }

    #[test]
    fn registered_when_feature_enabled() {
        const WANT: &str = "dlmsClient";
        let names = crate::plugin::registry::source_names();
        assert!(
            names.contains(&WANT),
            "带 dlms feature 构建应注册 {WANT}，实际: {names:?}"
        );
    }
}
