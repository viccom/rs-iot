//! 入站 ASDU → 点更新 / 命令回执；点表地址 `iec101:{ca}:{ioa}:{type}`。
//!
//! 地址语法与 `iec104Client` **完全一致**（sp/dp/st/bo/na/nb/nc），便于同一份
//! 物模型在 104/101 间切换；解码口径也保持一致（归一化值 /32767，质量位 IV=1
//! 投 Null）。101 与 104 的差别只在链路层（FT1.2 非平衡）与 ASDU 宽度。

use iec60870::asdu::{CaWidth, CotWidth, IoaWidth, Profile};
use iec60870::types::{Cause, TypeId};
use iec60870::{Asdu, Objects};
use serde_json::Value as Json;

/// 入站事件。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    /// 遥测/遥信点更新。
    Point(PointUpdate),
    /// 命令确认（COT=7/9/10 或 44–47 的负向伪 cause）。
    CommandAck(CommandAck),
    /// 对时确认（C_CS_NA_1 的 COT=7 回显）。
    ClockAck {
        /// 公共地址。
        ca: u16,
        /// P/N 位：true = 对端拒绝。
        negative: bool,
    },
    /// 总召激活确认（C_IC_NA_1 COT=7）。
    GiCon {
        /// 公共地址。
        ca: u16,
        /// P/N 位：true = 对端拒绝。
        negative: bool,
    },
    /// 总召结束（C_IC_NA_1 COT=10）。
    GiTerminated {
        /// 公共地址。
        ca: u16,
    },
}

/// 一个点更新。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PointUpdate {
    pub(crate) ca: u16,
    pub(crate) ioa: u32,
    pub(crate) tid: TypeId,
    pub(crate) value: Json,
    pub(crate) cot: Cause,
    /// 质量位无效（`IV=1`）：值不可信，投递时降为 `Null`（框架 F-3）。
    pub(crate) invalid: bool,
}

/// 命令确认。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CommandAck {
    pub(crate) ca: u16,
    pub(crate) ioa: u32,
    /// COT 的 cause（7=ActCon / 9=DeactCon / 10=ActTerm / 44–47=负向伪 cause）。
    pub(crate) cause: u8,
    /// P/N 位。
    pub(crate) negative: bool,
}

/// 点表地址与匹配键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointAddr {
    pub(crate) ca: u16,
    pub(crate) ioa: u32,
    pub(crate) kind: PointType,
}

impl PointAddr {
    #[cfg(test)]
    pub(crate) fn key(self) -> (u16, u32, TypeId) {
        (self.ca, self.ioa, self.kind.type_id())
    }
}

/// 点表类型（`sp`/`dp`/`st`/`bo`/`na`/`nb`/`nc`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PointType {
    Sp,
    Dp,
    St,
    Bo,
    Na,
    Nb,
    Nc,
}

impl PointType {
    pub(crate) fn type_id(self) -> TypeId {
        match self {
            Self::Sp => TypeId::M_SP_NA_1,
            Self::Dp => TypeId::M_DP_NA_1,
            Self::St => TypeId::M_ST_NA_1,
            Self::Bo => TypeId::M_BO_NA_1,
            Self::Na => TypeId::M_ME_NA_1,
            Self::Nb => TypeId::M_ME_NB_1,
            Self::Nc => TypeId::M_ME_NC_1,
        }
    }
}

