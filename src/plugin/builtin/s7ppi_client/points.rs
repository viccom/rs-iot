//! S7-200 PPI 地址语法、类型映射与值编解码。
//!
//! 地址语法（大小写不敏感，首尾空白忽略）：
//!
//! | 形态 | 适用 kind | 说明 |
//! |---|---|---|
//! | `AIW<n>` / `AQW<n>` | `i16`/`u16` | 模拟量字，`n` 为偶数字节偏移（AIW0..AIW62 / AQW0..AQW30） |
//! | `C<n>` / `T<n>` | `i16`/`u16` | 计数器/定时器，`n` 为元素序号（0..=255） |
//! | `I/Q/M/V/S/SM` + `<b>.<bit>` | `bool` | 位访问（如 `SM0.0`、`V10.3`、`I0.0`） |
//! | `I/Q/M/V/S/SM` + `[B/W/D]<b>` | 非位 kind | 字节/字/双字，`b` 为字节偏移；尺寸字母可选，写了须与 kind 宽度一致 |
//!
//! 区窗口按 S7-200 家族上限校验（AI 64B / AQ 32B / C/T 各 256 元素 / S 8B /
//! SM 550B / I、Q、M 各 32B / V 64KiB），配置期拒绝越界地址——这是 ADR §5 要求的
//! `AIW/AQW` 上界与位访问补齐（`rs-snap7` 的 R5/R6 缺口）。

use super::pdu::{Spec, W_BIT, W_BYTE, W_COUNTER200, W_TIMER200, W_WORD};
use crate::plugin::write_verify::{verify_bit, verify_value, VerifyOutcome, DEFAULT_FLOAT_RTOL};
use crate::types::SampleValue;

/// PPI 点位类型（与 simulator-v2 `s7ppi` 的 `PpiType` 一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// 位。
    Bool,
    /// 有符号 8 位（`byte`/`i8`）。
    I8,
    /// 无符号 8 位（`u8`/`ubyte`）。
    U8,
    /// 有符号 16 位。
    I16,
    /// 无符号 16 位。
    U16,
    /// 有符号 32 位。
    I32,
    /// 无符号 32 位。
    U32,
    /// IEEE754 32 位浮点（大端）。
    F32,
}

impl Kind {
    /// 解析点位类型字符串（大小写不敏感）。
    pub(crate) fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bool" | "bit" => Ok(Self::Bool),
            "byte" | "i8" => Ok(Self::I8),
            "ubyte" | "u8" | "uint8" => Ok(Self::U8),
            "i16" | "int16" | "int" => Ok(Self::I16),
            "u16" | "uint16" | "word" => Ok(Self::U16),
            "i32" | "int32" | "dint" => Ok(Self::I32),
            "u32" | "uint32" | "dword" => Ok(Self::U32),
            "f32" | "float" | "float32" | "real" => Ok(Self::F32),
            other => Err(format!(
                "PPI 不支持的 kind '{other}'（支持 bool/i8/byte/u8/i16/word/u16/i32/dint/u32/dword/f32/real）"
            )),
        }
    }

    /// 单元素字节宽度。
    pub(crate) fn byte_width(self) -> usize {
        match self {
            Self::Bool | Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
        }
    }

    /// 是否 16 位类型（模拟量/计数器/定时器只接受它们）。
    pub(crate) fn is_word_only(self) -> bool {
        matches!(self, Self::I16 | Self::U16)
    }

    /// 是否位类型。
    pub(crate) fn is_bool(self) -> bool {
        matches!(self, Self::Bool)
    }
}

/// S7-200 PPI 内存区及线码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PpiArea {
    /// 顺序控制状态存储器（0x03），8 字节。
    S,
    /// 特殊存储器（0x05），550 字节。
    Sm,
    /// 模拟量输入（0x06），32 个 16 位通道（AIW0..AIW62）。
    Ai,
    /// 模拟量输出（0x07），16 个 16 位通道（AQW0..AQW30）。
    Aq,
    /// 计数器（0x1E），256 个元素（按元素索引）。
    C,
    /// 定时器（0x1F），256 个元素（按元素索引）。
    T,
    /// 过程输入映像（0x81），32 字节。
    I,
    /// 过程输出映像（0x82），32 字节。
    Q,
    /// 标志存储器（0x83），32 字节。
    M,
    /// 变量存储器（0x84，线上 DB=1），64 KiB。
    V,
}

