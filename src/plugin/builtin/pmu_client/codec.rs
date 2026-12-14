//! GB/T 26865.2-2011（PMU V3）sans-I/O 帧编解码。
//!
//! 线级事实（2026-12-14 对 simulator 实测 + 上游 clean-room 实现对照）：
//! - 20 字节头 `SYNC(2) SIZE(2) IDCODE(8) SOC(4) FRACSEC(4)`，全大端；
//! - `SYNC = 0xAA << 8 | type << 4 | version`，V3：DATA=0xAA03 /
//!   CFG-1=0xAA23 / CFG-2=0xAA33 / CMD=0xAA43；
//! - `SIZE` 含头部与尾部 2 字节 CRC；
//! - CRC-16/CCITT-XMODEM（poly 0x1021、init 0、MSB-first、无反射、无终异或），
//!   覆盖 `data[0..SIZE-2]`，结果大端追加。
//!
//! 解码只做结构校验：长度、CRC、通道数一致性；语义（通道名/单位）由调用方映射。

/// 帧头长度。
pub(crate) const HEADER_SIZE: usize = 20;
/// IDCODE 字段长度。
pub(crate) const IDCODE_LEN: usize = 8;
/// CMD 帧固定长度（头 + CMD(2) + CRC(2)）。
pub(crate) const CMD_FRAME_SIZE: usize = 24;
/// 入站帧的合理上限（CFG-1 的通道表可能较长；超过按垃圾重同步）。
const MAX_FRAME: usize = 4096;

/// 命令字（simulator 支持集）。
pub(crate) const CMD_CLOSE_DATA: u16 = 0x0001;
pub(crate) const CMD_OPEN_DATA: u16 = 0x0002;
pub(crate) const CMD_GET_CFG1: u16 = 0x0004;
pub(crate) const CMD_HEARTBEAT: u16 = 0x4000;

/// V3 帧类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameKind {
    Data,
    Cfg1,
    Cmd,
}

/// 该类型的 SYNC 字（V3）。
pub(crate) fn sync_word(kind: FrameKind) -> u16 {
    match kind {
        FrameKind::Data => 0xAA03,
        FrameKind::Cfg1 => 0xAA23,
        FrameKind::Cmd => 0xAA43,
    }
}

/// CRC-16/CCITT-XMODEM。
pub(crate) fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 解码错误（帧结构层）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PmuError {
    /// 短于最小结构。
    TooShort { have: usize },
    /// SYNC 不是期望的字。
    BadSync { got: u16 },
    /// SIZE 与实际长度/结构不符。
    BadSize { declared: u16, have: usize },
    /// CRC 不匹配。
    BadCrc { computed: u16, received: u16 },
    /// 帧体字段越界或结构不自洽。
    BadBody(String),
}

impl std::fmt::Display for PmuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooShort { have } => write!(f, "帧过短（{have} 字节）"),
            Self::BadSync { got } => write!(f, "SYNC 非法（0x{got:04X}）"),
            Self::BadSize { declared, have } => {
                write!(f, "SIZE 非法（声明 {declared}，实际 {have}）")
            }
            Self::BadCrc { computed, received } => write!(
                f,
                "CRC 不匹配（算得 0x{computed:04X}，收到 0x{received:04X}）"
            ),
            Self::BadBody(e) => write!(f, "帧体非法: {e}"),
        }
    }
}

/// 追加一个 CMD 帧（24 字节）。
pub(crate) fn build_cmd(idcode: &str, soc: u32, cmd: u16) -> Vec<u8> {
    let mut buf = Vec::with_capacity(CMD_FRAME_SIZE);
    push_header(
        &mut buf,
        FrameKind::Cmd,
        idcode,
        soc,
        0,
        CMD_FRAME_SIZE as u16,
    );
    buf.extend_from_slice(&cmd.to_be_bytes());
    append_crc(&mut buf);
    debug_assert_eq!(buf.len(), CMD_FRAME_SIZE);
    buf
}

