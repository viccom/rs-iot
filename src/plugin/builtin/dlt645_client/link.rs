//! DL/T 645-2007 客户端链路：串口 / TCP 帧交换、超时与异常应答分类。

use super::address::{DataId, PointSpec};
use super::frame::{
    self, exception_control, follow_control, normal_control, Frame, FrameDecoder, CTL_READ,
    CTL_WRITE,
};
use super::{Dlt645Cfg, SerialParity, TransportKind};
use crate::types::SampleValue;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_serial::SerialPortBuilderExt;
use tokio_util::sync::CancellationToken;

/// 统一串口/TCP 的异步字节流抽象。
pub(crate) trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncReadWrite for T {}

/// DL/T 645 交换错误分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Dlt645Error {
    /// 等待响应超时：会话失效，需重连；写后校验单独计超时。
    Timeout(String),
    /// I/O/EOF/帧协议错误：会话失效，需重连。
    Conn(String),
    /// 从站异常应答（ERR 错误信息字）：链路保留。
    Exception(u8),
    /// 业务失败（未知 DI、只读、解码失败等）：链路保留。
    Biz(String),
    /// 实例停机取消。
    Cancelled,
}

impl Dlt645Error {
    pub(crate) fn is_connection_loss(&self) -> bool {
        matches!(self, Self::Timeout(_) | Self::Conn(_))
    }

    pub(crate) fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout(_))
    }

    pub(crate) fn is_exception(&self) -> bool {
        matches!(self, Self::Exception(_))
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
}

impl std::fmt::Display for Dlt645Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout(reason) | Self::Conn(reason) | Self::Biz(reason) => f.write_str(reason),
            Self::Exception(code) => write!(
                f,
                "DL/T 645 异常应答 ERR=0x{code:02X}（{}）",
                frame::error_text(*code)
            ),
            Self::Cancelled => f.write_str("DL/T 645 交换已取消"),
        }
    }
}

impl std::error::Error for Dlt645Error {}

/// 一条 DL/T 645 链路（单请求串行、单响应）。
pub(crate) struct Dlt645Link {
    /// 包了 `TraceIo` 的链路（具体类型而非 trait 对象：写帧要调 `write_all_redacted`）。
    io: crate::io_trace::TraceIo<Box<dyn AsyncReadWrite>>,
    addr: frame::MeterAddr,
    preamble: bool,
    decoder: FrameDecoder,
}

impl Dlt645Link {
    /// 建立 TCP 或串口链路（645 无应用层连接握手，打开即可发请求）。
    pub(crate) async fn connect(
        cfg: &Dlt645Cfg,
        cancel: &CancellationToken,
        inst_id: &str,
        trace_registry: &crate::io_trace::TraceRegistry,
    ) -> Result<Self, String> {
        let timeout = cfg.io_timeout();
        // 报文 trace（§4.12）：645 是自持 socket 的裸报文协议，TCP/串口两条面都包
        // TraceIo（trace 关闭时几乎零成本）。
        let traced = |io: Box<dyn AsyncReadWrite>| {
            crate::io_trace::TraceIo::new(io, inst_id.to_string(), trace_registry.clone())
        };
        let io: crate::io_trace::TraceIo<Box<dyn AsyncReadWrite>> = match cfg.transport {
            TransportKind::Tcp => {
                let target = format!("{}:{}", cfg.host, cfg.port);
                let stream = tokio::select! {
                    _ = cancel.cancelled() => return Err("DL/T 645 连接已取消".to_string()),
                    res = tokio::time::timeout(timeout, TcpStream::connect((cfg.host.as_str(), cfg.port))) => {
                        match res {
                            Ok(Ok(stream)) => stream,
                            Ok(Err(e)) => return Err(format!("DL/T 645 连接 {target} 失败: {e}")),
                            Err(_) => return Err(format!("DL/T 645 连接 {target} 超时（{timeout:?}）")),
                        }
                    }
                };
                stream
                    .set_nodelay(true)
                    .map_err(|e| format!("DL/T 645 设置 TCP_NODELAY 失败: {e}"))?;
                traced(Box::new(stream))
            }
            TransportKind::Serial => {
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
                    .map_err(|e| format!("打开 DL/T 645 串口 {} 失败: {e}", cfg.serial))?;
                traced(Box::new(stream))
            }
        };
        Ok(Self {
            io,
            addr: cfg.station,
            preamble: cfg.preamble,
            decoder: FrameDecoder::default(),
        })
    }