impl PpiArea {
    /// 区名（错误提示用）。
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::Sm => "SM",
            Self::Ai => "AI",
            Self::Aq => "AQ",
            Self::C => "C",
            Self::T => "T",
            Self::I => "I",
            Self::Q => "Q",
            Self::M => "M",
            Self::V => "V",
        }
    }

    /// S7-ANY 区码。
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::S => 0x03,
            Self::Sm => 0x05,
            Self::Ai => 0x06,
            Self::Aq => 0x07,
            Self::C => 0x1E,
            Self::T => 0x1F,
            Self::I => 0x81,
            Self::Q => 0x82,
            Self::M => 0x83,
            Self::V => 0x84,
        }
    }

    /// V 区在线上走 DB1，其余区 DB 号 0。
    pub(crate) fn wire_db(self) -> u16 {
        match self {
            Self::V => 1,
            _ => 0,
        }
    }

    /// 区字节上限（S7-200 家族最大 CPU 口径）。
    pub(crate) fn max_byte(self) -> u32 {
        match self {
            Self::Ai => 64,
            Self::Aq => 32,
            Self::C | Self::T => 512,
            Self::S => 8,
            Self::Sm => 550,
            Self::I | Self::Q | Self::M => 32,
            Self::V => 65_536,
        }
    }

    /// 是否按元素索引（C/T）。
    pub(crate) fn is_item_indexed(self) -> bool {
        matches!(self, Self::C | Self::T)
    }
}

/// 解析后的点位地址（含类型校验）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PpiPoint {
    /// 所属区。
    pub(crate) area: PpiArea,
    /// 点位类型。
    pub(crate) kind: Kind,
    /// 字节偏移（AI/AQ 为字起始字节偏移；C/T 为元素序号）。
    pub(crate) offset: u32,
    /// 仅 bool：位号 0..=7。
    pub(crate) bit: Option<u8>,
}

impl PpiPoint {
    /// 解析地址串并按 `kind` 校验（配置期与写命令共用）。
    pub(crate) fn parse(addr: &str, kind: Kind) -> Result<Self, String> {
        let raw = addr.trim();
        if raw.is_empty() {
            return Err("地址为空".to_string());
        }
        if let Some(rest) = raw.strip_prefix('%') {
            return Err(format!(
                "地址 '{raw}' 带 TIA 导出前缀 '%'，PPI 地址请去掉前缀写成 '{rest}'"
            ));
        }
        let up = raw.to_ascii_uppercase();

        // 模拟量字：AIW<n> / AQW<n>（n 为偶数字节偏移）。
        if let Some(rest) = up.strip_prefix("AIW") {
            return parse_analog(PpiArea::Ai, rest, raw, kind);
        }
        if let Some(rest) = up.strip_prefix("AQW") {
            return parse_analog(PpiArea::Aq, rest, raw, kind);
        }
        if up.starts_with("AI") || up.starts_with("AQ") {
            return Err(format!(
                "地址 '{raw}' 非法：模拟量区请写 AIW0/AIW2/...（AI）或 AQW0/AQW2/...（AQ）"
            ));
        }

        // 计数器/定时器：C<n> / T<n>（按元素索引，只接受 16 位类型）。
        if let Some(rest) = up.strip_prefix('C') {
            if rest.starts_with(|c: char| c.is_ascii_digit()) {
                return parse_indexed(PpiArea::C, rest, raw, kind);
            }
        }
        if let Some(rest) = up.strip_prefix('T') {
            if rest.starts_with(|c: char| c.is_ascii_digit()) {
                return parse_indexed(PpiArea::T, rest, raw, kind);
            }
        }

        // 位访问：<区><字节>.<位>。
        if let Some((lhs, rhs)) = up.split_once('.') {
            if rhs.len() != 1 || !rhs.chars().all(|c| c.is_ascii_digit()) {
                return Err(format!(
                    "地址 '{raw}' 的位号部分 '{rhs}' 非法（应为 0..=7 的单个数字）"
                ));
            }
            let bit: u8 = rhs
                .parse()
                .map_err(|_| format!("地址 '{raw}' 的位号非法"))?;
            if bit > 7 {
                return Err(format!("地址 '{raw}' 的位号 {bit} 超出 0..=7"));
            }
            if !kind.is_bool() {
                return Err(format!(
                    "地址 '{raw}' 是位地址，但点位类型是 {kind:?}；位地址请配 bool（非位访问请去掉 '.{rhs}'）"
                ));
            }
            let (area, byte) = parse_byte_area(lhs, raw)?;
            if byte >= area.max_byte() {
                return Err(format!(
                    "地址 '{raw}' 越界：{} 区字节偏移只到 {}",
                    area.name(),
                    area.max_byte() - 1
                ));
            }
            return Ok(Self {
                area,
                kind,
                offset: byte,
                bit: Some(bit),
            });
        }

        if kind.is_bool() {
            return Err(format!(
                "bool 点位地址 '{raw}' 必须写位地址（如 SM0.0 / V10.0 / I0.0）"
            ));
        }

        let (area, offset, size_letter) = parse_byte_area_with_size(&up, raw)?;
        if let Some(letter) = size_letter {
            let declared_width = match letter {
                'B' => 1,
                'W' => 2,
                'D' => 4,
                _ => unreachable!("parse_byte_area_with_size 只返回 B/W/D"),
            };
            if declared_width != kind.byte_width() {
                return Err(format!(
                    "地址 '{raw}' 的尺寸字母 {letter} 表示 {declared_width} 字节，但点位类型 {kind:?} 是 {} 字节；请改用匹配的前缀或去掉尺寸字母",
                    kind.byte_width()
                ));
            }
        }
        let end = offset
            .checked_add(kind.byte_width() as u32)
            .ok_or_else(|| format!("地址 '{raw}' 偏移溢出"))?;
        if end > area.max_byte() {
            return Err(format!(
                "地址 '{raw}' 越界：{} 区上限 {} 字节（起始 {offset} + 宽度 {}）",
                area.name(),
                area.max_byte(),
                kind.byte_width()
            ));
        }
        Ok(Self {
            area,
            kind,
            offset,
            bit: None,
        })
    }

