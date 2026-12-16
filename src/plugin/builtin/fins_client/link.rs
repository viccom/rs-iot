//! FINS/TCP 分帧与值映射。
//!
//! 帧结构（simulator `src/fins/server.rs` 对码）：`"FINS"` + 长度(u32 BE，含
//! command+error 8 字节) + command(u32 BE) + error(u32 BE) + body。TCP 连接先
//! 用 command 0 握手（body = 客户端 node），取回对端 node。

use super::address::Kind;
use crate::types::SampleValue;
use std::collections::VecDeque;
use std::fmt;

/// 节点地址握手请求 command。
pub(crate) const CMD_NODE_ADDRESS: u32 = 0x0000;
/// 节点地址握手响应 command。
pub(crate) const CMD_NODE_ADDRESS_RESPONSE: u32 = 0x0001;
/// 数据帧 command（请求/响应同值）。
pub(crate) const CMD_DATA: u32 = 0x0002;
/// 单帧上限（与 simulator `MAX_TCP_FRAME` 一致）：长度字段对端可控，必须先设界。
pub(crate) const MAX_FRAME: usize = 1 << 20;

/// 编码一个 FINS/TCP 帧（error=0）。
#[must_use]
pub(crate) fn tcp_frame(command: u32, body: &[u8]) -> Vec<u8> {
    let length = (8 + body.len()) as u32;
    let mut out = Vec::with_capacity(8 + length as usize);
    out.extend_from_slice(b"FINS");
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&command.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// 一个已解析的 FINS/TCP 帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TcpFrame {
    pub(crate) command: u32,
    pub(crate) error: u32,
    pub(crate) body: Vec<u8>,
}

/// 分帧错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    BadMagic,
    BadLength(u32),
    BufferOverflow,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => f.write_str("FINS/TCP 帧 magic 非 'FINS'"),
            Self::BadLength(n) => write!(f, "FINS/TCP 长度非法: {n}"),
            Self::BufferOverflow => f.write_str("FINS/TCP 接收缓冲超限"),
        }
    }
}

impl std::error::Error for LinkError {}

/// 增量分帧器：半帧等待、粘包排队、超长长度立即拒绝。
#[derive(Debug, Default)]
pub(crate) struct TcpDecoder {
    buf: Vec<u8>,
    frames: VecDeque<TcpFrame>,
}

impl TcpDecoder {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 追加一段字节，返回最早完成的一帧；后续帧用 [`Self::pop`] 取。
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<Option<TcpFrame>, LinkError> {
        self.buf.extend_from_slice(bytes);
        loop {
            if self.buf.len() < 8 {
                break;
            }
            if &self.buf[..4] != b"FINS" {
                return Err(LinkError::BadMagic);
            }
            let length = u32::from_be_bytes(self.buf[4..8].try_into().expect("8 字节已就绪"));
            let len = length as usize;
            if !(8..=MAX_FRAME).contains(&len) {
                return Err(LinkError::BadLength(length));
            }
            let total = 8 + len;
            if self.buf.len() < total {
                break;
            }
            let command = u32::from_be_bytes(self.buf[8..12].try_into().expect("整帧已就绪"));
            let error = u32::from_be_bytes(self.buf[12..16].try_into().expect("整帧已就绪"));
            let body = self.buf[16..total].to_vec();
            self.buf.drain(..total);
            self.frames.push_back(TcpFrame {
                command,
                error,
                body,
            });
        }
        if self.buf.len() > MAX_FRAME + 16 {
            return Err(LinkError::BufferOverflow);
        }
        Ok(self.frames.pop_front())
    }

    pub(crate) fn pop(&mut self) -> Option<TcpFrame> {
        self.frames.pop_front()
    }
}

/// 双字字序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum WordOrder {
    /// 低字在前（FINS/simulator 缺省）。
    #[default]
    LowHigh,
    /// 高字在前。
    HighLow,
}

impl WordOrder {
    /// 配置档：`low_high`（缺省）/ `high_low`。
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low_high" | "low-high" => Some(Self::LowHigh),
            "high_low" | "high-low" => Some(Self::HighLow),
            _ => None,
        }
    }
}