fn push_header(
    buf: &mut Vec<u8>,
    kind: FrameKind,
    idcode: &str,
    soc: u32,
    fracsec: u32,
    size: u16,
) {
    buf.extend_from_slice(&sync_word(kind).to_be_bytes());
    buf.extend_from_slice(&size.to_be_bytes());
    let id = idcode.as_bytes();
    for i in 0..IDCODE_LEN {
        buf.push(id.get(i).copied().unwrap_or(0));
    }
    buf.extend_from_slice(&soc.to_be_bytes());
    buf.extend_from_slice(&fracsec.to_be_bytes());
}

fn append_crc(buf: &mut Vec<u8>) {
    let crc = crc16(buf);
    buf.extend_from_slice(&crc.to_be_bytes());
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, PmuError> {
    b.get(at..at + 2)
        .map(|s| u16::from_be_bytes([s[0], s[1]]))
        .ok_or_else(|| PmuError::BadBody(format!("偏移 {at} 处不足 u16")))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, PmuError> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| PmuError::BadBody(format!("偏移 {at} 处不足 u32")))
}

fn name_at(b: &[u8], at: usize) -> Result<String, PmuError> {
    let field = b
        .get(at..at + 16)
        .ok_or_else(|| PmuError::BadBody(format!("偏移 {at} 处不足 16 字节通道名")))?;
    let end = field.iter().position(|&x| x == 0).unwrap_or(field.len());
    let ascii = &field[..end];
    if !ascii.is_ascii() {
        return Err(PmuError::BadBody(format!("偏移 {at} 处通道名非 ASCII")));
    }
    Ok(String::from_utf8_lossy(ascii).to_string())
}

fn decode_idcode(field: &[u8]) -> Result<String, PmuError> {
    let mut out = String::with_capacity(IDCODE_LEN);
    let mut padded = false;
    for &b in field {
        if b == 0 {
            padded = true;
        } else if padded || !b.is_ascii() {
            return Err(PmuError::BadBody("IDCODE 字段不是 NUL 填充的 ASCII".into()));
        } else {
            out.push(char::from(b));
        }
    }
    Ok(out)
}

/// 校验整帧：SIZE 与实际长度一致、CRC 正确。返回帧体（不含头/CRC 的整帧）。
fn check_frame(bytes: &[u8], kind: FrameKind) -> Result<(), PmuError> {
    if bytes.len() < HEADER_SIZE + 2 {
        return Err(PmuError::TooShort { have: bytes.len() });
    }
    let sync = u16_at(bytes, 0)?;
    if sync != sync_word(kind) {
        return Err(PmuError::BadSync { got: sync });
    }
    let declared = u16_at(bytes, 2)?;
    if usize::from(declared) != bytes.len() {
        return Err(PmuError::BadSize {
            declared,
            have: bytes.len(),
        });
    }
    let received = u16_at(bytes, bytes.len() - 2)?;
    let computed = crc16(&bytes[..bytes.len() - 2]);
    if received != computed {
        return Err(PmuError::BadCrc { computed, received });
    }
    Ok(())
}

/// CFG-1（或 CFG-2，body 相同）解析结果。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cfg1 {
    pub(crate) idcode: String,
    pub(crate) stn: String,
    pub(crate) time_base: u32,
    pub(crate) format: u16,
    pub(crate) phnmr: usize,
    pub(crate) annmr: usize,
    pub(crate) dgnmr: usize,
    pub(crate) phasor_names: Vec<String>,
    pub(crate) analog_names: Vec<String>,
    /// 数字通道名：按 16 位字展开（未用槽为空串）。
    pub(crate) digital_names: Vec<String>,
    pub(crate) phasor_units: Vec<u32>,
    pub(crate) analog_units: Vec<u32>,
    pub(crate) digital_units: Vec<u32>,
    pub(crate) fnom: u16,
    pub(crate) period: u16,
}

