//! PPI（Point-to-Point Interface）链路层帧编解码，S7-200 RS-485 串口用。
//!
//! 与 simulator-v2 的 `s7ppi::ppi` 同源（clean-room 实现，只依据协议帧布局，
//! 不复制第三方代码）；帧布局与校验规则：
//! - `SC` `E5`：单字节确认。主站发 SD2 请求后，从站先回它，再等主站轮询取回复。
//! - `SD1` `10 DA SA FCTL CS 16`：6 字节、无载荷；主站用它轮询从站缓存的回复。
//! - `SD2` `68 L L 68 DA SA FCTL [payload…] CS 16`：变长。`L` 写两遍且必须一致，
//!   计 `DA + SA + FCTL + payload`，故 `L = 3 + payload.len()`、整帧 `L + 6` 字节。
//! - `SD3` `A2 DA SA FCTL <8 字节服务> CS 16`：14 字节令牌/DL-MA 服务帧，本插件
//!   只解码（用于从接收缓冲中整帧丢弃），不生成也不应答。
//!
//! 两种寻址帧的校验和都是 **DA 到载荷末字节的模 256 算术和**（不是 XOR），
//! 起始符与长度字节不参与。

/// 6 字节轮询帧（SD1）起始符。
pub(crate) const SD1: u8 = 0x10;
/// 变长帧（SD2）起始符。
pub(crate) const SD2: u8 = 0x68;
/// 14 字节服务帧（SD3）起始符；只解码。
pub(crate) const SD3: u8 = 0xA2;
/// SD3 的寻址段固定长度：`DA + SA + FCTL` 加 8 个服务字节。
pub(crate) const SD3_ADDRESSED: usize = 11;
/// SD3 整帧长度。
pub(crate) const SD3_LEN: usize = SD3_ADDRESSED + 3;
/// 单字节确认（SC）。
pub(crate) const SC: u8 = 0xE5;
/// 所有寻址帧的结束符。
pub(crate) const END: u8 = 0x16;
/// `L` 计 `DA + SA + FCTL + payload`，故最小 SD2 的 `L` 为 3。
pub(crate) const SD2_OVERHEAD: usize = 3;
/// 单字节长度字段能表示的最大 `L`。
pub(crate) const MAX_L: usize = 252;
/// SD2 载荷最大字节数。
pub(crate) const MAX_SD2_PAYLOAD: usize = MAX_L - SD2_OVERHEAD;
/// 最大合法站号；127 为保留/广播地址。
pub(crate) const MAX_STATION: u8 = 126;

/// 主站 SD2 请求帧的控制字节。
pub(crate) const CTL_REQUEST: u8 = 0x6C;
/// 主站第一次 SD1 轮询（FCB=0）。
pub(crate) const CTL_POLL: u8 = 0x5C;
/// 主站重复 SD1 轮询（FCB=1）。
pub(crate) const CTL_POLL_ALT: u8 = 0x7C;
/// 解码后的 PPI 帧，或单字节确认。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Frame {
    /// 裸 `E5` 确认。
    Ack,
    /// 寻址的 SD1/SD2/SD3 帧；SD1 的 `payload` 为空。
    Data {
        /// 起始符（[`SD1`] / [`SD2`] / [`SD3`]）。
        delimiter: u8,
        /// 目的站（DA）。
        destination: u8,
        /// 源站（SA）。
        source: u8,
        /// 帧控制字节（FCTL）。
        control: u8,
        /// 寻址载荷；SD1 为空。
        payload: Vec<u8>,
    },
}

/// PPI 编解码错误（线级缺陷，调用方据此重同步而非编造协议错误码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PpiError {
    /// 字节数不足帧形状要求。
    TooShort,
    /// 起始字节不是 SD1/SD2/SD3/SC。
    BadStart(u8),
    /// SD2 两处长度字节不一致。
    LengthMismatch(u8, u8),
    /// 长度字节超出合法范围。
    BadLen(u8),
    /// SD2 第二个起始字节不是 `68`。
    BadSecondStart(u8),
    /// 结束字节不是 `16`。
    BadEnd(u8),
    /// 模 256 算术和校验失败。
    Checksum {
        /// 按帧内容算出的校验和。
        computed: u8,
        /// 帧上携带的校验和。
        found: u8,
    },
    /// DA 或 SA 超过 [`MAX_STATION`]。
    BadStation(u8),
    /// 载荷超出帧形状上限。
    TooLong(usize),
}

