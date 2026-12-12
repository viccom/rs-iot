//! MELSEC 地址解析：`{device}{number}:{type}` 二段拆分。
//!
//! 设备号（含进制）交给 `plc-comm-slmp` 的 `SlmpAddress::parse`（Q 系列 X/Y/M 的进制
//! 随 profile 变化），本模块只负责把「设备地址」与「类型」分开并解释类型。

/// 点位值类型（解释 `ChildSpec.r#type`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// 16 位无符号字。
    U16,
    /// 16 位有符号字。
    I16,
    /// 32 位无符号双字。
    U32,
    /// 32 位有符号双字。
    I32,
    /// 32 位浮点双字。
    F32,
    /// 位设备。
    Bit,
}

/// 按**最后一个** `:` 切分设备地址与类型。
pub(crate) fn split(addr: &str) -> Result<(&str, &str), String> {
    let addr = addr.trim();
    let (device, ty) = addr
        .rsplit_once(':')
        .ok_or_else(|| format!("MELSEC 地址 '{addr}' 缺少类型段（形如 D100:u16）"))?;
    if device.trim().is_empty() || ty.trim().is_empty() {
        return Err(format!("MELSEC 地址 '{addr}' 的设备名或类型段为空"));
    }
    Ok((device.trim(), ty.trim()))
}

/// `ChildSpec.value` + `ChildSpec.r#type` 回退 →（设备地址, 类型）。
///
/// 与 modbus 同构：类型通常在地址尾段（`D100:u16`）；尾段缺失时回退用
/// `ChildSpec.r#type`（`f32`）。两者都缺则装配期报错，不猜类型。
#[must_use]
pub(crate) fn split_with_fallback<'a>(
    addr: &'a str,
    fallback: &'a str,
) -> Result<(&'a str, &'a str), String> {
    if addr.contains(':') {
        return split(addr);
    }
    let ty = fallback.trim();
    if ty.is_empty() {
        return Err(format!(
            "MELSEC 地址 '{addr}' 无类型段，且未声明 data_type（形如 D100:u16）"
        ));
    }
    Ok((addr.trim(), ty))
}

/// 解析类型串；不支持的类型在装配期报错。
pub(crate) fn parse_kind(ty: &str) -> Result<Kind, String> {
    match ty.trim().to_ascii_lowercase().as_str() {
        "u16" => Ok(Kind::U16),
        "i16" => Ok(Kind::I16),
        "u32" => Ok(Kind::U32),
        "i32" => Ok(Kind::I32),
        "f32" => Ok(Kind::F32),
        "bool" => Ok(Kind::Bit),
        other => Err(format!(
            "不支持的 MELSEC 类型 '{other}'（支持 u16/i16/u32/i32/f32/bool）"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_device_and_type() {
        assert_eq!(split("D100:u16").unwrap(), ("D100", "u16"));
        assert_eq!(split("M10:bool").unwrap(), ("M10", "bool"));
        assert_eq!(split("W1A0:i16").unwrap(), ("W1A0", "i16"));
    }

    #[test]
    fn split_rejects_missing_or_empty_type() {
        assert!(split("D100").is_err(), "缺类型段必须报错（不猜类型）");
        assert!(split("D100:").is_err());
        assert!(split(":u16").is_err());
    }

    #[test]
    fn parse_falls_back_to_declared_type_when_addr_has_no_type() {
        let (dev, ty) = split_with_fallback("D100", "f32").unwrap();
        assert_eq!((dev, ty), ("D100", "f32"));
        assert!(split_with_fallback("D100", "").is_err());
        assert_eq!(
            split_with_fallback("D100:u16", "f32").unwrap(),
            ("D100", "u16")
        );
    }

    #[test]
    fn kind_decides_read_api() {
        use Kind::*;
        assert_eq!(parse_kind("u16").unwrap(), U16);
        assert_eq!(parse_kind("i16").unwrap(), I16);
        assert_eq!(parse_kind("u32").unwrap(), U32);
        assert_eq!(parse_kind("f32").unwrap(), F32);
        assert_eq!(parse_kind("bool").unwrap(), Bit);
        assert!(parse_kind("string").is_err(), "首版不支持 string");
    }
}
