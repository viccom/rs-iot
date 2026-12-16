//! DL/T 645-2007 数据标识（DI）与值编解码。
//!
//! DI 采用规范字符串顺序 `DI3 DI2 DI1 DI0`（例：`00010000` 当前正向有功总
//! 电能），线上传输时反序为 `DI0..DI3` 并逐字节 +0x33（由 `frame.rs` 负责）。
//! 数据值按国标附录 A 的压缩 BCD（低字节在前）解码；有符号量最高位为符号位。

use crate::types::SampleValue;
use std::fmt;

/// 数据标识：内部保存 `[DI3, DI2, DI1, DI0]`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct DataId([u8; 4]);

impl DataId {
    /// 从 8 位十六进制串解析（不带 `dlt645:` 前缀）。
    pub(crate) fn parse_hex(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "DL/T 645 数据标识 '{raw}' 非法（应为 8 位十六进制，如 00010000）"
            ));
        }
        let mut out = [0u8; 4];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
                .map_err(|_| format!("DL/T 645 数据标识 '{raw}' 含非法十六进制"))?;
        }
        Ok(Self(out))
    }

    /// 从线上顺序 `[DI0, DI1, DI2, DI3]` 还原。
    pub(crate) const fn from_wire(wire: [u8; 4]) -> Self {
        Self([wire[3], wire[2], wire[1], wire[0]])
    }

    /// 线上顺序 `[DI0, DI1, DI2, DI3]`。
    pub(crate) const fn wire(self) -> [u8; 4] {
        [self.0[3], self.0[2], self.0[1], self.0[0]]
    }

    /// 规范字节 `[DI3, DI2, DI1, DI0]`。
    pub(crate) const fn bytes(self) -> [u8; 4] {
        self.0
    }
}

impl fmt::Display for DataId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02X}{:02X}{:02X}{:02X}",
            self.0[0], self.0[1], self.0[2], self.0[3]
        )
    }
}

/// 点位输出类型（取自地址段或 `ChildSpec.r#type`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueKind {
    Float,
    Int,
    UInt,
    Str,
}

impl ValueKind {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "f32" | "f64" | "float" | "float32" | "float64" | "real" => Ok(Self::Float),
            "i16" | "i32" | "i64" | "int" | "int16" | "int32" | "int64" => Ok(Self::Int),
            "u16" | "u32" | "u64" | "uint" | "uint16" | "uint32" | "uint64" => Ok(Self::UInt),
            "str" | "string" => Ok(Self::Str),
            other => Err(format!(
                "不支持的 DL/T 645 点位类型 '{other}'（支持 f32/f64/i16/i32/i64/u16/u32/u64/str）"
            )),
        }
    }
}

/// 单个 DI 的数据编码格式（附录 A）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    /// 压缩 BCD 数值：字节数、小数位、是否有符号位。
    Bcd {
        bytes: u8,
        decimals: u8,
        signed: bool,
    },
    /// 压缩 BCD 数字串（地址/表号/日期时间等），输出字符串并保留前导 0。
    BcdDigits { bytes: u8 },
    /// 定长 ASCII 字符串。
    Ascii { bytes: u8 },
    /// 最大需量及发生时间：3 字节有符号 BCD（4 位小数）+ 5 字节 BCD 时间。
    DemandTime,
}

impl Format {
    pub(crate) const fn width(self) -> usize {
        match self {
            Self::Bcd { bytes, .. } | Self::BcdDigits { bytes } | Self::Ascii { bytes } => {
                bytes as usize
            }
            Self::DemandTime => 8,
        }
    }

    fn default_kind(self) -> ValueKind {
        match self {
            Self::Bcd {
                decimals, signed, ..
            } => {
                if decimals > 0 {
                    ValueKind::Float
                } else if signed {
                    ValueKind::Int
                } else {
                    ValueKind::UInt
                }
            }
            Self::BcdDigits { .. } | Self::Ascii { .. } => ValueKind::Str,
            Self::DemandTime => ValueKind::Float,
        }
    }
}