/// 响应错误分类：`Conn` 拆链路重连；`Biz` 是对端明确拒绝（链路保留）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RespErr {
    Conn(String),
    Biz(String),
}

impl RespErr {
    pub(crate) fn msg(self) -> String {
        match self {
            Self::Conn(m) | Self::Biz(m) => m,
        }
    }

    /// 是否为请求超时（`transact` 的超时分支包进 `Conn` 文本；T2.5 超时分类用）。
    pub(crate) fn is_timeout(&self) -> bool {
        matches!(self, Self::Conn(m) if m.contains("超时"))
    }
}

/// 解析并校验 FINS 响应：SID 必须配对（防串包），end code 非 0 归业务失败。
pub(crate) fn parse_response(
    bytes: &[u8],
    expected_sid: u8,
) -> Result<omron_fins::FinsResponse, RespErr> {
    let resp = omron_fins::FinsResponse::from_bytes(bytes)
        .map_err(|e| RespErr::Conn(format!("FINS 响应解析失败: {e}")))?;
    resp.check_sid(expected_sid)
        .map_err(|e| RespErr::Conn(format!("FINS SID 配对失败（丢弃本次响应，防串数据）: {e}")))?;
    resp.check_error().map_err(|e| match e {
        omron_fins::FinsError::PlcError {
            main_code,
            sub_code,
        } => RespErr::Biz(format!(
            "PLC 拒绝（end code {main_code:02X}:{sub_code:02X}）: {e}"
        )),
        other => RespErr::Conn(format!("FINS 响应错误: {other}")),
    })?;
    Ok(resp)
}

/// 原始字 → `SampleValue`（双字按 `order` 合成；位点不走本函数）。
pub(crate) fn words_to_value(
    words: &[u16],
    kind: Kind,
    order: WordOrder,
) -> Result<SampleValue, String> {
    match kind {
        Kind::Bit => Err("位点不走双字映射（布尔用 read_bit 路径）".to_string()),
        Kind::U16 => Ok(SampleValue::UInt(u64::from(one(words)?))),
        Kind::I16 => Ok(SampleValue::Int(i64::from(one(words)? as i16))),
        Kind::U32 => Ok(SampleValue::UInt(u64::from(pair(words, order)?))),
        Kind::I32 => Ok(SampleValue::Int(i64::from(pair(words, order)? as i32))),
        Kind::F32 => Ok(SampleValue::Float(f64::from(f32::from_bits(pair(
            words, order,
        )?)))),
    }
}

fn one(words: &[u16]) -> Result<u16, String> {
    words
        .first()
        .copied()
        .ok_or_else(|| "FINS 响应字数据为空".to_string())
}

