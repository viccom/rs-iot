//! DL/T 645-2007 帧层：`68 A0..A5 68 C L DATA CS 16` 的编解码与流式分帧。
//!
//! 数据域在线上逐字节 +0x33；本模块的 [`Frame::data`] 保存**减回 0x33 后**的
//! 明文数据域，避免上层重复处理偏置。帧前可带 4 个 `FE` 前导字节（唤醒从站），
//! 校验码 `CS` 从第一个 `68` 开始累加到数据域末尾，模 256，不含前导字节。

use std::fmt;

/// 帧起始符。
pub(crate) const START: u8 = 0x68;
/// 帧结束符。
pub(crate) const END: u8 = 0x16;
/// 前导唤醒字节。
pub(crate) const PRELUDE: u8 = 0xFE;
/// 前导字节个数（国标 5.3.1：主站发送帧前先发 4 个 FEH）。
pub(crate) const PRELUDE_LEN: usize = 4;
/// 数据域偏置。
pub(crate) const DATA_OFFSET: u8 = 0x33;
/// 读数据请求控制码。
pub(crate) const CTL_READ: u8 = 0x11;
/// 写数据请求控制码。
pub(crate) const CTL_WRITE: u8 = 0x14;
/// 从站正常应答位（请求控制码 | 0x80）。
pub(crate) const RESPONSE_NORMAL: u8 = 0x80;
/// 从站异常应答位（请求控制码 | 0xC0）。
pub(crate) const RESPONSE_EXCEPTION: u8 = 0xC0;
/// 读数据有后续帧的正常应答位（请求控制码 | 0xA0）。
pub(crate) const RESPONSE_FOLLOW: u8 = 0xA0;
/// 数据域最大长度（国标 5.2.4：读数据 L≤200）。
pub(crate) const MAX_DATA_LEN: usize = 200;

/// 12 位 BCD 表地址（线序 A0..A5，低字节在前）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct MeterAddr([u8; 6]);

impl MeterAddr {
    /// 从 1..=12 位十进制数字解析；不足 12 位左补 0，按低字节在前转为线序。
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let text = raw.trim();
        if text.is_empty() {
            return Err("DL/T 645 station 为空".to_string());
        }
        if text.len() > 12 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "DL/T 645 station '{raw}' 非法（应为 1..=12 位十进制数字，可含前导 0）"
            ));
        }
        let padded = format!("{text:0>12}");
        let bytes = padded.as_bytes();
        let mut wire = [0u8; 6];
        for (i, slot) in wire.iter_mut().enumerate() {
            let hi = bytes[i * 2] - b'0';
            let lo = bytes[i * 2 + 1] - b'0';
            *slot = (hi << 4) | lo;
        }
        wire.reverse();
        Ok(Self(wire))
    }

    /// 线序字节（A0..A5）。
    pub(crate) const fn wire(self) -> [u8; 6] {
        self.0
    }
}

impl fmt::Display for MeterAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut be = self.0;
        be.reverse();
        for b in be {
            write!(f, "{b:02X}")?;
        }
        Ok(())
    }
}

/// 解码后的 DL/T 645 帧；`data` 已减回 0x33。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    /// 地址域（线序 A0..A5）。
    pub(crate) addr: MeterAddr,
    /// 控制码。
    pub(crate) control: u8,
    /// 明文数据域（未加 0x33）。
    pub(crate) data: Vec<u8>,
}

/// 编码一帧；`data` 为明文数据域（本函数负责 +0x33 与校验码）。
pub(crate) fn encode(
    addr: MeterAddr,
    control: u8,
    data: &[u8],
    preamble: bool,
) -> Result<Vec<u8>, String> {
    if data.len() > MAX_DATA_LEN {
        return Err(format!(
            "DL/T 645 数据域 {} 字节超过上限 {MAX_DATA_LEN}",
            data.len()
        ));
    }
    let start = if preamble { PRELUDE_LEN } else { 0 };
    let mut out = Vec::with_capacity(start + 12 + data.len());
    if preamble {
        out.extend_from_slice(&[PRELUDE; PRELUDE_LEN]);
    }
    out.push(START);
    out.extend_from_slice(&addr.wire());
    out.push(START);
    out.push(control);
    out.push(data.len() as u8);
    for &b in data {
        out.push(b.wrapping_add(DATA_OFFSET));
    }
    let checksum = out[start..].iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    out.push(checksum);
    out.push(END);
    Ok(out)
}