/// 已解析的 DI 规格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DiSpec {
    pub(crate) format: Format,
    pub(crate) writable: bool,
}

/// 已解析的采集点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointSpec {
    pub(crate) di: DataId,
    pub(crate) format: Format,
    pub(crate) writable: bool,
    pub(crate) output: ValueKind,
}

/// 解析点位地址：`[dlt645:]<DI8>[:<type>]`；类型缺省回退到 `fallback_type`。
pub(crate) fn parse_with_fallback(raw: &str, fallback_type: &str) -> Result<PointSpec, String> {
    let (di, addr_type) = split_address(raw)?;
    let di_spec = lookup(di)?;
    let kind = match addr_type {
        Some(t) => ValueKind::parse(t)?,
        None if !fallback_type.trim().is_empty() => ValueKind::parse(fallback_type)?,
        None => di_spec.format.default_kind(),
    };
    check_kind(di, di_spec.format, kind)?;
    Ok(PointSpec {
        di,
        format: di_spec.format,
        writable: di_spec.writable,
        output: kind,
    })
}

/// 解析仅 DI 的写命令地址（忽略可选类型段）。
pub(crate) fn parse_di(raw: &str) -> Result<DataId, String> {
    split_address(raw).map(|(di, _)| di)
}

fn split_address(raw: &str) -> Result<(DataId, Option<&str>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("DL/T 645 地址为空".to_string());
    }
    let rest = if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("dlt645:"))
    {
        &trimmed[7..]
    } else {
        trimmed
    };
    let mut parts = rest.split(':');
    let di_raw = parts.next().unwrap_or("").trim();
    let ty_raw = parts.next().map(str::trim);
    if parts.next().is_some() {
        return Err(format!(
            "DL/T 645 地址 '{raw}' 段数过多（形如 dlt645:00010000:f32）"
        ));
    }
    if di_raw.is_empty() {
        return Err(format!("DL/T 645 地址 '{raw}' 缺少数据标识"));
    }
    if ty_raw.is_some_and(str::is_empty) {
        return Err(format!("DL/T 645 地址 '{raw}' 的可选类型段为空"));
    }
    let di = DataId::parse_hex(di_raw)?;
    Ok((di, ty_raw))
}

fn check_kind(di: DataId, format: Format, kind: ValueKind) -> Result<(), String> {
    match format {
        Format::Bcd {
            decimals, signed, ..
        } => {
            if decimals > 0 && kind != ValueKind::Float {
                return Err(format!(
                    "DI {di} 带 {decimals} 位小数，点位类型必须是浮点（f32/f64），不能是 {kind:?}"
                ));
            }
            if signed && kind == ValueKind::UInt {
                return Err(format!(
                    "DI {di} 为有符号 BCD，点位类型不能是无符号 {kind:?}"
                ));
            }
            if kind == ValueKind::Str {
                return Err(format!("DI {di} 为数值型，点位类型不能是字符串"));
            }
            Ok(())
        }
        Format::BcdDigits { .. } | Format::Ascii { .. } => {
            if kind != ValueKind::Str {
                return Err(format!(
                    "DI {di} 为字符串/BCD 数字串，点位类型必须是 str，不能是 {kind:?}"
                ));
            }
            Ok(())
        }
        Format::DemandTime => {
            if matches!(kind, ValueKind::Str | ValueKind::Float) {
                return Ok(());
            }
            Err(format!(
                "DI {di} 最大需量带 4 位小数，点位类型请用 f32/f64（只取需量）或 str（需量,时间）"
            ))
        }
    }
}

/// 查询国标附录 A 单数据项（不支持 FF 数据块）。
pub(crate) fn lookup(di: DataId) -> Result<DiSpec, String> {
    let [di3, di2, di1, di0] = di.bytes();
    let spec = match di3 {
        0x00 => energy_spec(di2, di1, di0),
        0x01 => demand_spec(di2, di1, di0),
        0x02 => variable_spec(di2, di1, di0),
        0x04 => parameter_spec(di2, di1, di0),
        _ => None,
    };
    spec.ok_or_else(|| {
        format!(
            "不支持的 DL/T 645-2007 数据标识 {di}（首版支持电能量/最大需量/变量/常用参变量单数据项；不支持 FF 数据块）"
        )
    })
}

