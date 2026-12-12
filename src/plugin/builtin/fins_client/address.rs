//! FINS 点表地址：`fins:{area}:{word}[.{bit}]:{type}`。

use omron_fins::MemoryArea;

/// 点位值类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    U16,
    I16,
    U32,
    I32,
    F32,
    Bit,
}

/// 已解析的 FINS 地址。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spec {
    pub(crate) area: MemoryArea,
    pub(crate) word: u16,
    pub(crate) bit: Option<u8>,
    pub(crate) kind: Kind,
}

/// 解析 `fins:{area}:{word}[.{bit}]:{type}`（`fins:` 前缀可省）。
pub(crate) fn parse(raw: &str) -> Result<Spec, String> {
    let raw = raw.trim();
    let rest = raw.strip_prefix("fins:").unwrap_or(raw);
    let mut it = rest.split(':');
    let area_raw = it.next().unwrap_or("");
    let word_raw = it
        .next()
        .ok_or_else(|| format!("FINS 地址 '{raw}' 缺少字地址段（形如 fins:DM:100:u16）"))?;
    let ty_raw = it
        .next()
        .ok_or_else(|| format!("FINS 地址 '{raw}' 缺少类型段（形如 fins:DM:100:u16）"))?;
    if it.next().is_some() {
        return Err(format!(
            "FINS 地址 '{raw}' 段数过多（形如 fins:DM:100:u16）"
        ));
    }
    if area_raw.trim().is_empty() || word_raw.trim().is_empty() || ty_raw.trim().is_empty() {
        return Err(format!("FINS 地址 '{raw}' 存在空段"));
    }
    let area = parse_area(area_raw)?;
    let (word, bit) = parse_word_bit(word_raw, raw)?;
    let kind = parse_kind(ty_raw)?;
    if let Some(b) = bit {
        if !area.supports_bit_access() {
            return Err(format!(
                "FINS 区 {area} 不支持位访问（DM 为字专用区，位点请用 CIO/WR/HR/AR）"
            ));
        }
        if kind != Kind::Bit {
            return Err(format!("FINS 地址 '{raw}' 带 bit 号，类型必须是 bool"));
        }
        if b > 15 {
            return Err(format!("FINS 地址 '{raw}' 的 bit 号必须 0..=15"));
        }
    } else if kind == Kind::Bit {
        return Err(format!(
            "FINS bool 点位必须带 bit 号（形如 fins:CIO:0.5:bool）: '{raw}'"
        ));
    }
    Ok(Spec {
        area,
        word,
        bit,
        kind,
    })
}

/// 类型段缺失时回退到 `ChildSpec.r#type`（形如 `fins:DM:100` + `u16`）。
pub(crate) fn parse_with_fallback(raw: &str, fallback: &str) -> Result<Spec, String> {
    match parse(raw) {
        Ok(spec) => Ok(spec),
        Err(e) => {
            let rest = raw.trim().strip_prefix("fins:").unwrap_or(raw.trim());
            let ty = fallback.trim();
            if rest.split(':').count() == 2 && !ty.is_empty() {
                parse(&format!("{}:{ty}", raw.trim()))
            } else {
                Err(e)
            }
        }
    }
}

/// 只解析定位段（区 + 字/位），不含类型；供原生命令按点表反查类型。
pub(crate) fn parse_locator(raw: &str) -> Result<(MemoryArea, u16, Option<u8>), String> {
    let raw = raw.trim();
    let rest = raw.strip_prefix("fins:").unwrap_or(raw);
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 2 {
        return Err(format!(
            "FINS 定位地址 '{raw}' 应为 {{area}}:{{word}}[.{{bit}}]（形如 fins:DM:100）"
        ));
    }
    if parts[0].trim().is_empty() || parts[1].trim().is_empty() {
        return Err(format!("FINS 定位地址 '{raw}' 存在空段"));
    }
    let area = parse_area(parts[0])?;
    let (word, bit) = parse_word_bit(parts[1], raw)?;
    Ok((area, word, bit))
}