impl std::fmt::Display for PpiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooShort => write!(f, "frame shorter than its delimiter requires"),
            Self::BadStart(b) => write!(f, "unknown start delimiter {b:#04x}"),
            Self::LengthMismatch(a, b) => write!(f, "length bytes disagree ({a} != {b})"),
            Self::BadLen(l) => write!(f, "length {l} outside the legal range"),
            Self::BadSecondStart(b) => write!(f, "second start byte is {b:#04x}"),
            Self::BadEnd(b) => write!(f, "end delimiter is {b:#04x}, expected 0x16"),
            Self::Checksum { computed, found } => {
                write!(f, "checksum on wire {found:#04x}, computed {computed:#04x}")
            }
            Self::BadStation(s) => write!(f, "station {s} exceeds {MAX_STATION}"),
            Self::TooLong(n) => write!(f, "payload of {n} bytes does not fit the frame"),
        }
    }
}

impl std::error::Error for PpiError {}

/// 寻址字节（DA 到载荷末字节）的模 256 算术和。
#[must_use]
pub(crate) fn checksum(addressed: &[u8]) -> u8 {
    addressed
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
}

/// 构造一个寻址帧：`destination`、`source`、`control`、`payload` 后附校验和与结束符。
///
/// # Errors
/// 站号超限返回 [`PpiError::BadStation`]；SD2 载荷超过 [`MAX_SD2_PAYLOAD`] 或 SD1
/// 带载荷返回 [`PpiError::TooLong`]；未知起始符返回 [`PpiError::BadStart`]。
pub(crate) fn encode(
    delimiter: u8,
    destination: u8,
    source: u8,
    control: u8,
    payload: &[u8],
) -> Result<Vec<u8>, PpiError> {
    for station in [destination, source] {
        if station > MAX_STATION {
            return Err(PpiError::BadStation(station));
        }
    }
    let mut addressed = vec![destination, source, control];
    addressed.extend_from_slice(payload);
    let mut out = match delimiter {
        SD1 => {
            if !payload.is_empty() {
                return Err(PpiError::TooLong(payload.len()));
            }
            vec![SD1]
        }
        SD2 => {
            if payload.len() > MAX_SD2_PAYLOAD {
                return Err(PpiError::TooLong(payload.len()));
            }
            let len =
                u8::try_from(addressed.len()).map_err(|_| PpiError::TooLong(payload.len()))?;
            vec![SD2, len, len, SD2]
        }
        SD3 => {
            if payload.len() != SD3_ADDRESSED - 3 {
                return Err(PpiError::TooLong(payload.len()));
            }
            vec![SD3]
        }
        other => return Err(PpiError::BadStart(other)),
    };
    let cs = checksum(&addressed);
    out.extend_from_slice(&addressed);
    out.push(cs);
    out.push(END);
    Ok(out)
}

/// 构造 `SD1` 轮询帧（无载荷）。
///
/// # Errors
/// 站号超限返回 [`PpiError::BadStation`]。
pub(crate) fn encode_sd1(destination: u8, source: u8, control: u8) -> Result<Vec<u8>, PpiError> {
    encode(SD1, destination, source, control, &[])
}

/// 从缓冲区起始处推断整帧长度；`None` 表示“还需更多字节”或“该字节不能起帧”。
#[must_use]
pub(crate) fn frame_len(buffer: &[u8]) -> Option<usize> {
    match *buffer.first()? {
        SC => Some(1),
        SD1 => (buffer.len() >= 6).then_some(6),
        SD3 => (buffer.len() >= SD3_LEN).then_some(SD3_LEN),
        SD2 => {
            if buffer.len() < 4 {
                return None;
            }
            let len = usize::from(buffer[1]);
            // 越界 L 不可能成为合法帧；若报长度会把下一帧字节吞进来。
            if !(SD2_OVERHEAD..=MAX_L).contains(&len) {
                return None;
            }
            Some(len + 6)
        }
        _ => None,
    }
}