fn energy_spec(di2: u8, di1: u8, di0: u8) -> Option<DiSpec> {
    let common = di1 <= 0x3F && di0 <= 0x0C;
    let plain = matches!(di2, 0x00..=0x0A) && common;
    let cycle = matches!(di2, 0x0B | 0x0C) && di1 == 0 && di0 <= 0x0C;
    let phase = matches!(di2, 0x15 | 0x29 | 0x3D) && di1 == 0 && di0 <= 0x0C;
    let associated = di2 == 0x80 && di1 == 0 && di0 <= 0x0C;
    if plain || cycle || phase || associated {
        return Some(DiSpec {
            format: Format::Bcd {
                bytes: 4,
                decimals: 2,
                signed: false,
            },
            writable: false,
        });
    }
    if matches!(di2, 0x60 | 0x61) && di1 == 0 && di0 == 0 {
        return Some(DiSpec {
            format: Format::Bcd {
                bytes: 5,
                decimals: 4,
                signed: false,
            },
            writable: false,
        });
    }
    None
}

fn demand_spec(di2: u8, di1: u8, di0: u8) -> Option<DiSpec> {
    let total = matches!(di2, 0x01..=0x0A) && di1 <= 0x3F && di0 == 0;
    let phase = (matches!(di2, 0x15..=0x1E | 0x29..=0x32 | 0x3D..=0x46)) && di1 == 0 && di0 == 0;
    (total || phase).then_some(DiSpec {
        format: Format::DemandTime,
        writable: false,
    })
}

fn variable_spec(di2: u8, di1: u8, di0: u8) -> Option<DiSpec> {
    let spec = match di2 {
        0x01 if matches!(di1, 1..=3) && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 1,
                signed: false,
            },
            writable: false,
        },
        0x02 if matches!(di1, 1..=3) && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 3,
                decimals: 3,
                signed: true,
            },
            writable: false,
        },
        0x03..=0x05 if di1 <= 3 && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 3,
                decimals: 4,
                signed: true,
            },
            writable: false,
        },
        0x06 if di1 <= 3 && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 3,
                signed: true,
            },
            writable: false,
        },
        0x07 if matches!(di1, 1..=3) && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 1,
                signed: false,
            },
            writable: false,
        },
        0x08 | 0x09 if matches!(di1, 1..=3) && di0 == 0 => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 2,
                signed: false,
            },
            writable: false,
        },
        0x0A | 0x0B if matches!(di1, 1..=3) && (1..=0x15).contains(&di0) => DiSpec {
            format: Format::Bcd {
                bytes: 2,
                decimals: 2,
                signed: false,
            },
            writable: false,
        },
        0x80 if di1 == 0 => variable_extended_spec(di0)?,
        _ => return None,
    };
    Some(spec)
}

fn variable_extended_spec(di0: u8) -> Option<DiSpec> {
    let bcd = |bytes, decimals, signed| DiSpec {
        format: Format::Bcd {
            bytes,
            decimals,
            signed,
        },
        writable: false,
    };
    Some(match di0 {
        0x01 => bcd(3, 3, true),
        0x02 => bcd(2, 2, false),
        0x03 => bcd(3, 4, false),
        0x04..=0x06 => bcd(3, 4, true),
        0x07 => bcd(2, 1, true),
        0x08 | 0x09 => bcd(2, 2, false),
        0x0A => bcd(4, 0, false),
        0x0B => bcd(4, 4, false),
        0x0C => bcd(2, 3, true),
        0x0E => bcd(3, 3, true),
        0x0F => bcd(3, 4, true),
        0x10 => bcd(2, 3, true),
        0x20 | 0x21 => bcd(4, 4, false),
        0x22 => bcd(2, 0, false),
        0x23 => bcd(1, 0, false),
        0x24 => bcd(3, 0, false),
        _ => return None,
    })
}