fn parse_area(raw: &str) -> Result<MemoryArea, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "CIO" => Ok(MemoryArea::CIO),
        "WR" => Ok(MemoryArea::WR),
        "HR" => Ok(MemoryArea::HR),
        "DM" => Ok(MemoryArea::DM),
        "AR" => Ok(MemoryArea::AR),
        other => Err(format!("未知 FINS 区 '{other}'（支持 CIO/WR/HR/DM/AR）")),
    }
}

fn parse_word_bit(raw: &str, whole: &str) -> Result<(u16, Option<u8>), String> {
    let (word_s, bit_s) = match raw.trim().rsplit_once('.') {
        Some((w, b)) => (w.trim(), Some(b.trim())),
        None => (raw.trim(), None),
    };
    let word: u32 = word_s
        .parse()
        .map_err(|_| format!("FINS 地址 '{whole}' 的字地址 '{word_s}' 非法"))?;
    if word > u32::from(u16::MAX) {
        return Err(format!("FINS 地址 '{whole}' 的字地址超出 u16 范围"));
    }
    let bit = match bit_s {
        Some(b) => Some(
            b.parse::<u8>()
                .map_err(|_| format!("FINS 地址 '{whole}' 的 bit 号 '{b}' 非法"))?,
        ),
        None => None,
    };
    Ok((word as u16, bit))
}

fn parse_kind(raw: &str) -> Result<Kind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "u16" => Ok(Kind::U16),
        "i16" => Ok(Kind::I16),
        "u32" => Ok(Kind::U32),
        "i32" => Ok(Kind::I32),
        "f32" => Ok(Kind::F32),
        "bool" => Ok(Kind::Bit),
        other => Err(format!(
            "不支持的 FINS 类型 '{other}'（支持 u16/i16/u32/i32/f32/bool）"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;
    use MemoryArea::*;

    #[test]
    fn parse_fins_addr_word_bit_f32() {
        assert_eq!(
            parse("fins:DM:100:u16").unwrap(),
            Spec {
                area: DM,
                word: 100,
                bit: None,
                kind: U16
            }
        );
        assert_eq!(parse("fins:DM:110:f32").unwrap().kind, F32);
        assert_eq!(
            parse("fins:CIO:0.5:bool").unwrap(),
            Spec {
                area: CIO,
                word: 0,
                bit: Some(5),
                kind: Bit
            }
        );
        assert_eq!(parse("DM:7:i16").unwrap().area, DM, "前缀可省");
    }

    #[test]
    fn parse_fins_addr_rejects_dm_bit_and_bad_bit() {
        assert!(parse("fins:DM:3.1:bool").is_err(), "DM 字专用区不得位访问");
        assert!(parse("fins:CIO:0.16:bool").is_err(), "bit 必须 0..=15");
        assert!(parse("fins:XX:0:u16").is_err());
        assert!(parse("fins:CIO:0:bool").is_err(), "bool 必须带 bit 号");
        assert!(parse("fins:CIO:0.5:u16").is_err(), "bit 号只能配 bool");
        assert!(parse("fins:DM:65536:u16").is_err(), "word 超 u16");
    }

    #[test]
    fn parse_with_fallback_uses_declared_type_only_when_addr_lacks_it() {
        assert_eq!(parse_with_fallback("fins:DM:100", "u16").unwrap().kind, U16);
        assert_eq!(
            parse_with_fallback("fins:DM:110:f32", "u16").unwrap().kind,
            F32,
            "地址自带类型优先"
        );
        assert!(parse_with_fallback("fins:DM:100", "").is_err());
        assert!(
            parse_with_fallback("fins:DM:100:nope", "u16").is_err(),
            "自带非法类型不得被 fallback 掩盖"
        );
    }

    #[test]
    fn parse_locator_ignores_type_segment() {
        assert_eq!(parse_locator("fins:DM:100").unwrap(), (DM, 100, None));
        assert_eq!(parse_locator("CIO:0.5").unwrap(), (CIO, 0, Some(5)));
        assert!(parse_locator("fins:DM:100:u16").is_err());
    }
}