    /// 转为 S7-ANY 请求规格（单 item）。
    pub(crate) fn spec(&self) -> Spec {
        let area = self.area;
        if self.kind.is_bool() {
            return Spec {
                transport: W_BIT,
                count: 1,
                db: area.wire_db(),
                area: area.code(),
                address: self.offset * 8 + u32::from(self.bit.unwrap_or(0)),
            };
        }
        if matches!(area, PpiArea::Ai | PpiArea::Aq) {
            return Spec {
                transport: W_WORD,
                count: 1,
                db: 0,
                area: area.code(),
                address: self.offset * 8,
            };
        }
        if area.is_item_indexed() {
            return Spec {
                transport: if area == PpiArea::C {
                    W_COUNTER200
                } else {
                    W_TIMER200
                },
                count: 1,
                db: 0,
                area: area.code(),
                address: self.offset,
            };
        }
        Spec {
            transport: W_BYTE,
            count: self.kind.byte_width() as u16,
            db: area.wire_db(),
            area: area.code(),
            address: self.offset * 8,
        }
    }
}

/// `AIW<n>`/`AQW<n>` 解析：偶数字节偏移 + 16 位类型 + 区窗口上界。
fn parse_analog(area: PpiArea, digits: &str, raw: &str, kind: Kind) -> Result<PpiPoint, String> {
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "地址 '{raw}' 非法：{} 区应写 {}W<偶数>（如 {}W0）",
            area.name(),
            area.name(),
            area.name()
        ));
    }
    if !kind.is_word_only() {
        return Err(format!(
            "地址 '{raw}' 属模拟量区，只支持 16 位类型（i16/u16），当前 kind 为 {kind:?}"
        ));
    }
    let offset: u32 = digits
        .parse()
        .map_err(|_| format!("地址 '{raw}' 的字节偏移超出范围"))?;
    if !offset.is_multiple_of(2) {
        return Err(format!(
            "地址 '{raw}' 非法：模拟量字地址必须为偶数字节（{}W0/{}W2/...）",
            area.name(),
            area.name()
        ));
    }
    let max = area.max_byte();
    if offset > max - 2 {
        return Err(format!(
            "地址 '{raw}' 越界：{} 区只到 {}W{}（家族上限 {} 字节）",
            area.name(),
            area.name(),
            max - 2,
            max
        ));
    }
    Ok(PpiPoint {
        area,
        kind,
        offset,
        bit: None,
    })
}