/// 解析 CFG 帧（CFG-1/CFG-2 共用 body 布局）。
pub(crate) fn parse_cfg(bytes: &[u8], kind: FrameKind) -> Result<Cfg1, PmuError> {
    check_frame(bytes, kind)?;
    let idcode = decode_idcode(&bytes[4..4 + IDCODE_LEN])?;
    let mut at = HEADER_SIZE;
    let time_base = u32_at(bytes, at)?;
    at += 4;
    let num_pmu = u16_at(bytes, at)?;
    at += 2;
    if num_pmu != 1 {
        return Err(PmuError::BadBody(format!(
            "NUM_PMU={num_pmu}，本插件只支持单 PMU 帧"
        )));
    }
    let stn = name_at(bytes, at)?;
    at += 16;
    let block_idcode = decode_idcode(
        bytes
            .get(at..at + IDCODE_LEN)
            .ok_or_else(|| PmuError::BadBody("PMU 块 IDCODE 越界".into()))?,
    )?;
    at += IDCODE_LEN;
    if block_idcode != idcode {
        return Err(PmuError::BadBody(format!(
            "帧头 IDCODE '{idcode}' 与 PMU 块 IDCODE '{block_idcode}' 不一致"
        )));
    }
    let format = u16_at(bytes, at)?;
    at += 2;
    let phnmr = usize::from(u16_at(bytes, at)?);
    at += 2;
    let annmr = usize::from(u16_at(bytes, at)?);
    at += 2;
    let dgnmr = usize::from(u16_at(bytes, at)?);
    at += 2;
    let name_count = phnmr + annmr + 16 * dgnmr;
    let mut names = Vec::with_capacity(name_count);
    for _ in 0..name_count {
        names.push(name_at(bytes, at)?);
        at += 16;
    }
    let mut phasor_names = Vec::with_capacity(phnmr);
    let mut analog_names = Vec::with_capacity(annmr);
    let mut digital_names = Vec::with_capacity(16 * dgnmr);
    for (i, name) in names.into_iter().enumerate() {
        if i < phnmr {
            phasor_names.push(name);
        } else if i < phnmr + annmr {
            analog_names.push(name);
        } else {
            digital_names.push(name);
        }
    }
    let mut phasor_units = Vec::with_capacity(phnmr);
    let mut analog_units = Vec::with_capacity(annmr);
    let mut digital_units = Vec::with_capacity(dgnmr);
    for _ in 0..phnmr {
        phasor_units.push(u32_at(bytes, at)?);
        at += 4;
    }
    for _ in 0..annmr {
        analog_units.push(u32_at(bytes, at)?);
        at += 4;
    }
    for _ in 0..dgnmr {
        digital_units.push(u32_at(bytes, at)?);
        at += 4;
    }
    let fnom = u16_at(bytes, at)?;
    at += 2;
    let period = u16_at(bytes, at)?;
    at += 2;
    // 尾部只允许一个 CRC。
    if bytes.len() != at + 2 {
        return Err(PmuError::BadBody(format!(
            "CFG 帧体长度不自洽（解析到 {at}，帧长 {}）",
            bytes.len()
        )));
    }
    Ok(Cfg1 {
        idcode,
        stn,
        time_base,
        format,
        phnmr,
        annmr,
        dgnmr,
        phasor_names,
        analog_names,
        digital_names,
        phasor_units,
        analog_units,
        digital_units,
        fnom,
        period,
    })
}

/// 一个 DATA 帧的原始值。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DataFrame {
    pub(crate) idcode: String,
    pub(crate) soc: u32,
    pub(crate) fracsec: u32,
    pub(crate) stat: u16,
    /// 相量分量 (re, im)，通道顺序同 CFG。
    pub(crate) phasors: Vec<(i16, i16)>,
    /// FREQ 原始值（(Hz−50)×1000）。
    pub(crate) freq_raw: i16,
    /// DFREQ 原始值（Hz/s×100）。
    pub(crate) dfreq_raw: i16,
    pub(crate) analogs: Vec<i16>,
    pub(crate) digitals: Vec<u16>,
}