/// 构造 101 的 ASDU 宽度 profile。
///
/// **必须显式构造**：`Profile::IEC101` 默认 COT1/CA1/IOA2，而 simulator 与
/// 多数现场设备用 COT2/CA1/IOA3（§2.5 的误诊就是漏了这一项）。编解码共用
/// 同一个 profile，否则同一批字节会静默错位。
pub(crate) fn profile_of(cot_width: u8, ca_width: u8, ioa_width: u8) -> Result<Profile, String> {
    let cot = match cot_width {
        1 => CotWidth::One,
        2 => CotWidth::Two,
        other => return Err(format!("cot_width={other} 非法（只支持 1/2）")),
    };
    let ca = match ca_width {
        1 => CaWidth::One,
        2 => CaWidth::Two,
        other => return Err(format!("ca_width={other} 非法（只支持 1/2）")),
    };
    let ioa = match ioa_width {
        1 => IoaWidth::One,
        2 => IoaWidth::Two,
        3 => IoaWidth::Three,
        other => return Err(format!("ioa_width={other} 非法（只支持 1/2/3）")),
    };
    Ok(Profile::IEC101.with_cot(cot).with_ca(ca).with_ioa(ioa))
}

/// 解析 `iec101:{ca}:{ioa}:{type}`（前缀可省）。
pub(crate) fn parse(raw: &str) -> Result<PointAddr, String> {
    let raw = raw.trim();
    let rest = raw.strip_prefix("iec101:").unwrap_or(raw);
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 3 {
        return Err(format!(
            "IEC101 地址 '{raw}' 应为 {{ca}}:{{ioa}}:{{type}}（形如 iec101:1:100:nc）"
        ));
    }
    let ca: u16 = parts[0]
        .trim()
        .parse()
        .map_err(|_| format!("IEC101 地址 '{raw}' 的 ca '{}' 非法", parts[0]))?;
    let ioa: u32 = parts[1]
        .trim()
        .parse()
        .map_err(|_| format!("IEC101 地址 '{raw}' 的 ioa '{}' 非法", parts[1]))?;
    if ioa > 0x00FF_FFFF {
        return Err(format!("IEC101 地址 '{raw}' 的 ioa 超出 3 字节范围"));
    }
    let kind = match parts[2].trim().to_ascii_lowercase().as_str() {
        "sp" => PointType::Sp,
        "dp" => PointType::Dp,
        "st" => PointType::St,
        "bo" => PointType::Bo,
        "na" => PointType::Na,
        "nb" => PointType::Nb,
        "nc" => PointType::Nc,
        other => {
            return Err(format!(
                "不支持的 IEC101 类型 '{other}'（支持 sp/dp/st/bo/na/nb/nc）"
            ))
        }
    };
    Ok(PointAddr { ca, ioa, kind })
}

/// 入站 ASDU → 事件列表；不支持的 type 返回空（不 panic）。
pub(crate) fn to_updates(a: &Asdu) -> Vec<Event> {
    let cot = a.cot.cause;
    match &a.objects {
        Objects::SinglePoint(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.ioa.0,
                    Json::Bool(o.element.value()),
                    o.element.quality().is_invalid(),
                )
            })
            .collect(),
        Objects::DoublePoint(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.ioa.0,
                    Json::from(o.element.value() as u8),
                    o.element.quality().is_invalid(),
                )
            })
            .collect(),
        Objects::StepPosition(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.ioa.0,
                    Json::from(i64::from(o.element.value)),
                    o.element.quality.is_invalid(),
                )
            })
            .collect(),
        Objects::Bitstring(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.ioa.0,
                    Json::from(o.element.value),
                    o.element.quality.is_invalid(),
                )
            })
            .collect(),
        Objects::MeasuredNormalized(objs) => objs
            .iter()
            .map(|o| {
                // 与 104 同一口径：满量程 32767（不是 32768），整数值可往返。
                let scaled = f64::from(o.element.value.0) / 32767.0;
                point(
                    a,
                    o.ioa.0,
                    Json::from(scaled),
                    o.element.quality.is_invalid(),
                )
            })
            .collect(),
        Objects::MeasuredScaled(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.ioa.0,
                    Json::from(i64::from(o.element.value)),
                    o.element.quality.is_invalid(),
                )
            })
            .collect(),
        Objects::MeasuredFloat(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.ioa.0,
                    Json::from(f64::from(o.element.value)),
                    o.element.quality.is_invalid(),
                )
            })
            .collect(),
        // 命令确认：七类命令（45–51）的确认 ASDU 都按 (ca, ioa) 归一。
        // 负向确认的 cause 是 44–47（伪 cause），positive 是 7/9/10。
        Objects::SingleCommand(objs) => acks(a, objs.iter().map(|o| o.ioa.0)),
        Objects::DoubleCommand(objs) => acks(a, objs.iter().map(|o| o.ioa.0)),
        Objects::StepCommand(objs) => acks(a, objs.iter().map(|o| o.ioa.0)),
        Objects::SetpointNormalized(objs) => acks(a, objs.iter().map(|o| o.ioa.0)),
        Objects::SetpointScaled(objs) => acks(a, objs.iter().map(|o| o.ioa.0)),
        Objects::SetpointFloat(objs) => acks(a, objs.iter().map(|o| o.ioa.0)),
        Objects::BitstringCommand(objs) => acks(a, objs.iter().map(|o| o.ioa.0)),
        Objects::Interrogation(_) => match cot.value() {
            7 => vec![Event::GiCon {
                ca: a.common_address.0,
                negative: a.cot.negative,
            }],
            10 => vec![Event::GiTerminated {
                ca: a.common_address.0,
            }],
            _ => Vec::new(),
        },
        Objects::ClockSync(_) if cot.value() == 7 => vec![Event::ClockAck {
            ca: a.common_address.0,
            negative: a.cot.negative,
        }],
        _ => Vec::new(),
    }
}