/// `C<n>`/`T<n>` 解析：元素序号 0..=255 + 16 位类型。
fn parse_indexed(area: PpiArea, digits: &str, raw: &str, kind: Kind) -> Result<PpiPoint, String> {
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "地址 '{raw}' 非法：{} 区只支持元素访问（{}<序号>），不支持位/字节形态",
            area.name(),
            area.name()
        ));
    }
    if !kind.is_word_only() {
        return Err(format!(
            "地址 '{raw}' 属 {} 区，只支持 16 位类型（i16/u16），当前 kind 为 {kind:?}",
            area.name()
        ));
    }
    let index: u32 = digits
        .parse()
        .map_err(|_| format!("地址 '{raw}' 的元素序号超出范围"))?;
    let max_elements = area.max_byte() / 2;
    if index >= max_elements {
        return Err(format!(
            "地址 '{raw}' 越界：{} 区元素序号只到 {}",
            area.name(),
            max_elements - 1
        ));
    }
    Ok(PpiPoint {
        area,
        kind,
        offset: index,
        bit: None,
    })
}

/// 解析位地址左侧：`<区><字节>`（不带尺寸字母）。
fn parse_byte_area(lhs: &str, raw: &str) -> Result<(PpiArea, u32), String> {
    let (area, rest) = split_area_prefix(lhs)
        .ok_or_else(|| format!("地址 '{raw}' 的区前缀非法（支持 AIW/AQW/C/T/SM/S/I/Q/M/V）"))?;
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "地址 '{raw}' 的位地址请写 <区><字节>.<位>（如 SM0.0 / V10.0），不要带 B/W/D 尺寸字母"
        ));
    }
    let byte: u32 = rest
        .parse()
        .map_err(|_| format!("地址 '{raw}' 的字节偏移超出范围"))?;
    Ok((area, byte))
}

/// 解析字节/字/双字地址：`<区>[B/W/D]<偏移>`，返回 `(区, 偏移, 可选尺寸字母)`。
fn parse_byte_area_with_size(up: &str, raw: &str) -> Result<(PpiArea, u32, Option<char>), String> {
    let (area, rest) = split_area_prefix(up)
        .ok_or_else(|| format!("地址 '{raw}' 的区前缀非法（支持 AIW/AQW/C/T/SM/S/I/Q/M/V）"))?;
    let (size_letter, digits) = match rest.as_bytes().first().copied() {
        Some(b @ (b'B' | b'W' | b'D')) => (Some(b as char), &rest[1..]),
        _ => (None, rest),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "地址 '{raw}' 非法：字节区应写 <区>[B/W/D]<偏移>（如 VW0、V4、SMW0）"
        ));
    }
    let offset: u32 = digits
        .parse()
        .map_err(|_| format!("地址 '{raw}' 的字节偏移超出范围"))?;
    Ok((area, offset, size_letter))
}

/// 最长前缀优先匹配区名，返回 `(区, 剩余串)`；不识别返回 `None`。
fn split_area_prefix(s: &str) -> Option<(PpiArea, &str)> {
    if let Some(rest) = s.strip_prefix("SM") {
        return Some((PpiArea::Sm, rest));
    }
    for (prefix, area) in [
        ("S", PpiArea::S),
        ("I", PpiArea::I),
        ("Q", PpiArea::Q),
        ("M", PpiArea::M),
        ("V", PpiArea::V),
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return Some((area, rest));
        }
    }
    None
}

/// 按 kind 大端解码一段载荷（读路径与写后校验共用）。
pub(crate) fn decode_value(kind: Kind, bytes: &[u8]) -> Result<SampleValue, String> {
    let need = kind.byte_width();
    if bytes.len() != need {
        return Err(format!(
            "PPI 读载荷长度不符：{kind:?} 需 {need} 字节，实际 {} 字节",
            bytes.len()
        ));
    }
    Ok(match kind {
        Kind::Bool => SampleValue::Bool(bytes[0] != 0),
        Kind::I8 => SampleValue::Int(i8::from_be_bytes([bytes[0]]) as i64),
        Kind::U8 => SampleValue::Int(i64::from(bytes[0])),
        Kind::I16 => SampleValue::Int(i64::from(i16::from_be_bytes([bytes[0], bytes[1]]))),
        Kind::U16 => SampleValue::Int(i64::from(u16::from_be_bytes([bytes[0], bytes[1]]))),
        Kind::I32 => SampleValue::Int(i64::from(i32::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ]))),
        Kind::U32 => SampleValue::Int(i64::from(u32::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ]))),
        Kind::F32 => SampleValue::Float(f64::from(f32::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ]))),
    })
}

