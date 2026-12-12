//! DLMS 点表地址：`{class_id}:{obis}:{attr}`，OBIS 必须是六段规范形
//! `a-b:c.d.e*f`（不接受库的 `1.8.0` 简写——点表要求显式、无歧义）。

use dlms_cosem_kit::xdlms::AttributeDescriptor;
use dlms_cosem_kit::Obis;

/// 已解析的 DLMS 属性地址。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ObisAddr {
    pub(crate) class_id: u16,
    pub(crate) obis: Obis,
    pub(crate) attr: u8,
}

impl ObisAddr {
    pub(crate) fn descriptor(self) -> AttributeDescriptor {
        AttributeDescriptor::new(self.class_id, self.obis, self.attr as i8)
    }
}

/// 解析 `{class_id}:{obis}:{attr}`（例 `3:1-0:1.8.0*255:2`）。
pub(crate) fn parse(raw: &str) -> Result<ObisAddr, String> {
    let raw = raw.trim();
    let (head, attr_raw) = raw
        .rsplit_once(':')
        .ok_or_else(|| format!("DLMS 地址 '{raw}' 缺少 attr 段（形如 3:1-0:1.8.0*255:2）"))?;
    let (class_raw, obis_raw) = head
        .split_once(':')
        .ok_or_else(|| format!("DLMS 地址 '{raw}' 缺少 class_id 段（形如 3:1-0:1.8.0*255:2）"))?;
    let class_id: u16 = class_raw
        .trim()
        .parse()
        .map_err(|_| format!("DLMS 地址 '{raw}' 的 class_id '{class_raw}' 非法"))?;
    if class_id == 0 {
        return Err(format!("DLMS 地址 '{raw}' 的 class_id 不得为 0"));
    }
    let attr: u8 = attr_raw
        .trim()
        .parse()
        .map_err(|_| format!("DLMS 地址 '{raw}' 的 attr '{attr_raw}' 非法"))?;
    if !(1..=9).contains(&attr) {
        return Err(format!("DLMS 地址 '{raw}' 的 attr 必须 1..=9"));
    }
    let obis = parse_obis_strict(obis_raw.trim(), raw)?;
    Ok(ObisAddr {
        class_id,
        obis,
        attr,
    })
}

/// 严格六段 OBIS：必须恰好是 `a-b:c.d.e*f`，不接受库的 `1.8.0` 简写。
fn parse_obis_strict(raw: &str, whole: &str) -> Result<Obis, String> {
    let bad = || format!("DLMS 地址 '{whole}' 的 OBIS '{raw}' 必须是六段 a-b:c.d.e*f");
    let (a, rest) = raw.split_once('-').ok_or_else(bad)?;
    let (b, rest) = rest.split_once(':').ok_or_else(bad)?;
    let (c, rest) = rest.split_once('.').ok_or_else(bad)?;
    let (d, rest) = rest.split_once('.').ok_or_else(bad)?;
    let (e, f) = rest.split_once('*').ok_or_else(bad)?;
    let parse_u8 = |part: &str, name: &str| -> Result<u8, String> {
        part.trim().parse::<u8>().map_err(|_| {
            format!("DLMS 地址 '{whole}' 的 OBIS 段 {name}='{part}' 非法（需 0..=255）")
        })
    };
    Ok(Obis::new(
        parse_u8(a, "a")?,
        parse_u8(b, "b")?,
        parse_u8(c, "c")?,
        parse_u8(d, "d")?,
        parse_u8(e, "e")?,
        parse_u8(f, "f")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dlms_addr() {
        let a = parse("3:1-0:1.8.0*255:2").unwrap();
        assert_eq!(a.class_id, 3);
        assert_eq!(a.attr, 2);
        assert_eq!(a.obis, Obis::new(1, 0, 1, 8, 0, 255));
        assert_eq!(parse("1:0-0:96.3.10*255:2").unwrap().class_id, 1);
        assert_eq!(
            a.descriptor(),
            AttributeDescriptor::new(3, Obis::new(1, 0, 1, 8, 0, 255), 2),
            "descriptor 必须与地址一致"
        );
    }

    #[test]
    fn parse_dlms_addr_rejects_malformed() {
        assert!(parse("3:1.8.0:2").is_err(), "OBIS 六段缺一不可");
        assert!(parse("3:1-0:1.8.0*255:0").is_err(), "attr 必须 1..=9");
        assert!(parse("0:1-0:1.8.0*255:2").is_err(), "class_id 不得为 0");
        assert!(parse("3:1-0:1.8.0*256:2").is_err(), "OBIS 段超 u8");
        assert!(parse("3:1-0:1.8.0*255").is_err(), "缺 attr");
        assert!(parse("3::2").is_err(), "OBIS 空");
    }
}