fn parameter_spec(di2: u8, di1: u8, di0: u8) -> Option<DiSpec> {
    if di2 != 0x00 {
        return None;
    }
    let bcd = |bytes, decimals, signed, writable| DiSpec {
        format: Format::Bcd {
            bytes,
            decimals,
            signed,
        },
        writable,
    };
    let digits = |bytes| DiSpec {
        format: Format::BcdDigits { bytes },
        writable: false,
    };
    let ascii = |bytes| DiSpec {
        format: Format::Ascii { bytes },
        writable: false,
    };
    Some(match (di1, di0) {
        (0x01, 0x01) => digits(4),
        (0x01, 0x02) => digits(3),
        (0x01, 0x03 | 0x04) => bcd(1, 0, false, true),
        (0x01, 0x05) => bcd(2, 0, false, false),
        (0x01, 0x06..=0x09) => digits(5),
        (0x01, 0x0C) => digits(7),
        (0x02, 0x01..=0x04 | 0x06..=0x08) => bcd(1, 0, false, true),
        (0x02, 0x05) => bcd(2, 0, false, true),
        (0x03, 0x01..=0x05 | 0x08) => bcd(1, 0, false, true),
        (0x03, 0x06 | 0x07) => bcd(3, 0, false, true),
        (0x04, 0x01 | 0x02) => digits(6),
        (0x04, 0x03) => ascii(32),
        (0x04, 0x04..=0x06) => ascii(6),
        (0x04, 0x07 | 0x08) => ascii(4),
        (0x04, 0x09 | 0x0A) => bcd(3, 0, false, false),
        (0x04, 0x0B | 0x0C) => ascii(10),
        (0x04, 0x0D) => ascii(16),
        (0x04, 0x0E) => digits(6),
        _ => return None,
    })
}

impl PointSpec {
    /// 解码数据域中 DI 之后的负载字节。
    pub(crate) fn decode(&self, data: &[u8]) -> Result<SampleValue, String> {
        if data.len() != self.format.width() {
            return Err(format!(
                "DI {} 数据长度 {} 字节，期望 {} 字节",
                self.di,
                data.len(),
                self.format.width()
            ));
        }
        match self.format {
            Format::Bcd {
                decimals, signed, ..
            } => {
                let value = decode_bcd(data, signed, decimals)?;
                numeric_to_sample(value, self.output)
            }
            Format::BcdDigits { .. } => decode_digits(data).map(SampleValue::Str),
            Format::Ascii { .. } => decode_ascii(data).map(SampleValue::Str),
            Format::DemandTime => {
                let demand = decode_bcd(&data[..3], true, 4)?;
                let time = decode_digits(&data[3..])?;
                match self.output {
                    ValueKind::Str => Ok(SampleValue::Str(format!("{demand:.4},{time}"))),
                    _ => numeric_to_sample(demand, self.output),
                }
            }
        }
    }