/// 按 kind 把写值编码为大端载荷（写路径）。
pub(crate) fn encode_value(kind: Kind, value: &SampleValue) -> Result<Vec<u8>, String> {
    if matches!(value, SampleValue::Null) {
        return Err("写值不能是 Null（坏质量标记不可写）".to_string());
    }
    Ok(match kind {
        Kind::Bool => vec![u8::from(to_bool(value)?)],
        Kind::I8 => vec![i8::try_from(to_i64(value)?)
            .map_err(|_| format!("写值 {value:?} 超出 i8 范围 -128..127"))?
            as u8],
        Kind::U8 => vec![u8::try_from(to_u64(value)?)
            .map_err(|_| format!("写值 {value:?} 超出 u8 范围 0..255"))?],
        Kind::I16 => i16::try_from(to_i64(value)?)
            .map_err(|_| format!("写值 {value:?} 超出 i16 范围 -32768..32767"))?
            .to_be_bytes()
            .to_vec(),
        Kind::U16 => u16::try_from(to_u64(value)?)
            .map_err(|_| format!("写值 {value:?} 超出 u16 范围 0..65535"))?
            .to_be_bytes()
            .to_vec(),
        Kind::I32 => i32::try_from(to_i64(value)?)
            .map_err(|_| format!("写值 {value:?} 超出 i32 范围"))?
            .to_be_bytes()
            .to_vec(),
        Kind::U32 => u32::try_from(to_u64(value)?)
            .map_err(|_| format!("写值 {value:?} 超出 u32 范围"))?
            .to_be_bytes()
            .to_vec(),
        Kind::F32 => {
            let f = to_f64(value)?;
            if f.is_finite() && f.abs() > f32::MAX as f64 {
                return Err(format!("写值 {f} 超出 f32 范围"));
            }
            (f as f32).to_be_bytes().to_vec()
        }
    })
}

/// 写后读回比较：bool 按位、浮点相对误差 ≤ 1e-6、整数精确。
pub(crate) fn verify_matches(kind: Kind, want: &SampleValue, got: &SampleValue) -> VerifyOutcome {
    if kind.is_bool() {
        return match (want, got) {
            (SampleValue::Bool(a), SampleValue::Bool(b)) => verify_bit(*a, *b),
            _ => VerifyOutcome::Mismatch {
                reason: format!("期望 bool 值 {want:?}，读回 {got:?}"),
            },
        };
    }
    verify_value(want, got, DEFAULT_FLOAT_RTOL)
}

/// 写值 → bool（接受 true/false/1/0/on/off）。
fn to_bool(v: &SampleValue) -> Result<bool, String> {
    match v {
        SampleValue::Bool(b) => Ok(*b),
        SampleValue::Int(i) => match i {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("写值 {other} 不能写入 bool 点位（只接受 0/1）")),
        },
        SampleValue::UInt(u) => match u {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("写值 {other} 不能写入 bool 点位（只接受 0/1）")),
        },
        SampleValue::Float(f) => {
            if *f == 0.0 {
                Ok(false)
            } else if *f == 1.0 {
                Ok(true)
            } else {
                Err(format!("写值 {f} 不能写入 bool 点位（只接受 0/1）"))
            }
        }
        SampleValue::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "on" => Ok(true),
            "false" | "0" | "off" => Ok(false),
            other => Err(format!(
                "写值 '{other}' 不能写入 bool 点位（接受 true/false/1/0/on/off）"
            )),
        },
        SampleValue::Null => Err("写值不能是 Null".to_string()),
    }
}

/// 写值 → i64（要求有限整数值，不截断小数）。
fn to_i64(v: &SampleValue) -> Result<i64, String> {
    match v {
        SampleValue::Int(i) => Ok(*i),
        SampleValue::UInt(u) => i64::try_from(*u)
            .map_err(|_| format!("写值 {u} 超出 i64 范围（无符号数不适合有符号点位）")),
        SampleValue::Bool(b) => Ok(i64::from(*b)),
        SampleValue::Float(f) => float_to_i64(*f),
        SampleValue::Str(s) => {
            let f = s
                .trim()
                .parse::<f64>()
                .map_err(|_| format!("写值 '{s}' 不是数字"))?;
            float_to_i64(f)
        }
        SampleValue::Null => Err("写值不能是 Null".to_string()),
    }
}

