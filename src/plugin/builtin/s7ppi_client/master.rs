//! S7-200 PPI 主站会话：`SD2 请求 → E5 确认 → SD1 轮询 → SD2 响应`。
//!
//! 协议时序与 python-snap7 / rs-snap7 两套参考客户端一致：
//! 1. 主站发 SD2 请求（控制字节 `0x6C`），等待从站回 `E5`；
//! 2. 主站发 SD1 轮询（`0x5C`），从站回 SD2 响应（控制字节 `0x08`）；
//! 3. 若轮询后又收到 `E5`，切换 FCB（`0x5C` ↔ `0x7C`）重发轮询（最多 `retries*2` 次）。
//!
//! 重试纪律：只有幂等请求（Setup/Read）在未收到 `E5` 时才重发 SD2；写请求只发一次
//! （`replay_safe=false`），超时/断链返回错误并置会话失效——宁可报“结果未知”也不重复写。
//!
//! 传输层错误（超时、EOF、坏帧、关联号不符、响应超 PDU）一律标记会话失效，由插件
//! 下一拍重新开链路并重新 `SetupCommunication`；条目级返回码与头级 S7 错误不拆连接。

use super::pdu::{self, PduResponse, ReplyError, Spec};
use super::ppi::{self, Frame, Take};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

/// 传输抽象：串口（tokio-serial）或 `tcp://` 串口服务器。
pub(crate) trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncReadWrite for T {}

/// 主站会话配置。
#[derive(Debug, Clone, Copy)]
pub(crate) struct MasterConfig {
    /// 从站站号（S7-200 出厂默认 2）。
    pub(crate) station: u8,
    /// 本地主站站号（与从站不同）。
    pub(crate) local_station: u8,
    /// 单帧等待超时。
    pub(crate) timeout: Duration,
    /// 幂等请求重试次数（1..=8）。
    pub(crate) retries: u8,
    /// 提议的 S7 PDU 长度（128..=240）。
    pub(crate) max_pdu: u16,
}

/// 主站会话错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MasterError {
    /// 传输/协议错误（EOF、坏帧、关联号不符、PDU 超限等）——会话失效，需重连。
    Transport(String),
    /// 等待从站确认/响应或写入超时——会话失效，需重连；写后校验据此单独计数。
    Timeout(String),
    /// S7 头级错误（`error_class`/`error_code` 非零）——设备拒绝，连接仍可用。
    Header {
        /// 错误类。
        class: u8,
        /// 错误码。
        code: u8,
    },
    /// S7 条目级返回码非 `0xFF`（如地址越界/未映射）——该点坏值，连接仍可用。
    Item(u8),
    /// 本地构造请求失败（配置/规格非法）——连接仍可用。
    Invalid(String),
}

impl MasterError {
    /// 是否属于传输/协议失效（调用方应丢弃会话重连）。
    pub(crate) fn is_connection_loss(&self) -> bool {
        matches!(self, Self::Transport(_) | Self::Timeout(_))
    }
}