    /// 把写命令值编码为 DI 的负载字节（不含 0x33 偏置）。
    pub(crate) fn encode_write(&self, value: &SampleValue) -> Result<Vec<u8>, String> {
        if !self.writable {
            return Err(format!(
                "DI {} 在 DL/T 645-2007 表中为只读，拒绝写入",
                self.di
            ));
        }
        let Format::Bcd {
            bytes,
            decimals,
            signed,
        } = self.format
        else {
            return Err(format!("DI {} 为字符串/复合格式，首版不支持写入", self.di));
        };
        let raw = sample_to_f64(value)?;
        let scale = 10f64.powi(i32::from(decimals));
        let scaled = raw * scale;
        if !scaled.is_finite() {
            return Err(format!("写值 {raw} 超出可编码范围"));
        }
        let rounded = scaled.round();
        if (scaled - rounded).abs() > 1e-6 {
            return Err(format!(
                "写值 {raw} 精度超过 DI {} 的 {decimals} 位小数",
                self.di
            ));
        }
        let digits = usize::from(bytes) * 2;
        let max_mag = if signed {
            8u64.saturating_mul(10u64.saturating_pow(digits as u32 - 1))
                .saturating_sub(1)
        } else {
            10u64.saturating_pow(digits as u32).saturating_sub(1)
        };
        if rounded < -(max_mag as f64) || rounded > max_mag as f64 {
            return Err(format!(
                "写值 {raw} 超出 DI {} 的 {} 字节{}BCD 范围",
                self.di,
                bytes,
                if signed { "有符号" } else { "无符号" }
            ));
        }
        if !signed && rounded < 0.0 {
            return Err(format!("写值 {raw} 不能写入无符号 DI {}", self.di));
        }
        let mut mag = rounded.abs() as u64;
        let mut be = vec![0u8; usize::from(bytes)];
        for slot in be.iter_mut().rev() {
            let lo = (mag % 10) as u8;
            mag /= 10;
            let hi = (mag % 10) as u8;
            mag /= 10;
            *slot = (hi << 4) | lo;
        }
        if mag != 0 {
            return Err(format!("写值 {raw} 超出 DI {} 的容量", self.di));
        }
        if signed && rounded < 0.0 {
            be[0] |= 0x80;
        }
        be.reverse();
        Ok(be)
    }
}

fn decode_bcd(data: &[u8], signed: bool, decimals: u8) -> Result<f64, String> {
    if data.is_empty() {
        return Err("BCD 数据为空".to_string());
    }
    let mut be = data.to_vec();
    be.reverse();
    let mut negative = false;
    if signed && be[0] & 0x80 != 0 {
        negative = true;
        be[0] &= 0x7F;
    }
    let mut mag: u64 = 0;
    for b in be {
        let hi = b >> 4;
        let lo = b & 0x0F;
        if hi > 9 || lo > 9 {
            return Err(format!("非法 BCD 字节 {b:#04x}"));
        }
        mag = mag
            .checked_mul(100)
            .and_then(|v| v.checked_add(u64::from(hi) * 10 + u64::from(lo)))
            .ok_or_else(|| "BCD 数值溢出".to_string())?;
    }
    let value = mag as f64 / 10f64.powi(i32::from(decimals));
    Ok(if negative { -value } else { value })
}

fn decode_digits(data: &[u8]) -> Result<String, String> {
    let mut be = data.to_vec();
    be.reverse();
    let mut out = String::with_capacity(be.len() * 2);
    for b in be {
        let hi = b >> 4;
        let lo = b & 0x0F;
        if hi > 9 || lo > 9 {
            return Err(format!("非法 BCD 字节 {b:#04x}"));
        }
        out.push_str(&format!("{b:02X}"));
    }
    Ok(out)
}

fn decode_ascii(data: &[u8]) -> Result<String, String> {
    if !data.is_ascii() {
        return Err("ASCII 数据包含非 ASCII 字节".to_string());
    }
    let s = std::str::from_utf8(data).map_err(|e| format!("ASCII 解码失败: {e}"))?;
    Ok(s.trim_end_matches(['\0', ' ']).to_string())
}

fn numeric_to_sample(value: f64, kind: ValueKind) -> Result<SampleValue, String> {
    if !value.is_finite() {
        return Err("解码结果不是有限数值".to_string());
    }
    match kind {
        ValueKind::Float => Ok(SampleValue::Float(value)),
        ValueKind::Int => {
            if value.fract() != 0.0 || value < i64::MIN as f64 || value > i64::MAX as f64 {
                return Err(format!("数值 {value} 不能无损转换为整数"));
            }
            Ok(SampleValue::Int(value as i64))
        }
        ValueKind::UInt => {
            if value.fract() != 0.0 || value < 0.0 || value >= u64::MAX as f64 {
                return Err(format!("数值 {value} 不能无损转换为无符号整数"));
            }
            Ok(SampleValue::UInt(value as u64))
        }
        ValueKind::Str => Ok(SampleValue::Str(format!("{value}"))),
    }
}