/// f64 → i64（有限且整数，否则拒绝）。
fn float_to_i64(f: f64) -> Result<i64, String> {
    if !f.is_finite() {
        return Err(format!("写值 {f} 不是有限浮点数"));
    }
    if f.fract() != 0.0 {
        return Err(format!("写值 {f} 不是整数（整型点位不接受小数）"));
    }
    if f < i64::MIN as f64 || f > i64::MAX as f64 {
        return Err(format!("写值 {f} 超出 i64 范围"));
    }
    Ok(f as i64)
}

/// 写值 → u64（非负、有限且整数）。
fn to_u64(v: &SampleValue) -> Result<u64, String> {
    match v {
        SampleValue::Int(i) => {
            u64::try_from(*i).map_err(|_| format!("写值 {i} 为负或越界，不能写入无符号点位"))
        }
        SampleValue::UInt(u) => Ok(*u),
        SampleValue::Bool(b) => Ok(u64::from(*b)),
        SampleValue::Float(f) => {
            if !f.is_finite() {
                return Err(format!("写值 {f} 不是有限浮点数"));
            }
            if f.fract() != 0.0 {
                return Err(format!("写值 {f} 不是整数（整型点位不接受小数）"));
            }
            if *f < 0.0 || *f >= u64::MAX as f64 {
                return Err(format!("写值 {f} 超出 u64 范围"));
            }
            Ok(*f as u64)
        }
        SampleValue::Str(s) => {
            let f = s
                .trim()
                .parse::<f64>()
                .map_err(|_| format!("写值 '{s}' 不是数字"))?;
            to_u64(&SampleValue::Float(f))
        }
        SampleValue::Null => Err("写值不能是 Null".to_string()),
    }
}