impl std::fmt::Display for MasterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(reason) => write!(f, "{reason}"),
            Self::Timeout(reason) => write!(f, "{reason}"),
            Self::Header { class, code } => {
                let class_name = match *class {
                    pdu::ERR_CLASS_PROTOCOL => "protocol",
                    pdu::ERR_CLASS_APPLICATION => "application",
                    _ => "unknown",
                };
                write!(
                    f,
                    "S7 头级错误 class={class:#04x}({class_name}) code={code:#04x}"
                )
            }
            Self::Item(code) => write!(f, "S7 条目返回码 {code:#04x}"),
            Self::Invalid(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for MasterError {}

/// S7-200 PPI 主站会话（单链路串行 I/O）。
pub(crate) struct S7PpiMaster<T> {
    io: T,
    cfg: MasterConfig,
    reference: u16,
    pdu: u16,
    rx: Vec<u8>,
    connected: bool,
}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> S7PpiMaster<T> {
    /// 在已打开的传输上构造会话（尚未协商 PDU，须先 [`Self::setup`]）。
    pub(crate) fn new(io: T, cfg: MasterConfig) -> Self {
        Self {
            io,
            cfg,
            reference: 1,
            pdu: cfg.max_pdu,
            rx: Vec::with_capacity(512),
            connected: true,
        }
    }

    /// 协商 PDU 长度（`SetupCommunication`），返回从站授予的 PDU 字节数。
    pub(crate) async fn setup(&mut self) -> Result<u16, MasterError> {
        let reference = self.next_reference();
        let request =
            pdu::setup_request(reference, self.cfg.max_pdu).map_err(MasterError::Invalid)?;
        let reply = self.exchange(reference, &request, true).await?;
        let pdu = pdu::parse_setup(&reply, self.cfg.max_pdu)
            .map_err(|reason| self.fail(MasterError::Transport(reason)))?;
        self.pdu = pdu;
        Ok(pdu)
    }

    /// 单 item 读（幂等，失败可重试）。
    pub(crate) async fn read(&mut self, spec: Spec) -> Result<Vec<u8>, MasterError> {
        let reference = self.next_reference();
        let request = pdu::read_request(reference, spec).map_err(MasterError::Invalid)?;
        let reply = self.exchange(reference, &request, true).await?;
        pdu::parse_read(&reply, spec).map_err(|e| self.map_reply_error(e))
    }

    /// 单 item 写（**不重试**：SD2 只发一次，避免 ACK 丢失导致重复写）。
    pub(crate) async fn write(&mut self, spec: Spec, payload: &[u8]) -> Result<(), MasterError> {
        let reference = self.next_reference();
        let request = pdu::write_request(reference, spec, payload).map_err(MasterError::Invalid)?;
        let reply = self.exchange(reference, &request, false).await?;
        pdu::parse_write(&reply).map_err(|e| self.map_reply_error(e))
    }

    /// 当前协商 PDU 长度。
    #[cfg(test)]
    pub(crate) fn pdu_length(&self) -> u16 {
        self.pdu
    }

    fn next_reference(&mut self) -> u16 {
        let reference = self.reference;
        self.reference = self.reference.wrapping_add(1);
        reference
    }

    fn fail(&mut self, err: MasterError) -> MasterError {
        self.connected = false;
        err
    }

    fn map_reply_error(&mut self, err: ReplyError) -> MasterError {
        match err {
            ReplyError::Protocol(reason) => self.fail(MasterError::Transport(reason)),
            ReplyError::Item(code) => MasterError::Item(code),
        }
    }

    /// 一次完整请求/确认/轮询/响应交换。
    async fn exchange(
        &mut self,
        reference: u16,
        pdu: &[u8],
        replay_safe: bool,
    ) -> Result<PduResponse, MasterError> {
        if !self.connected {
            return Err(MasterError::Transport("PPI 会话已失效，需重连".to_string()));
        }
        // 清掉上一次超时可能残留的旧响应/半帧，避免关联号错配或把旧帧当新响应。
        self.rx.clear();
        let request = ppi::encode(
            ppi::SD2,
            self.cfg.station,
            self.cfg.local_station,
            ppi::CTL_REQUEST,
            pdu,
        )
        .map_err(|e| MasterError::Invalid(format!("构造 PPI 请求帧失败: {e}")))?;
        let attempts = if replay_safe {
            u32::from(self.cfg.retries.max(1))
        } else {
            1
        };
        let overall = Instant::now() + self.cfg.timeout * (attempts + 2);

        let mut acknowledged = false;
        for attempt in 0..attempts {
            // 每次重试前清掉上一轮残留的半帧/迟到字节，避免误当本轮响应。
            self.rx.clear();
            let write_deadline = (Instant::now() + self.cfg.timeout).min(overall);
            if let Err(e) = self.write_all(&request, write_deadline).await {
                return Err(self.fail(e));
            }
            let read_deadline = (Instant::now() + self.cfg.timeout).min(overall);
            match self.read_frame(read_deadline).await {
                Ok(Frame::Ack) => {
                    acknowledged = true;
                    break;
                }
                Ok(_) => {
                    return Err(self.fail(MasterError::Transport(
                        "PPI 请求后未收到 E5 确认".to_string(),
                    )));
                }
                Err(e) if attempt + 1 < attempts => {
                    let _ = e;
                }
                Err(e) => return Err(self.fail(e)),
            }
        }
        if !acknowledged {
            return Err(self.fail(MasterError::Timeout("PPI 请求未被确认（超时）".to_string())));
        }

        let mut control = ppi::CTL_POLL;
        self.send_poll(control, overall).await?;
        let poll_reads = u32::from(self.cfg.retries.max(1)) * 2;
        for _ in 0..poll_reads {
            let deadline = (Instant::now() + self.cfg.timeout).min(overall);
            match self.read_frame(deadline).await {
                Ok(Frame::Ack) => {
                    control = if control == ppi::CTL_POLL {
                        ppi::CTL_POLL_ALT
                    } else {
                        ppi::CTL_POLL
                    };
                    self.send_poll(control, overall).await?;
                }
                Ok(Frame::Data {
                    delimiter: ppi::SD2,
                    destination,
                    source,
                    payload,
                    ..
                }) if destination == self.cfg.local_station && source == self.cfg.station => {
                    if payload.len() > usize::from(self.pdu) {
                        return Err(self.fail(MasterError::Transport(format!(
                            "PPI 响应 {} 字节超过协商 PDU {} 字节",
                            payload.len(),
                            self.pdu
                        ))));
                    }
                    let response = pdu::decode_response(&payload).map_err(|e| {
                        self.fail(MasterError::Transport(format!("S7 响应 PDU 解码失败: {e}")))
                    })?;
                    if response.reference != reference {
                        return Err(self.fail(MasterError::Transport(format!(
                            "S7 响应关联号 {} 与请求 {reference} 不符",
                            response.reference
                        ))));
                    }
                    if response.error_class != 0 || response.error_code != 0 {
                        return Err(MasterError::Header {
                            class: response.error_class,
                            code: response.error_code,
                        });
                    }
                    return Ok(response);
                }
                Ok(_) => {
                    return Err(self.fail(MasterError::Transport(
                        "PPI 响应帧地址或类型不符".to_string(),
                    )));
                }
                Err(e) => return Err(self.fail(e)),
            }
        }
        Err(self.fail(MasterError::Timeout(
            "PPI 轮询后未收到响应（超时）".to_string(),
        )))
    }

    async fn send_poll(&mut self, control: u8, overall: Instant) -> Result<(), MasterError> {
        let frame = ppi::encode_sd1(self.cfg.station, self.cfg.local_station, control)
            .map_err(|e| MasterError::Invalid(format!("构造 PPI 轮询帧失败: {e}")))?;
        let deadline = (Instant::now() + self.cfg.timeout).min(overall);
        match self.write_all(&frame, deadline).await {
            Ok(()) => Ok(()),
            Err(e) => Err(self.fail(e)),
        }
    }

    async fn write_all(&mut self, bytes: &[u8], deadline: Instant) -> Result<(), MasterError> {
        let io = &mut self.io;
        match tokio::time::timeout_at(deadline, async {
            io.write_all(bytes).await?;
            io.flush().await?;
            Ok::<(), std::io::Error>(())
        })
        .await
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(MasterError::Transport(format!("PPI 写入失败: {e}"))),
            Err(_) => Err(MasterError::Timeout("PPI 写入超时".to_string())),
        }
    }

    async fn read_frame(&mut self, deadline: Instant) -> Result<Frame, MasterError> {
        loop {
            match ppi::take_next_frame(&mut self.rx) {
                Take::Frame(frame) => return Ok(frame),
                Take::Resync => continue,
                Take::Incomplete => {
                    let mut chunk = [0u8; 256];
                    let n = match tokio::time::timeout_at(deadline, self.io.read(&mut chunk)).await
                    {
                        Ok(Ok(0)) => {
                            return Err(MasterError::Transport("PPI 链路 EOF".to_string()))
                        }
                        Ok(Ok(n)) => n,
                        Ok(Err(e)) => {
                            return Err(MasterError::Transport(format!("PPI 读取失败: {e}")))
                        }
                        Err(_) => return Err(MasterError::Timeout("PPI 响应超时".to_string())),
                    };
                    self.rx.extend_from_slice(&chunk[..n]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::builtin::s7ppi_client::pdu::{T_WORD, W_WORD};
    use tokio::io::AsyncWriteExt;

    fn cfg(timeout_ms: u64, retries: u8) -> MasterConfig {
        MasterConfig {
            station: 2,
            local_station: 0,
            timeout: Duration::from_millis(timeout_ms),
            retries,
            max_pdu: 240,
        }
    }

    fn ack_pdu(reference: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x32, 0x03, 0, 0];
        out.extend_from_slice(&reference.to_be_bytes());
        out.extend_from_slice(&(params.len() as u16).to_be_bytes());
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(params);
        out.extend_from_slice(data);
        out
    }

    /// 极简从站：读一个 SD2 请求 → 回 E5 → 等 SD1 轮询 → 回 SD2 响应。
    async fn serve_one(server: &mut tokio::io::DuplexStream, responder: impl Fn(&[u8]) -> Vec<u8>) {
        let mut buf = Vec::new();
        let payload = loop {
            let mut chunk = [0u8; 256];
            let n = server.read(&mut chunk).await.unwrap();
            assert!(n > 0, "client closed");
            buf.extend_from_slice(&chunk[..n]);
            if let Take::Frame(Frame::Data { payload, .. }) = ppi::take_next_frame(&mut buf) {
                break payload;
            }
        };
        let response = responder(&payload);
        server.write_all(&[ppi::SC]).await.unwrap();
        // 读 SD1 轮询帧。
        loop {
            if let Take::Frame(Frame::Data {
                delimiter: ppi::SD1,
                ..
            }) = ppi::take_next_frame(&mut buf)
            {
                break;
            }
            let mut chunk = [0u8; 64];
            let n = server.read(&mut chunk).await.unwrap();
            buf.extend_from_slice(&chunk[..n]);
        }
        let frame = ppi::encode(ppi::SD2, 0, 2, 0x08, &response).unwrap();
        server.write_all(&frame).await.unwrap();
    }

    #[tokio::test]
    async fn setup_and_read_round_trip_over_duplex() {
        let (client, mut server) = tokio::io::duplex(4096);
        let task = tokio::spawn(async move {
            serve_one(&mut server, |_| {
                ack_pdu(1, &[pdu::FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0], &[])
            })
            .await;
            serve_one(&mut server, |_| {
                ack_pdu(
                    2,
                    &[pdu::FN_READ, 1],
                    &[0xFF, T_WORD, 0x00, 0x10, 0xBE, 0x00],
                )
            })
            .await;
        });
        let mut master = S7PpiMaster::new(client, cfg(500, 3));
        assert_eq!(master.setup().await.unwrap(), 240);
        assert_eq!(master.pdu_length(), 240);
        let spec = Spec {
            transport: W_WORD,
            count: 1,
            db: 0,
            area: 0x06,
            address: 0,
        };
        assert_eq!(master.read(spec).await.unwrap(), vec![0xBE, 0x00]);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn write_is_never_replayed_when_ack_is_missing() {
        let (client, mut server) = tokio::io::duplex(4096);
        let task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut requests = 0u32;
            // 读 300ms：应只收到 1 个 SD2 写请求（写不重试）。
            let deadline = Instant::now() + Duration::from_millis(300);
            loop {
                let mut chunk = [0u8; 256];
                match tokio::time::timeout_at(deadline, server.read(&mut chunk)).await {
                    Ok(Ok(0)) | Err(_) => break,
                    Ok(Ok(n)) => {
                        buf.extend_from_slice(&chunk[..n]);
                        while let Take::Frame(Frame::Data {
                            delimiter: ppi::SD2,
                            ..
                        }) = ppi::take_next_frame(&mut buf)
                        {
                            requests += 1;
                        }
                    }
                    Ok(Err(_)) => break,
                }
            }
            requests
        });
        let mut master = S7PpiMaster::new(client, cfg(80, 3));
        let spec = Spec {
            transport: W_WORD,
            count: 1,
            db: 0,
            area: 0x07,
            address: 0,
        };
        let err = master.write(spec, &[0x12, 0x34]).await.unwrap_err();
        assert!(err.is_connection_loss(), "无 E5 应视为传输失效: {err}");
        assert_eq!(task.await.unwrap(), 1, "写请求只允许发一次");
    }
}