/// 两字按字序合成 u32：`LowHigh` = 低字在前（`[low, high]`）。
fn pair(words: &[u16], order: WordOrder) -> Result<u32, String> {
    let a = words
        .first()
        .copied()
        .ok_or_else(|| "FINS 响应缺少第 1 个字".to_string())?;
    let b = words
        .get(1)
        .copied()
        .ok_or_else(|| "FINS 响应缺少第 2 个字".to_string())?;
    Ok(match order {
        WordOrder::LowHigh => u32::from(a) | (u32::from(b) << 16),
        WordOrder::HighLow => u32::from(b) | (u32::from(a) << 16),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_codec_roundtrip() {
        let f = tcp_frame(CMD_DATA, &[0x80, 0x00, 0x02]);
        assert_eq!(&f[..4], b"FINS");
        assert_eq!(
            u32::from_be_bytes(f[4..8].try_into().unwrap()),
            8 + 3,
            "长度字段 = command+error(8) + body"
        );
        assert_eq!(u32::from_be_bytes(f[8..12].try_into().unwrap()), CMD_DATA);
        assert_eq!(
            u32::from_be_bytes(f[12..16].try_into().unwrap()),
            0,
            "error 必须为 0"
        );
    }

    #[test]
    fn tcp_decoder_handles_partial_frame() {
        let mut d = TcpDecoder::new();
        let f = tcp_frame(CMD_DATA, &[1, 2, 3, 4]);
        assert!(d.push(&f[..5]).unwrap().is_none(), "半帧不出包");
        let frame = d.push(&f[5..]).unwrap().expect("补齐后应出包");
        assert_eq!(frame.body, vec![1, 2, 3, 4]);
        assert_eq!(frame.command, CMD_DATA);
    }

    #[test]
    fn tcp_decoder_handles_coalesced_frames() {
        let mut d = TcpDecoder::new();
        let mut buf = tcp_frame(CMD_DATA, &[1]);
        buf.extend(tcp_frame(CMD_DATA, &[2]));
        let first = d.push(&buf).unwrap().expect("第一帧");
        assert_eq!(first.body, vec![1]);
        assert_eq!(d.pop().expect("第二帧").body, vec![2]);
        assert!(d.pop().is_none());
    }

    #[test]
    fn tcp_decoder_rejects_oversized_length() {
        let mut d = TcpDecoder::new();
        let mut f = b"FINS".to_vec();
        f.extend(0xFFFF_FFFFu32.to_be_bytes());
        assert!(d.push(&f).is_err(), "对端可控长度不得预分配");
    }

    #[test]
    fn tcp_decoder_rejects_bad_magic() {
        let mut d = TcpDecoder::new();
        let mut f = b"NOPE".to_vec();
        f.extend(8u32.to_be_bytes());
        assert_eq!(d.push(&f), Err(LinkError::BadMagic));
    }

    #[test]
    fn words_to_value_word_order() {
        assert_eq!(
            words_to_value(&[0x1234, 0x5678], Kind::U32, WordOrder::LowHigh).unwrap(),
            SampleValue::UInt(0x5678_1234)
        );
        assert_eq!(
            words_to_value(&[0x1234, 0x5678], Kind::U32, WordOrder::HighLow).unwrap(),
            SampleValue::UInt(0x1234_5678)
        );
        assert_eq!(
            words_to_value(&[0x0000, 0x3FC0], Kind::F32, WordOrder::LowHigh).unwrap(),
            SampleValue::Float(1.5)
        );
        assert_eq!(
            words_to_value(&[0xFFFF], Kind::I16, WordOrder::LowHigh).unwrap(),
            SampleValue::Int(-1)
        );
        assert_eq!(
            words_to_value(&[0x1234], Kind::U16, WordOrder::LowHigh).unwrap(),
            SampleValue::UInt(0x1234)
        );
        assert!(words_to_value(&[1], Kind::U32, WordOrder::LowHigh).is_err());
        assert!(words_to_value(&[1], Kind::Bit, WordOrder::LowHigh).is_err());
    }

    fn response_bytes(sid: u8, main: u8, sub: u8, data: &[u8]) -> Vec<u8> {
        let mut b = vec![
            0xC0, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x0A, 0x00, sid, // header
            0x01, 0x01, // MRC/SRC
            main, sub, // end code
        ];
        b.extend_from_slice(data);
        b
    }

    #[test]
    fn parse_response_rejects_wrong_sid() {
        let bytes = response_bytes(0x02, 0, 0, &[0x12, 0x34]);
        match parse_response(&bytes, 0x01) {
            Err(RespErr::Conn(msg)) => assert!(
                msg.contains("SID mismatch") && msg.contains("expected 0x01"),
                "错 sid 必须判连接类失败（防串数据）: {msg}"
            ),
            other => panic!("错 sid 应判失败，实际 {other:?}"),
        }
        assert!(parse_response(&bytes, 0x02).is_ok());
    }

    #[test]
    fn parse_response_maps_end_code_to_business_error() {
        let bytes = response_bytes(0x01, 0x11, 0x03, &[]);
        let err = parse_response(&bytes, 0x01).unwrap_err();
        match err {
            RespErr::Biz(msg) => assert!(msg.contains("11:03"), "错误文本应含 11:03: {msg}"),
            other => panic!("end code 应为业务失败，实际 {other:?}"),
        }
    }

    #[test]
    fn word_order_parse_labels() {
        assert_eq!(WordOrder::parse("low_high"), Some(WordOrder::LowHigh));
        assert_eq!(WordOrder::parse("HIGH-LOW"), Some(WordOrder::HighLow));
        assert_eq!(WordOrder::parse("nope"), None);
    }
}