/// 解析 DATA 帧；通道数取自 CFG，长度必须精确匹配。
pub(crate) fn parse_data(bytes: &[u8], cfg: &Cfg1) -> Result<DataFrame, PmuError> {
    check_frame(bytes, FrameKind::Data)?;
    let idcode = decode_idcode(&bytes[4..4 + IDCODE_LEN])?;
    let soc = u32_at(bytes, 12)?;
    let fracsec = u32_at(bytes, 16)?;
    let expected = HEADER_SIZE + 2 + 4 * cfg.phnmr + 2 + 2 + 2 * cfg.annmr + 2 * cfg.dgnmr + 2;
    if bytes.len() != expected {
        return Err(PmuError::BadBody(format!(
            "DATA 长度 {} 与 CFG 通道数推算的 {expected} 不一致",
            bytes.len()
        )));
    }
    let mut at = HEADER_SIZE;
    let stat = u16_at(bytes, at)?;
    at += 2;
    let mut phasors = Vec::with_capacity(cfg.phnmr);
    for _ in 0..cfg.phnmr {
        let re = u16_at(bytes, at)? as i16;
        at += 2;
        let im = u16_at(bytes, at)? as i16;
        at += 2;
        phasors.push((re, im));
    }
    let freq_raw = u16_at(bytes, at)? as i16;
    at += 2;
    let dfreq_raw = u16_at(bytes, at)? as i16;
    at += 2;
    let mut analogs = Vec::with_capacity(cfg.annmr);
    for _ in 0..cfg.annmr {
        analogs.push(u16_at(bytes, at)? as i16);
        at += 2;
    }
    let mut digitals = Vec::with_capacity(cfg.dgnmr);
    for _ in 0..cfg.dgnmr {
        digitals.push(u16_at(bytes, at)?);
        at += 2;
    }
    if bytes.len() != at + 2 {
        return Err(PmuError::BadBody("DATA 尾部长度不自洽".into()));
    }
    Ok(DataFrame {
        idcode,
        soc,
        fracsec,
        stat,
        phasors,
        freq_raw,
        dfreq_raw,
        analogs,
        digitals,
    })
}

/// 流式取帧结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameCut {
    /// 数据不足，等待更多字节。
    Need,
    /// 取出一帧完整、CRC 正确的帧。
    Ready(Vec<u8>),
    /// 丢弃了 `dropped` 字节（垃圾/坏帧），调用方应计数并重试。
    Corrupt { dropped: usize },
}

/// 从缓冲区按 SYNC/SIZE/CRC 切一帧。
///
/// 坏帧处置：SYNC 失配时向后找 SYNC；SIZE 越界或 CRC 错误时**跳过 2 字节**
/// （越过当前 SYNC 再找下一个），保证坏帧后能重新同步到后续好帧。
pub(crate) fn take_frame(buf: &mut Vec<u8>, kind: FrameKind) -> FrameCut {
    let sync = sync_word(kind).to_be_bytes();
    if buf.len() < 2 {
        return FrameCut::Need;
    }
    if buf[0] != sync[0] || buf[1] != sync[1] {
        // 从第 1 字节起找下一个 SYNC；找不到就保留最后 1 字节（可能是半个 SYNC）。
        let found = buf
            .windows(2)
            .position(|w| w[0] == sync[0] && w[1] == sync[1])
            .filter(|&i| i > 0);
        return match found {
            Some(i) => {
                buf.drain(..i);
                FrameCut::Corrupt { dropped: i }
            }
            None => {
                let keep = buf.len().saturating_sub(1);
                buf.drain(..keep);
                FrameCut::Corrupt { dropped: keep }
            }
        };
    }
    if buf.len() < 4 {
        return FrameCut::Need;
    }
    let size = usize::from(u16::from_be_bytes([buf[2], buf[3]]));
    if !(HEADER_SIZE + 2..=MAX_FRAME).contains(&size) {
        buf.drain(..2);
        return FrameCut::Corrupt { dropped: 2 };
    }
    if buf.len() < size {
        return FrameCut::Need;
    }
    let received = u16::from_be_bytes([buf[size - 2], buf[size - 1]]);
    if crc16(&buf[..size - 2]) != received {
        buf.drain(..2);
        return FrameCut::Corrupt { dropped: 2 };
    }
    let frame: Vec<u8> = buf.drain(..size).collect();
    FrameCut::Ready(frame)
}