/// 解码恰好一整帧。
///
/// # Errors
/// 见 [`PpiError`]；每个失败都尽量点名出错的字节。
pub(crate) fn decode(bytes: &[u8]) -> Result<Frame, PpiError> {
    let Some(&start) = bytes.first() else {
        return Err(PpiError::TooShort);
    };
    if start == SC {
        return Ok(Frame::Ack);
    }
    let offset = match start {
        SD1 | SD3 => 1usize,
        SD2 => {
            if bytes.len() < 4 {
                return Err(PpiError::TooShort);
            }
            if bytes[1] != bytes[2] {
                return Err(PpiError::LengthMismatch(bytes[1], bytes[2]));
            }
            if bytes[3] != SD2 {
                return Err(PpiError::BadSecondStart(bytes[3]));
            }
            if !(SD2_OVERHEAD as u8..=MAX_L as u8).contains(&bytes[1]) {
                return Err(PpiError::BadLen(bytes[1]));
            }
            4
        }
        other => return Err(PpiError::BadStart(other)),
    };
    let addressed_len = match start {
        SD1 => 3,
        SD3 => SD3_ADDRESSED,
        _ => usize::from(bytes[1]),
    };
    let end = offset + addressed_len;
    if bytes.len() < end + 2 {
        return Err(PpiError::TooShort);
    }
    let addressed = &bytes[offset..end];
    let found = bytes[end];
    let computed = checksum(addressed);
    if found != computed {
        return Err(PpiError::Checksum { computed, found });
    }
    if bytes[end + 1] != END {
        return Err(PpiError::BadEnd(bytes[end + 1]));
    }
    for station in [addressed[0], addressed[1]] {
        if station > MAX_STATION {
            return Err(PpiError::BadStation(station));
        }
    }
    Ok(Frame::Data {
        delimiter: start,
        destination: addressed[0],
        source: addressed[1],
        control: addressed[2],
        payload: addressed[3..].to_vec(),
    })
}

/// 从增长中的接收缓冲头部取出一帧的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Take {
    /// 取出一整帧。
    Frame(Frame),
    /// 丢弃一个不能起帧/校验失败的字节，继续尝试。
    Resync,
    /// 缓冲仍可能长成合法帧。
    Incomplete,
}