fn sample_to_f64(value: &SampleValue) -> Result<f64, String> {
    let f = match value {
        SampleValue::Float(v) => *v,
        SampleValue::Int(v) => *v as f64,
        SampleValue::UInt(v) => *v as f64,
        SampleValue::Str(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("写值 '{s}' 不是数字"))?,
        SampleValue::Bool(_) => return Err("DL/T 645 数值点不接受布尔写值".to_string()),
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

    fn spec(raw: &str, ty: &str) -> PointSpec {
        parse_with_fallback(raw, ty).expect("地址应合法")
    }

    #[test]
    fn parses_supported_di_families_and_types() {
        let energy = spec("dlt645:00010000:f32", "");
        assert_eq!(energy.di.to_string(), "00010000");
        assert_eq!(energy.di.wire(), [0x00, 0x00, 0x01, 0x00]);
        assert!(matches!(
            energy.format,
            Format::Bcd {
                bytes: 4,
                decimals: 2,
                signed: false
            }
        ));
        assert!(!energy.writable);

        let voltage = spec("02010100", "f32");
        assert_eq!(voltage.output, ValueKind::Float);
        assert_eq!(voltage.format.width(), 2);
        assert_eq!(voltage.di.wire(), [0x00, 0x01, 0x01, 0x02]);

        let current = spec("02020100", "f32");
        assert!(matches!(
            current.format,
            Format::Bcd {
                bytes: 3,
                decimals: 3,
                signed: true
            }
        ));

        let freq = spec("02800002", "f32");
        assert!(matches!(
            freq.format,
            Format::Bcd {
                bytes: 2,
                decimals: 2,
                signed: false
            }
        ));

        let meter = spec("04000402", "str");
        assert!(matches!(meter.format, Format::BcdDigits { bytes: 6 }));
        assert_eq!(meter.output, ValueKind::Str);

        let demand = spec("01010000", "str");
        assert_eq!(demand.format, Format::DemandTime);
        let demand_num = spec("01010000", "f32");
        assert_eq!(demand_num.output, ValueKind::Float);

        let period = spec("04000103", "u16");
        assert!(period.writable);
        assert_eq!(period.output, ValueKind::UInt);
        assert_eq!(period.format.width(), 1);
    }

    #[test]
    fn rejects_unknown_block_and_incompatible_types() {
        assert!(
            parse_with_fallback("000100FF", "f32").is_err(),
            "FF 数据块不支持"
        );
        assert!(parse_with_fallback("99000000", "f32").is_err(), "未知 DI3");
        assert!(
            parse_with_fallback("00010000:u32", "").is_err(),
            "带小数 DI 不接受整型"
        );
        assert!(
            parse_with_fallback("02020100:u32", "").is_err(),
            "有符号 DI 不接受无符号"
        );
        assert!(
            parse_with_fallback("02010100:str", "").is_err(),
            "数值 DI 不接受 str"
        );
        assert!(
            parse_with_fallback("04000402:f32", "").is_err(),
            "表号必须 str"
        );
        assert!(parse_with_fallback("04000103:u16:extra", "").is_err());
        assert!(parse_with_fallback("", "f32").is_err());
        assert!(parse_with_fallback("02010100", "bool").is_err());
    }

    #[test]
    fn decodes_energy_voltage_current_and_frequency() {
        let energy = spec("00010000", "f32");
        // 123456.78 -> 78 56 34 12（线序）.
        let got = energy.decode(&[0x78, 0x56, 0x34, 0x12]).unwrap();
        assert_eq!(got, SampleValue::Float(123456.78));

        let voltage = spec("02010100", "f32");
        // 220.5 -> 2205 -> be 22 05 -> wire 05 22.
        let got = voltage.decode(&[0x05, 0x22]).unwrap();
        assert_eq!(got, SampleValue::Float(220.5));

        let current = spec("02020100", "f32");
        // -12.345 -> be 81 23 45 -> wire 45 23 81.
        let got = current.decode(&[0x45, 0x23, 0x81]).unwrap();
        assert_eq!(got, SampleValue::Float(-12.345));

        let freq = spec("02800002", "f32");
        // 50.00 -> 5000 -> be 50 00 -> wire 00 50.
        let got = freq.decode(&[0x00, 0x50]).unwrap();
        assert_eq!(got, SampleValue::Float(50.0));
    }

    #[test]
    fn decodes_address_ascii_and_demand_time() {
        let meter = spec("04000402", "");
        let wire = [0x12, 0x90, 0x78, 0x56, 0x34, 0x12];
        assert_eq!(
            meter.decode(&wire).unwrap(),
            SampleValue::Str("123456789012".to_string())
        );

        let asset = spec("04000403", "");
        let raw = b"SIM-645 \0\0\0\0";
        let mut ascii = raw.to_vec();
        ascii.resize(32, 0);
        assert_eq!(
            asset.decode(&ascii).unwrap(),
            SampleValue::Str("SIM-645".to_string())
        );

        // 12.3456 (3B) + 2612161930 (5B), both wire little-endian BCD.
        let mut data = vec![0x56, 0x34, 0x12];
        data.extend_from_slice(&[0x30, 0x19, 0x16, 0x12, 0x26]);
        let as_str = spec("01010000", "str");
        assert_eq!(
            as_str.decode(&data).unwrap(),
            SampleValue::Str("12.3456,2612161930".to_string())
        );
        let as_num = spec("01010000", "f32");
        assert_eq!(as_num.decode(&data).unwrap(), SampleValue::Float(12.3456));
    }

    #[test]
    fn encode_write_roundtrips_and_enforces_ranges() {
        let period = spec("04000103", "u16");
        let bytes = period.encode_write(&SampleValue::Int(15)).unwrap();
        assert_eq!(bytes, vec![0x15]);
        assert_eq!(period.decode(&bytes).unwrap(), SampleValue::UInt(15));
        assert!(
            period.encode_write(&SampleValue::Int(256)).is_err(),
            "1 字节 BCD 上限 99"
        );

        let current = spec("02020100", "f32");
        assert!(!current.writable);
        assert!(current.encode_write(&SampleValue::Float(1.0)).is_err());

        // 有符号 3 字节（6 位 BCD）可放 -12.345；2 字节 PF 只能到 ±7.999。
        let signed = PointSpec {
            di: DataId::parse_hex("02000600").unwrap(),
            format: Format::Bcd {
                bytes: 3,
                decimals: 3,
                signed: true,
            },
            writable: true,
            output: ValueKind::Float,
        };
        let bytes = signed.encode_write(&SampleValue::Float(-12.345)).unwrap();
        assert_eq!(bytes, vec![0x45, 0x23, 0x81]);
        assert_eq!(signed.decode(&bytes).unwrap(), SampleValue::Float(-12.345));
        assert!(signed.encode_write(&SampleValue::Float(800.0)).is_err());
        assert!(signed.encode_write(&SampleValue::Float(1.2345)).is_err());

        // 无符号 4 字节 123456.78 与 BCD 规格图 9 一致。
        let energy = PointSpec {
            di: DataId::parse_hex("00010000").unwrap(),
            format: Format::Bcd {
                bytes: 4,
                decimals: 2,
                signed: false,
            },
            writable: true,
            output: ValueKind::Float,
        };
        let bytes = energy.encode_write(&SampleValue::Float(123456.78)).unwrap();
        assert_eq!(bytes, vec![0x78, 0x56, 0x34, 0x12]);
        let wire: Vec<u8> = bytes.iter().map(|b| b.wrapping_add(0x33)).collect();
        assert_eq!(wire, vec![0xAB, 0x89, 0x67, 0x45]);
    }
}