/// 单位字换算：低 24 位是 ×1e-5 的系数（C37.118/GB/T 26865.2 口径）。
pub(crate) fn scale_value(raw: i16, unit24: u32, standard: bool) -> f64 {
    if standard {
        // 先除后乘：unit=100000 时系数恰为 1.0（恒等），避免 ×1e-5 的浮点尾差。
        f64::from(raw) * (f64::from(unit24 & 0x00FF_FFFF) / 100_000.0)
    } else {
        f64::from(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push16(v: &mut Vec<u8>, x: u16) {
        v.extend_from_slice(&x.to_be_bytes());
    }
    fn push_name(v: &mut Vec<u8>, s: &str) {
        let b = s.as_bytes();
        for i in 0..16 {
            v.push(b.get(i).copied().unwrap_or(0));
        }
    }

    /// 测试用 CFG-1：1 相量 + 1 模拟量 + 1 数字字，CRC 自算。
    fn sample_cfg() -> Vec<u8> {
        let mut v = Vec::new();
        push_header(&mut v, FrameKind::Cfg1, "SIMPMU1", 0, 0, 0);
        v.extend_from_slice(&1_000_000u32.to_be_bytes());
        push16(&mut v, 1);
        push_name(&mut v, "SIM-STN");
        v.extend_from_slice(b"SIMPMU1\0");
        push16(&mut v, 0); // FORMAT
        push16(&mut v, 1); // PHNMR
        push16(&mut v, 1); // ANNMR
        push16(&mut v, 1); // DGNMR
        push_name(&mut v, "Ua");
        push_name(&mut v, "Ua_an");
        push_name(&mut v, "dg0");
        for _ in 1..16 {
            push_name(&mut v, "");
        }
        v.extend_from_slice(&100_000u32.to_be_bytes()); // PHUNIT
        v.extend_from_slice(&100_000u32.to_be_bytes()); // ANUNIT
        v.extend_from_slice(&0u32.to_be_bytes()); // DIGUNIT
        push16(&mut v, 1); // FNOM
        push16(&mut v, 200); // PERIOD
        let size = (v.len() + 2) as u16;
        v[2..4].copy_from_slice(&size.to_be_bytes());
        append_crc(&mut v);
        v
    }

    #[test]
    fn crc_matches_the_public_xmodem_check_value() {
        assert_eq!(crc16(b"123456789"), 0x31C3);
        assert_eq!(crc16(&[]), 0);
    }

    #[test]
    fn cfg1_roundtrip_parses_every_field() {
        let bytes = sample_cfg();
        let cfg = parse_cfg(&bytes, FrameKind::Cfg1).expect("parse cfg");
        assert_eq!(cfg.idcode, "SIMPMU1");
        assert_eq!(cfg.stn, "SIM-STN");
        assert_eq!(cfg.time_base, 1_000_000);
        assert_eq!(cfg.format, 0);
        assert_eq!(cfg.phnmr, 1);
        assert_eq!(cfg.annmr, 1);
        assert_eq!(cfg.dgnmr, 1);
        assert_eq!(cfg.phasor_names, ["Ua"]);
        assert_eq!(cfg.analog_names, ["Ua_an"]);
        assert_eq!(cfg.digital_names[0], "dg0");
        assert_eq!(cfg.phasor_units, [100_000]);
        assert_eq!(cfg.analog_units, [100_000]);
        assert_eq!(cfg.digital_units, [0]);
        assert_eq!(cfg.fnom, 1);
        assert_eq!(cfg.period, 200);
    }

    #[test]
    fn cfg1_rejects_a_corrupted_crc() {
        let mut bytes = sample_cfg();
        let n = bytes.len();
        bytes[n - 1] ^= 0xFF;
        assert!(matches!(
            parse_cfg(&bytes, FrameKind::Cfg1),
            Err(PmuError::BadCrc { .. })
        ));
    }

    fn sample_data(cfg: &Cfg1) -> Vec<u8> {
        let mut v = Vec::new();
        push_header(&mut v, FrameKind::Data, "SIMPMU1", 1000, 0, 0);
        push16(&mut v, 0); // STAT
        push16(&mut v, 226u16); // Ua re
        push16(&mut v, 1234u16); // Ua im
        push16(&mut v, 20u16); // FREQ 20 → 50.02 Hz
        push16(&mut v, 12u16); // DFREQ 0.12 Hz/s
        push16(&mut v, 300u16); // analog
        push16(&mut v, 0b0101); // digital word
        let size = (v.len() + 2) as u16;
        v[2..4].copy_from_slice(&size.to_be_bytes());
        append_crc(&mut v);
        assert_eq!(v.len(), 20 + 2 + 4 + 2 + 2 + 2 + 2 + 2);
        let _ = cfg;
        v
    }

    #[test]
    fn data_roundtrip_parses_every_channel() {
        let cfg_bytes = sample_cfg();
        let cfg = parse_cfg(&cfg_bytes, FrameKind::Cfg1).unwrap();
        let data = sample_data(&cfg);
        let f = parse_data(&data, &cfg).expect("parse data");
        assert_eq!(f.soc, 1000);
        assert_eq!(f.stat, 0);
        assert_eq!(f.phasors, [(226, 1234)]);
        assert_eq!(f.freq_raw, 20);
        assert_eq!(f.dfreq_raw, 12);
        assert_eq!(f.analogs, [300]);
        assert_eq!(f.digitals, [0b0101]);
    }

    #[test]
    fn data_rejects_length_mismatch_against_cfg() {
        let cfg_bytes = sample_cfg();
        let cfg = parse_cfg(&cfg_bytes, FrameKind::Cfg1).unwrap();
        let mut data = sample_data(&cfg);
        // 去掉原 CRC、追加一个多余字节、重算 SIZE/CRC：结构合法但与 CFG 长度不符。
        data.pop();
        data.pop();
        data.push(0);
        let size = (data.len() + 2) as u16;
        data[2..4].copy_from_slice(&size.to_be_bytes());
        append_crc(&mut data);
        assert!(matches!(parse_data(&data, &cfg), Err(PmuError::BadBody(_))));
    }

    #[test]
    fn framer_resyncs_after_garbage_and_bad_crc() {
        let cfg_bytes = sample_cfg();
        let mut buf = Vec::new();
        assert_eq!(take_frame(&mut buf, FrameKind::Cfg1), FrameCut::Need);
        // 垃圾前缀
        buf.extend_from_slice(&[0x00, 0x11, 0x22]);
        buf.extend_from_slice(&cfg_bytes);
        let cut = take_frame(&mut buf, FrameKind::Cfg1);
        assert!(matches!(cut, FrameCut::Corrupt { dropped: 3 }), "{cut:?}");
        assert_eq!(
            take_frame(&mut buf, FrameKind::Cfg1),
            FrameCut::Ready(cfg_bytes.clone())
        );
        assert!(buf.is_empty());

        // 坏 CRC 帧后跟好帧：坏帧只跳过 2 字节，继续重同步。
        let mut bad = cfg_bytes.clone();
        let n = bad.len();
        bad[n - 2] ^= 0xFF; // 改 CRC 高字节
        buf.extend_from_slice(&bad);
        buf.extend_from_slice(&cfg_bytes);
        let cut = take_frame(&mut buf, FrameKind::Cfg1);
        assert!(matches!(cut, FrameCut::Corrupt { dropped: 2 }), "{cut:?}");
        // 坏帧体里没有 SYNC 时，下一次调用会丢弃整段坏帧体（Corrupt），再下一次
        // 才拿到好帧——调用方按契约循环处理 Corrupt。
        loop {
            match take_frame(&mut buf, FrameKind::Cfg1) {
                FrameCut::Corrupt { .. } => continue,
                FrameCut::Ready(f) => {
                    assert_eq!(f, cfg_bytes);
                    break;
                }
                FrameCut::Need => panic!("好帧应已完整在缓冲区内"),
            }
        }
    }

    #[test]
    fn framer_waits_for_the_declared_size() {
        let cfg_bytes = sample_cfg();
        let mut buf = cfg_bytes[..10].to_vec();
        assert_eq!(take_frame(&mut buf, FrameKind::Cfg1), FrameCut::Need);
        buf.extend_from_slice(&cfg_bytes[10..]);
        assert_eq!(
            take_frame(&mut buf, FrameKind::Cfg1),
            FrameCut::Ready(cfg_bytes)
        );
    }

    #[test]
    fn unit_scaling_follows_the_1e5_coefficient() {
        assert_eq!(scale_value(1234, 100_000, true), 1234.0, "100000 = 恒等");
        assert!((scale_value(1234, 1, true) - 0.01234).abs() < 1e-12);
        assert_eq!(scale_value(1234, 1, false), 1234.0);
        assert_eq!(scale_value(-5, 0, true), 0.0);
    }
}