/// 从 `buffer` 头部消费下一帧。
///
/// 无法起帧的前导字节或校验失败的字节逐个跳过而非致命：RS-485 总线碰撞会丢字符，
/// 能重同步的从/主站比直接退出让对端等超时更耐用。
pub(crate) fn take_next_frame(buffer: &mut Vec<u8>) -> Take {
    let Some(&start) = buffer.first() else {
        return Take::Incomplete;
    };
    if !matches!(start, SC | SD1 | SD2 | SD3) {
        buffer.remove(0);
        return Take::Resync;
    }
    let Some(len) = frame_len(buffer) else {
        // SD1/SD3 定长，`frame_len` 只会在字节不够时返回 None；SD2 在 4 字节前缀
        // 齐全后仍无长度说明 L 永久非法，丢掉起始字节找下一个分隔符。
        return if start == SD2 && buffer.len() >= 4 {
            buffer.remove(0);
            Take::Resync
        } else {
            Take::Incomplete
        };
    };
    if buffer.len() < len {
        return Take::Incomplete;
    }
    match decode(&buffer[..len]) {
        Ok(frame) => {
            buffer.drain(..len);
            Take::Frame(frame)
        }
        Err(_) => {
            buffer.remove(0);
            Take::Resync
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_vectors_for_every_shape() {
        // 手算并与两套独立实现（python-snap7 / rs-snap7）对过：
        //   SD1: 10 02 00 5C | CS = 02+00+5C = 5E | 16
        assert_eq!(
            encode_sd1(2, 0, CTL_POLL).unwrap(),
            vec![0x10, 0x02, 0x00, 0x5C, 0x5E, 0x16]
        );
        //   SD2: 68 05 05 68 | 02 00 6C 32 01 | CS = 02+00+6C+32+01 = A1 | 16
        assert_eq!(
            encode(SD2, 2, 0, CTL_REQUEST, &[0x32, 0x01]).unwrap(),
            vec![0x68, 0x05, 0x05, 0x68, 0x02, 0x00, 0x6C, 0x32, 0x01, 0xA1, 0x16]
        );
        assert_eq!(decode(&[SC]).unwrap(), Frame::Ack);
        // SD3 是唯一没有重复长度字段的帧。
        let sd3 = encode(SD3, 2, 0, 0x3B, &[0u8; 8]).unwrap();
        assert_eq!(sd3.len(), SD3_LEN);
        assert_eq!(sd3[0], SD3);
        assert_eq!(
            decode(&sd3).unwrap(),
            Frame::Data {
                delimiter: SD3,
                destination: 2,
                source: 0,
                control: 0x3B,
                payload: vec![0; 8]
            }
        );
    }

    #[test]
    fn encode_decodes_back_to_the_same_frame() {
        for len in [0usize, 1, 200, MAX_SD2_PAYLOAD] {
            let payload = vec![0xA5u8; len];
            let raw = encode(SD2, 3, 1, CTL_REQUEST, &payload).unwrap();
            let decoded = decode(&raw).unwrap();
            let Frame::Data {
                delimiter,
                destination,
                source,
                control,
                payload: out,
            } = decoded
            else {
                panic!("SD2 必须解码为寻址帧");
            };
            assert_eq!(delimiter, SD2);
            assert_eq!((destination, source, control), (3, 1, CTL_REQUEST));
            assert_eq!(out, payload);
            assert_eq!(raw.len(), usize::from(raw[1]) + 6);
        }
    }

    #[test]
    fn encode_rejects_impossible_frames() {
        assert_eq!(
            encode(SD2, 127, 0, CTL_REQUEST, &[]).unwrap_err(),
            PpiError::BadStation(127)
        );
        assert_eq!(
            encode(SD2, 2, 0, CTL_REQUEST, &[0; MAX_SD2_PAYLOAD + 1]).unwrap_err(),
            PpiError::TooLong(MAX_SD2_PAYLOAD + 1)
        );
        assert_eq!(
            encode(SD1, 2, 0, CTL_POLL, &[1]).unwrap_err(),
            PpiError::TooLong(1)
        );
        assert_eq!(
            encode(SD3, 2, 0, 0x3B, &[0; 7]).unwrap_err(),
            PpiError::TooLong(7)
        );
        assert_eq!(
            encode(0x99, 2, 0, 0, &[]).unwrap_err(),
            PpiError::BadStart(0x99)
        );
    }

    #[test]
    fn decode_rejects_corrupt_frames() {
        let good = encode(SD2, 2, 0, CTL_REQUEST, b"payload").unwrap();
        for n in 0..good.len() - 1 {
            assert!(decode(&good[..n]).is_err(), "截断到 {n} 字节必须失败");
        }
        let mut bad = good.clone();
        let cs = bad.len() - 2;
        bad[cs] ^= 0x01;
        assert!(matches!(decode(&bad), Err(PpiError::Checksum { .. })));
        let mut bad = good.clone();
        let last = bad.len() - 1;
        bad[last] = 0x00;
        assert_eq!(decode(&bad), Err(PpiError::BadEnd(0x00)));
        assert_eq!(
            decode(&[0x68, 0x05, 0x06, 0x68, 0x02, 0x00, 0x6C, 0x00, 0x16]),
            Err(PpiError::LengthMismatch(5, 6))
        );
        assert_eq!(
            decode(&[0x68, 0x05, 0x05, 0x10, 0x02, 0x00, 0x6C, 0x00, 0x16]),
            Err(PpiError::BadSecondStart(SD1))
        );
        assert_eq!(
            decode(&[0x68, 0x02, 0x02, 0x68, 0x02, 0x00, 0x6C, 0x00, 0x16]),
            Err(PpiError::BadLen(2))
        );
        assert_eq!(decode(&[]), Err(PpiError::TooShort));
        assert_eq!(decode(&[0x99]), Err(PpiError::BadStart(0x99)));
        let mut wide = encode_sd1(5, 0, CTL_POLL).unwrap();
        wide[1] = 127;
        wide[4] = checksum(&wide[1..4]);
        assert_eq!(decode(&wide), Err(PpiError::BadStation(127)));
    }

    #[test]
    fn taker_reads_a_stream_and_resynchronises_past_junk() {
        let good = encode(SD2, 2, 0, CTL_REQUEST, b"req").unwrap();
        let mut corrupt = encode_sd1(2, 0, CTL_POLL).unwrap();
        corrupt[3] ^= 0xFF;
        let tail = encode_sd1(2, 0, CTL_POLL_ALT).unwrap();
        let mut buffer: Vec<u8> = vec![0x00];
        buffer.extend_from_slice(&good);
        buffer.push(SC);
        buffer.extend_from_slice(&corrupt);
        buffer.extend_from_slice(&tail);

        let mut frames = Vec::new();
        for _ in 0..64 {
            match take_next_frame(&mut buffer) {
                Take::Frame(frame) => frames.push(frame),
                Take::Incomplete => break,
                Take::Resync => {}
            }
        }
        assert_eq!(frames.len(), 3, "SD2、SC、SD1，实际 {frames:?}");
        assert!(buffer.is_empty(), "整个流应被消费完");

        let mut partial = good.clone();
        partial.pop();
        let mut buffer = partial.clone();
        assert_eq!(take_next_frame(&mut buffer), Take::Incomplete);
        assert_eq!(buffer, partial, "不完整帧的字节必须留在缓冲里");

        let mut buffer = vec![0x68, 0xFE, 0xFE, 0x68, 0x02, 0x00, 0x6C, 0x00, 0x16];
        assert_eq!(take_next_frame(&mut buffer), Take::Resync);
    }

    #[test]
    fn checksum_wraps_mod_256() {
        assert_eq!(checksum(&[0xFF, 0x02]), 0x01);
        assert_eq!(checksum(&[]), 0);
    }
}