/// 写值 → f64（有限浮点）。
fn to_f64(v: &SampleValue) -> Result<f64, String> {
    let f = match v {
        SampleValue::Float(f) => *f,
        SampleValue::Int(i) => *i as f64,
        SampleValue::UInt(u) => *u as f64,
        SampleValue::Bool(b) => f64::from(u8::from(*b)),
        SampleValue::Str(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("写值 '{s}' 不是数字"))?,
        SampleValue::Null => return Err("写值不能是 Null".to_string()),
    };
    if !f.is_finite() {
        return Err(format!("写值 {f} 不是有限浮点数"));
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(addr: &str, kind: Kind) -> PpiPoint {
        PpiPoint::parse(addr, kind).expect("地址应合法")
    }

    #[test]
    fn parses_every_area_shape() {
        assert_eq!(
            point("AIW0", Kind::I16),
            PpiPoint {
                area: PpiArea::Ai,
                kind: Kind::I16,
                offset: 0,
                bit: None
            }
        );
        assert_eq!(point("aiw62", Kind::U16).offset, 62);
        assert_eq!(point("AQW30", Kind::U16).offset, 30);
        assert_eq!(point("VW0", Kind::U16).offset, 0);
        assert_eq!(point("VD4", Kind::F32).offset, 4);
        assert_eq!(point("V10", Kind::U8).offset, 10);
        assert_eq!(point("MW0", Kind::U16).offset, 0);
        assert_eq!(point("I0.0", Kind::Bool).bit, Some(0));
        assert_eq!(point("Q1.7", Kind::Bool).offset, 1);
        assert_eq!(point("SM0.0", Kind::Bool).area, PpiArea::Sm);
        assert_eq!(point("S7.7", Kind::Bool).offset, 7);
        assert_eq!(point("C3", Kind::U16).offset, 3);
        assert_eq!(point("T255", Kind::I16).offset, 255);
    }

    #[test]
    fn rejects_out_of_window_and_mismatched_kinds() {
        assert!(
            PpiPoint::parse("AIW64", Kind::I16).is_err(),
            "AI 只到 AIW62"
        );
        assert!(PpiPoint::parse("AIW63", Kind::I16).is_err());
        assert!(
            PpiPoint::parse("AIW1", Kind::I16).is_err(),
            "模拟量须偶数字节"
        );
        assert!(
            PpiPoint::parse("AQW32", Kind::U16).is_err(),
            "AQ 只到 AQW30"
        );
        assert!(
            PpiPoint::parse("AIW0", Kind::F32).is_err(),
            "模拟量只支持 16 位"
        );
        assert!(
            PpiPoint::parse("C256", Kind::U16).is_err(),
            "计数器 0..=255"
        );
        assert!(PpiPoint::parse("C3", Kind::Bool).is_err(), "C 不支持位");
        assert!(
            PpiPoint::parse("SM550.0", Kind::Bool).is_err(),
            "SM 上限 550 字节"
        );
        assert!(PpiPoint::parse("SM549.7", Kind::Bool).is_ok());
        assert!(
            PpiPoint::parse("S8.0", Kind::Bool).is_err(),
            "S 上限 8 字节"
        );
        assert!(
            PpiPoint::parse("V65535", Kind::U16).is_err(),
            "V 上限 64KiB"
        );
        assert!(PpiPoint::parse("V65534", Kind::U16).is_ok());
        assert!(
            PpiPoint::parse("VW0", Kind::Bool).is_err(),
            "bool 必须写位地址"
        );
        assert!(
            PpiPoint::parse("V0.0", Kind::U16).is_err(),
            "位地址配非 bool 拒绝"
        );
        assert!(
            PpiPoint::parse("VD4", Kind::U16).is_err(),
            "尺寸字母与 kind 不符"
        );
        assert!(PpiPoint::parse("VW4", Kind::U16).is_ok());
        assert!(PpiPoint::parse("V4", Kind::F32).is_ok());
        assert!(PpiPoint::parse("X0", Kind::U16).is_err(), "未知区");
        assert!(
            PpiPoint::parse("AI0", Kind::U16).is_err(),
            "模拟量需 AIW 前缀"
        );
        assert!(
            PpiPoint::parse("%VW0", Kind::U16).is_err(),
            "TIA % 前缀拒绝"
        );
        assert!(PpiPoint::parse("", Kind::U16).is_err());
    }

    #[test]
    fn spec_mapping_matches_wire_contract() {
        let ai = point("AIW2", Kind::I16).spec();
        assert_eq!(
            (ai.transport, ai.count, ai.db, ai.area, ai.address),
            (W_WORD, 1, 0, 0x06, 16)
        );
        let vw = point("VW4", Kind::U16).spec();
        assert_eq!(
            (vw.transport, vw.count, vw.db, vw.area, vw.address),
            (W_BYTE, 2, 1, 0x84, 32)
        );
        let real = point("VD4", Kind::F32).spec();
        assert_eq!(
            (real.transport, real.count, real.db, real.area, real.address),
            (W_BYTE, 4, 1, 0x84, 32)
        );
        let c = point("C3", Kind::U16).spec();
        assert_eq!(
            (c.transport, c.count, c.area, c.address),
            (W_COUNTER200, 1, 0x1E, 3)
        );
        let t = point("T5", Kind::U16).spec();
        assert_eq!((t.transport, t.area, t.address), (W_TIMER200, 0x1F, 5));
        let bit = point("SM0.3", Kind::Bool).spec();
        assert_eq!(
            (bit.transport, bit.count, bit.area, bit.address),
            (W_BIT, 1, 0x05, 3)
        );
    }

    #[test]
    fn value_round_trips_for_every_kind() {
        let cases = [
            (Kind::Bool, SampleValue::Bool(true)),
            (Kind::I8, SampleValue::Int(-128)),
            (Kind::U8, SampleValue::Int(255)),
            (Kind::I16, SampleValue::Int(-2000)),
            (Kind::U16, SampleValue::Int(4660)),
            (Kind::I32, SampleValue::Int(-123_456)),
            (Kind::U32, SampleValue::Int(4_000_000_000)),
            (Kind::F32, SampleValue::Float(2.5)),
        ];
        for (kind, value) in cases {
            let bytes = encode_value(kind, &value).unwrap();
            assert_eq!(bytes.len(), kind.byte_width(), "{kind:?}");
            let decoded = decode_value(kind, &bytes).unwrap();
            assert!(
                verify_matches(kind, &value, &decoded).is_match(),
                "{kind:?}: {value:?} -> {decoded:?}"
            );
        }
        // 负数按大端补码编码（AIW2 = -2000 = 0xF830）。
        assert_eq!(
            encode_value(Kind::I16, &SampleValue::Int(-2000)).unwrap(),
            vec![0xF8, 0x30]
        );
        assert!(encode_value(Kind::U16, &SampleValue::Int(-1)).is_err());
        assert!(encode_value(Kind::F32, &SampleValue::Float(f64::NAN)).is_err());
    }
}