/// 增量分帧器：忽略前导/噪声，遇到校验或结束符错误的候选帧就继续向后重同步。
#[derive(Debug, Default)]
pub(crate) struct FrameDecoder {
    buf: Vec<u8>,
    invalid_frames: u64,
}

impl FrameDecoder {
    /// 追加字节。
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        if self.buf.len() > 4096 {
            let keep = 512;
            let drop = self.buf.len() - keep;
            self.buf.drain(..drop);
        }
    }

    /// 清空接收缓存；不复位错误计数。
    pub(crate) fn clear(&mut self) {
        self.buf.clear();
    }

    /// 累计被丢弃的候选坏帧数（CRC/结束符/长度错误）。
    #[cfg(test)]
    pub(crate) fn invalid_frames(&self) -> u64 {
        self.invalid_frames
    }

    /// 取出下一个合法帧；数据不足时返回 `None`。
    pub(crate) fn next_frame(&mut self) -> Option<Frame> {
        loop {
            let Some(pos) = self.buf.iter().position(|&b| b == START) else {
                self.buf.clear();
                return None;
            };
            if pos > 0 {
                self.buf.drain(..pos);
            }
            if self.buf.len() < 10 {
                return None;
            }
            if self.buf[7] != START {
                self.buf.drain(..1);
                self.invalid_frames = self.invalid_frames.saturating_add(1);
                continue;
            }
            let len = usize::from(self.buf[9]);
            if len > MAX_DATA_LEN {
                self.buf.drain(..1);
                self.invalid_frames = self.invalid_frames.saturating_add(1);
                continue;
            }
            let total = 10 + len + 2;
            if self.buf.len() < total {
                return None;
            }
            let payload_end = 10 + len;
            if self.buf[total - 1] != END {
                self.buf.drain(..1);
                self.invalid_frames = self.invalid_frames.saturating_add(1);
                continue;
            }
            let expect_cs = self.buf[..payload_end]
                .iter()
                .fold(0u8, |sum, b| sum.wrapping_add(*b));
            if self.buf[payload_end] != expect_cs {
                self.buf.drain(..1);
                self.invalid_frames = self.invalid_frames.saturating_add(1);
                continue;
            }
            let mut addr = [0u8; 6];
            addr.copy_from_slice(&self.buf[1..7]);
            let control = self.buf[8];
            let data = self.buf[10..payload_end]
                .iter()
                .map(|b| b.wrapping_sub(DATA_OFFSET))
                .collect();
            self.buf.drain(..total);
            return Some(Frame {
                addr: MeterAddr(addr),
                control,
                data,
            });
        }
    }
}

/// 期望的正常应答控制码。
pub(crate) const fn normal_control(request: u8) -> u8 {
    request | RESPONSE_NORMAL
}

/// 期望的异常应答控制码。
pub(crate) const fn exception_control(request: u8) -> u8 {
    request | RESPONSE_EXCEPTION
}

/// 读数据是否有后续帧（B1H）。
pub(crate) const fn follow_control(request: u8) -> u8 {
    request | RESPONSE_FOLLOW
}