    /// 读一个 DI（请求控制码 0x11），返回解码后的点位值。
    pub(crate) async fn read_point(
        &mut self,
        spec: &PointSpec,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<SampleValue, Dlt645Error> {
        let frame = self
            .exchange(CTL_READ, &spec.di.wire(), None, timeout, cancel)
            .await?;
        if frame.control == follow_control(CTL_READ) {
            return Err(Dlt645Error::Biz(
                "收到 DL/T 645 后续数据帧（B1H），首版仅支持单数据项，请拆分 DI 读取".to_string(),
            ));
        }
        if frame.data.len() < 4 {
            return Err(Dlt645Error::Conn(format!(
                "DL/T 645 读响应数据域 {} 字节，短于 4 字节 DI",
                frame.data.len()
            )));
        }
        let resp_di =
            DataId::from_wire([frame.data[0], frame.data[1], frame.data[2], frame.data[3]]);
        if resp_di != spec.di {
            return Err(Dlt645Error::Conn(format!(
                "DL/T 645 响应 DI {resp_di} 与请求 {} 不符",
                spec.di
            )));
        }
        spec.decode(&frame.data[4..])
            .map_err(|e| Dlt645Error::Biz(format!("DI {} 解码失败: {e}", spec.di)))
    }

    /// 写一个 DI（请求控制码 0x14）；写请求只发一次，不自动重放。
    pub(crate) async fn write_point(
        &mut self,
        spec: &PointSpec,
        payload: &[u8],
        password: [u8; 4],
        operator: [u8; 4],
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), Dlt645Error> {
        let mut data = Vec::with_capacity(12 + payload.len());
        data.extend_from_slice(&spec.di.wire());
        data.extend_from_slice(&password);
        data.extend_from_slice(&operator);
        data.extend_from_slice(payload);
        // 报文 trace 脱敏（§4.12）：数据域布局 = DI(4) + 密码(4) + 操作者码(4) + 数据。
        // 真实帧照发；进 ring buffer / SSE 的 TX dump 用密码/操作者码置 0 的副本。
        let mut redacted = data.clone();
        if redacted.len() >= 12 {
            redacted[4..12].fill(0);
        }
        let frame = self
            .exchange(CTL_WRITE, &data, Some(&redacted), timeout, cancel)
            .await?;
        if !frame.data.is_empty() {
            return Err(Dlt645Error::Conn(format!(
                "DL/T 645 写正常应答数据域应为空，实际 {} 字节",
                frame.data.len()
            )));
        }
        Ok(())
    }

    async fn exchange(
        &mut self,
        request_control: u8,
        data: &[u8],
        redacted_data: Option<&[u8]>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Frame, Dlt645Error> {
        let req = frame::encode(self.addr, request_control, data, self.preamble)
            .map_err(|e| Dlt645Error::Conn(format!("构造 DL/T 645 请求失败: {e}")))?;
        // 带凭据的帧（写）：TX dump 用脱敏副本编码出的帧（长度与真实帧一致）。
        let redacted_req = match redacted_data {
            Some(d) => Some(
                frame::encode(self.addr, request_control, d, self.preamble)
                    .map_err(|e| Dlt645Error::Conn(format!("构造 DL/T 645 脱敏帧失败: {e}")))?,
            ),
            None => None,
        };
        self.decoder.clear();
        let deadline = tokio::time::Instant::now() + timeout;

        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return Err(Dlt645Error::Timeout(format!(
                "DL/T 645 请求超时（{timeout:?}）"
            )));
        }
        let write = async {
            match redacted_req.as_deref() {
                Some(red) => self.io.write_all_redacted(&req, red).await?,
                None => self.io.write_all(&req).await?,
            }
            self.io.flush().await?;
            Ok::<(), std::io::Error>(())
        };
        let write_res = tokio::select! {
            _ = cancel.cancelled() => return Err(Dlt645Error::Cancelled),
            res = tokio::time::timeout(left, write) => res,
        };
        match write_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(Dlt645Error::Conn(format!("DL/T 645 发送失败: {e}"))),
            Err(_) => {
                return Err(Dlt645Error::Timeout(format!(
                    "DL/T 645 写入超时（{timeout:?}）"
                )))
            }
        }

        loop {
            while let Some(frame) = self.decoder.next_frame() {
                if frame.addr != self.addr {
                    continue;
                }
                if frame.control == exception_control(request_control) {
                    if frame.data.len() != 1 {
                        return Err(Dlt645Error::Conn(format!(
                            "DL/T 645 异常应答数据域应为 1 字节，实际 {} 字节",
                            frame.data.len()
                        )));
                    }
                    return Err(Dlt645Error::Exception(frame.data[0]));
                }
                if frame.control == normal_control(request_control)
                    || (request_control == CTL_READ && frame.control == follow_control(CTL_READ))
                {
                    return Ok(frame);
                }
            }

            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return Err(Dlt645Error::Timeout(format!(
                    "DL/T 645 响应超时（{timeout:?}）"
                )));
            }
            let mut buf = [0u8; 512];
            let read_res = tokio::select! {
                _ = cancel.cancelled() => return Err(Dlt645Error::Cancelled),
                res = tokio::time::timeout(left, self.io.read(&mut buf)) => res,
            };
            match read_res {
                Ok(Ok(0)) => return Err(Dlt645Error::Conn("DL/T 645 链路 EOF".to_string())),
                Ok(Ok(n)) => self.decoder.feed(&buf[..n]),
                Ok(Err(e)) => return Err(Dlt645Error::Conn(format!("DL/T 645 读取失败: {e}"))),
                Err(_) => {
                    return Err(Dlt645Error::Timeout(format!(
                        "DL/T 645 响应超时（{timeout:?}）"
                    )))
                }
            }
        }
    }
}