/// 命令确认 → `CommandAck` 事件。
fn acks(a: &Asdu, ioas: impl Iterator<Item = u32>) -> Vec<Event> {
    ioas.map(|ioa| {
        Event::CommandAck(CommandAck {
            ca: a.common_address.0,
            ioa,
            cause: a.cot.cause.value(),
            negative: a.cot.negative,
        })
    })
    .collect()
}

/// 组装一个点更新（统一带上 CA 与 COT）。
fn point(a: &Asdu, ioa: u32, value: Json, invalid: bool) -> Event {
    Event::Point(PointUpdate {
        ca: a.common_address.0,
        ioa,
        tid: a.type_id(),
        value,
        cot: a.cot.cause,
        invalid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_point_addr_and_build_key() {
        let p = parse("iec101:1:100:nc").unwrap();
        assert_eq!(p.key(), (1, 100, TypeId::M_ME_NC_1));
        let p2 = parse("iec101:1:7:sp").unwrap();
        assert_eq!(p2.key().2, TypeId::M_SP_NA_1);
        assert_eq!(parse("iec101:1:200:nb").unwrap().key().2, TypeId::M_ME_NB_1);
        assert_eq!(
            parse("1:0:dp").unwrap().key().2,
            TypeId::M_DP_NA_1,
            "前缀可省"
        );
    }

    #[test]
    fn parse_point_addr_rejects_unknown_type() {
        assert!(parse("iec101:1:100:zz").is_err());
        assert!(parse("iec101:1:100").is_err(), "缺类型段");
        assert!(parse("iec101:1:16777216:nc").is_err(), "ioa 超 3 字节");
        assert!(parse("iec101:1:1000000:nc:extra").is_err(), "段数过多");
    }

    #[test]
    fn profile_defaults_to_simulator_widths() {
        let p = profile_of(2, 1, 3).unwrap();
        assert_eq!(p.cot, CotWidth::Two);
        assert_eq!(p.ca, CaWidth::One);
        assert_eq!(p.ioa, IoaWidth::Three);
        assert_eq!(p.header_len(), 5, "TI+VSQ + COT2 + CA1");
    }

    #[test]
    fn profile_rejects_bad_widths() {
        assert!(profile_of(0, 1, 3).is_err());
        assert!(profile_of(3, 1, 3).is_err());
        assert!(profile_of(2, 0, 3).is_err());
        assert!(profile_of(2, 1, 4).is_err());
    }
}