/// 把错误信息字 ERR 的各置位翻译为中文（附录 C）。
pub(crate) fn error_text(err: u8) -> String {
    let mut parts = Vec::new();
    if err & 0x80 != 0 {
        parts.push("保留位异常");
    }
    if err & 0x40 != 0 {
        parts.push("费率数超");
    }
    if err & 0x20 != 0 {
        parts.push("日时段数超");
    }
    if err & 0x10 != 0 {
        parts.push("年时区数超");
    }
    if err & 0x08 != 0 {
        parts.push("通信速率不能更改");
    }
    if err & 0x04 != 0 {
        parts.push("密码错/未授权");
    }
    if err & 0x02 != 0 {
        parts.push("无请求数据");
    }
    if err & 0x01 != 0 || parts.is_empty() {
        parts.push("其他错误");
    }
    parts.join("；")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn addr_111() -> MeterAddr {
        MeterAddr::parse("111111111111").unwrap()
    }

    #[test]
    fn station_is_little_endian_bcd() {
        let a = MeterAddr::parse("123456789012").unwrap();
        assert_eq!(a.wire(), [0x12, 0x90, 0x78, 0x56, 0x34, 0x12]);
        assert_eq!(a.to_string(), "123456789012");
        let b = MeterAddr::parse("1").unwrap();
        assert_eq!(b.wire(), [0x01, 0x00, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(b.to_string(), "000000000001");
        assert!(MeterAddr::parse("").is_err());
        assert!(MeterAddr::parse("12A").is_err());
        assert!(MeterAddr::parse("1234567890123").is_err());
    }

    #[test]
    fn golden_read_request_and_response() {
        let req = encode(addr_111(), CTL_READ, &[0x00, 0x01, 0x01, 0x02], true).unwrap();
        assert_eq!(
            hex(&req),
            "FE FE FE FE 68 11 11 11 11 11 11 68 11 04 33 34 34 35 1B 16"
        );
        let req_no_pre = encode(addr_111(), CTL_READ, &[0x00, 0x01, 0x01, 0x02], false).unwrap();
        assert_eq!(
            hex(&req_no_pre),
            "68 11 11 11 11 11 11 68 11 04 33 34 34 35 1B 16"
        );

        // A 相电压 220.5V：02010100 + 2 字节 BCD（05 22）+0x33 = 38 55。
        let resp = encode(
            addr_111(),
            0x91,
            &[0x00, 0x01, 0x01, 0x02, 0x05, 0x22],
            true,
        )
        .unwrap();
        assert_eq!(
            hex(&resp),
            "FE FE FE FE 68 11 11 11 11 11 11 68 91 06 33 34 34 35 38 55 2A 16"
        );
    }

    #[test]
    fn golden_write_request_offsets_whole_data_field() {
        let req = encode(
            addr_111(),
            CTL_WRITE,
            &[
                0x03, 0x01, 0x00, 0x04, // DI0..DI3 = 04000103
                0x04, 0x00, 0x00, 0x00, // PA P0 P1 P2（权限 0x04）
                0x00, 0x00, 0x00, 0x00, // C0..C3
                0x15, // 最大需量周期 = 15 分
            ],
            true,
        )
        .unwrap();
        assert_eq!(
            hex(&req),
            "FE FE FE FE 68 11 11 11 11 11 11 68 14 0D 36 34 33 37 37 33 33 33 33 33 33 33 48 0F 16"
        );
    }

    #[test]
    fn decoder_accepts_split_junk_and_preamble() {
        let mut d = FrameDecoder::default();
        let raw = hex_bytes("FE FE FE FE 68 11 11 11 11 11 11 68 D1 01 37 3F 16");
        d.feed(&[0x00, 0x77]);
        d.feed(&raw[..6]);
        assert!(d.next_frame().is_none());
        d.feed(&raw[6..]);
        let f = d.next_frame().expect("应解出一帧");
        assert_eq!(f.addr, addr_111());
        assert_eq!(f.control, 0xD1);
        assert_eq!(f.data, vec![0x04]);
        assert_eq!(d.invalid_frames(), 0);
        assert!(d.next_frame().is_none());
    }

    #[test]
    fn decoder_drops_bad_checksum_and_finds_next_frame() {
        let mut d = FrameDecoder::default();
        let mut bad = encode(addr_111(), 0x91, &[0x00], false).unwrap();
        let cs_pos = bad.len() - 2;
        bad[cs_pos] ^= 0xFF;
        let good = encode(addr_111(), 0x91, &[0x00, 0x01, 0x01, 0x02], false).unwrap();
        let mut stream = bad;
        stream.extend_from_slice(&good);
        d.feed(&stream);
        let f = d.next_frame().expect("坏帧之后应重同步到好帧");
        assert_eq!(f.control, 0x91);
        assert_eq!(f.data, vec![0x00, 0x01, 0x01, 0x02]);
        assert!(d.invalid_frames() >= 1);
    }

    #[test]
    fn error_bits_match_appendix_c() {
        assert_eq!(error_text(0x04), "密码错/未授权");
        assert_eq!(error_text(0x02), "无请求数据");
        assert_eq!(error_text(0x40 | 0x20), "费率数超；日时段数超");
        assert_eq!(error_text(0x00), "其他错误");
        assert_eq!(normal_control(CTL_READ), 0x91);
        assert_eq!(exception_control(CTL_READ), 0xD1);
        assert_eq!(follow_control(CTL_READ), 0xB1);
    }

    fn hex_bytes(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|t| u8::from_str_radix(t, 16).unwrap())
            .collect()
    }
}
