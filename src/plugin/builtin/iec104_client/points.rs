//! 入站 ASDU → 点更新 / 命令回执；点表地址 `iec104:{ca}:{ioa}:{type}`。

use iec104::asdu::Asdu;
use iec104::cot::Cot;
use iec104::types::information_elements::{Dpi, Spi};
use iec104::types::InformationObjects;
use iec104::types_id::TypeId;
use serde_json::Value as Json;

/// 入站事件。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    /// 遥测/遥信点更新。
    Point(PointUpdate),
    /// 遥控/设定值确认（COT=7）。
    CommandAck(CommandAck),
}

/// 一个点更新。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PointUpdate {
    pub(crate) ca: u16,
    pub(crate) ioa: u32,
    pub(crate) tid: TypeId,
    pub(crate) value: Json,
    pub(crate) cot: Cot,
    /// 质量位无效（`IV=1`）：值不可信，投递时降为 `Null`（框架 F-3）。
    pub(crate) invalid: bool,
}

/// 命令确认。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CommandAck {
    pub(crate) ca: u16,
    pub(crate) ioa: u32,
    pub(crate) ok: bool,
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

/// 解析 `iec104:{ca}:{ioa}:{type}`（前缀可省）。
pub(crate) fn parse(raw: &str) -> Result<PointAddr, String> {
    let raw = raw.trim();
    let rest = raw.strip_prefix("iec104:").unwrap_or(raw);
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 3 {
        return Err(format!(
            "IEC104 地址 '{raw}' 应为 {{ca}}:{{ioa}}:{{type}}（形如 iec104:1:100:nc）"
        ));
    }
    let ca: u16 = parts[0]
        .trim()
        .parse()
        .map_err(|_| format!("IEC104 地址 '{raw}' 的 ca '{}' 非法", parts[0]))?;
    let ioa: u32 = parts[1]
        .trim()
        .parse()
        .map_err(|_| format!("IEC104 地址 '{raw}' 的 ioa '{}' 非法", parts[1]))?;
    if ioa > 0x00FF_FFFF {
        return Err(format!("IEC104 地址 '{raw}' 的 ioa 超出 3 字节范围"));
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
                "不支持的 IEC104 类型 '{other}'（支持 sp/dp/st/bo/na/nb/nc）"
            ))
        }
    };
    Ok(PointAddr { ca, ioa, kind })
}

/// 入站 ASDU → 事件列表；不支持的 type 返回空（不 panic）。
pub(crate) fn to_updates(a: &Asdu) -> Vec<Event> {
    let ack = matches!(
        a.cot,
        Cot::ActivationConfirmation | Cot::DeactivationConfirmation
    );
    match &a.information_objects {
        InformationObjects::MSpNa1(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.address,
                    Json::Bool(matches!(o.object.siq.spi, Spi::On)),
                    o.object.siq.iv,
                )
            })
            .collect(),
        InformationObjects::MDpNa1(objs) => objs
            .iter()
            .map(|o| {
                let v = match o.object.diq.dpi {
                    Dpi::Indeterminate => 0u8,
                    Dpi::Off => 1,
                    Dpi::On => 2,
                    Dpi::Invalid => 3,
                };
                point(a, o.address, Json::from(v), o.object.diq.iv)
            })
            .collect(),
        InformationObjects::MStNa1(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.address,
                    Json::from(i64::from(o.object.vti.value)),
                    o.object.vti.qds.iv,
                )
            })
            .collect(),
        InformationObjects::MBoNa1(objs) => objs
            .iter()
            .map(|o| point(a, o.address, Json::from(o.object.bsi), o.object.qds.iv))
            .collect(),
        InformationObjects::MMeNa1(objs) => objs
            .iter()
            .map(|o| {
                // IEC 60870-5-101 §7.2.6.3：归一化值范围 −1 .. +1−2⁻¹⁵，
                // 满量程是 32767（不是 32768）——否则整数值不保证往返。
                let scaled = f64::from(o.object.nva) / 32767.0;
                point(a, o.address, Json::from(scaled), o.object.qds.iv)
            })
            .collect(),
        InformationObjects::MMeNb1(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.address,
                    Json::from(i64::from(o.object.sva)),
                    o.object.qds.iv,
                )
            })
            .collect(),
        InformationObjects::MMeNc1(objs) => objs
            .iter()
            .map(|o| {
                point(
                    a,
                    o.address,
                    Json::from(f64::from(o.object.value)),
                    o.object.qds.iv,
                )
            })
            .collect(),
        // 命令回执：七种命令形状（45/46/47/48/49/50/51）的确认 ASDU 都按
        // (ca, ioa) 归一成 CommandAck。缺任一形状都会让对应命令等不到确认
        // 而误报 io_timeout——看起来像「对端不响应」，实际是没接线。
        InformationObjects::CScNa1(objs) if ack => acks(a, objs.iter().map(|o| o.address)),
        InformationObjects::CdcNa1(objs) if ack => acks(a, objs.iter().map(|o| o.address)),
        InformationObjects::CrcNa1(objs) if ack => acks(a, objs.iter().map(|o| o.address)),
        InformationObjects::CSeNa1(objs) if ack => acks(a, objs.iter().map(|o| o.address)),
        InformationObjects::CSeNb1(objs) if ack => acks(a, objs.iter().map(|o| o.address)),
        InformationObjects::CSeNc1(objs) if ack => acks(a, objs.iter().map(|o| o.address)),
        InformationObjects::CBoNa1(objs) if ack => acks(a, objs.iter().map(|o| o.address)),
        _ => Vec::new(),
    }
}

/// 命令确认 → `CommandAck` 事件（按对端 P/N 位判定业务成败）。
fn acks(a: &Asdu, ioas: impl Iterator<Item = u32>) -> Vec<Event> {
    ioas.map(|ioa| {
        Event::CommandAck(CommandAck {
            ca: a.address_field,
            ioa,
            ok: !a.negative,
        })
    })
    .collect()
}

/// 组装一个点更新（统一带上 CA 与 COT）。
fn point(a: &Asdu, ioa: u32, value: Json, invalid: bool) -> Event {
    Event::Point(PointUpdate {
        ca: a.address_field,
        ioa,
        tid: a.type_id,
        value,
        cot: a.cot,
        invalid,
    })
}

#[cfg(test)]
mod tests {
    use super::super::asdu::interrogation_asdu;
    use super::*;
    use iec104::cot::Cot;
    use iec104::types::InformationObjects;
    use iec104::types_id::TypeId;

    #[test]
    fn parse_point_addr_and_build_key() {
        let p = parse("iec104:1:100:nc").unwrap();
        assert_eq!(p.key(), (1, 100, TypeId::M_ME_NC_1));
        let p2 = parse("iec104:1:7:sp").unwrap();
        assert_eq!(p2.key().2, TypeId::M_SP_NA_1);
        assert_eq!(parse("iec104:1:200:nb").unwrap().key().2, TypeId::M_ME_NB_1);
        assert_eq!(
            parse("1:0:dp").unwrap().key().2,
            TypeId::M_DP_NA_1,
            "前缀可省"
        );
    }

    #[test]
    fn parse_point_addr_rejects_unknown_type() {
        assert!(parse("iec104:1:100:zz").is_err());
        assert!(parse("iec104:1:100").is_err(), "缺类型段");
        assert!(parse("iec104:1:16777216:nc").is_err(), "ioa 超 3 字节");
        assert!(parse("iec104:1:1000000:nc:extra").is_err(), "段数过多");
    }

    #[test]
    fn decode_single_point_update() {
        // M_SP_NA_1(1) VSQ=1 COT=3(自发) OA=0 CA=1 IOA=7(LE) SIQ=0x01
        let raw = [1u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x07, 0x00, 0x00, 0x01];
        let a = Asdu::parse(&raw).unwrap();
        assert_eq!(
            to_updates(&a),
            vec![Event::Point(PointUpdate {
                ca: 1,
                ioa: 7,
                tid: TypeId::M_SP_NA_1,
                value: serde_json::json!(true),
                invalid: false,
                cot: Cot::SpontaneousData,
            })]
        );
    }

    #[test]
    fn decode_measured_value_f32_update() {
        // M_ME_NC_1(13) COT=3 IOA=100 value=1234.0(LE) QDS=0
        let mut raw = vec![13u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x64, 0x00, 0x00];
        raw.extend_from_slice(&1234.0f32.to_le_bytes());
        raw.push(0);
        let a = Asdu::parse(&raw).unwrap();
        assert_eq!(
            to_updates(&a),
            vec![Event::Point(PointUpdate {
                ca: 1,
                ioa: 100,
                tid: TypeId::M_ME_NC_1,
                value: serde_json::json!(1234.0),
                invalid: false,
                cot: Cot::SpontaneousData,
            })]
        );
    }

    #[test]
    fn decode_ignores_unsupported_types_without_panicking() {
        // M_IT_NA_1(15) 累计量 —— 监视方向未接线（位串 7 自 T17 起已支持）
        let raw = [
            15u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0, 0, 0, 0, 0,
        ];
        let a = Asdu::parse(&raw).unwrap();
        assert_eq!(a.type_id, TypeId::M_IT_NA_1);
        assert!(to_updates(&a).is_empty(), "未支持类型必须返回空");
    }

    #[test]
    fn decode_bitstring_update() {
        // M_BO_NA_1(7) IOA=80 BSI=0x923456F8 (LE: F8 56 34 92) QDS=0
        let raw = [
            7u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x50, 0x00, 0x00, 0xF8, 0x56, 0x34, 0x92, 0x00,
        ];
        let a = Asdu::parse(&raw).unwrap();
        assert_eq!(
            to_updates(&a),
            vec![Event::Point(PointUpdate {
                ca: 1,
                ioa: 80,
                tid: TypeId::M_BO_NA_1,
                value: serde_json::json!(0x9234_56F8u32),
                invalid: false,
                cot: Cot::SpontaneousData,
            })]
        );
    }

    #[test]
    fn decode_nb_and_na_are_supported() {
        // M_ME_NB_1(11) IOA=50 sva=-2 QDS=0
        let raw = [
            11u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0xFE, 0xFF, 0x00,
        ];
        let a = Asdu::parse(&raw).unwrap();
        assert_eq!(
            to_updates(&a),
            vec![Event::Point(PointUpdate {
                ca: 1,
                ioa: 50,
                tid: TypeId::M_ME_NB_1,
                value: serde_json::json!(-2),
                invalid: false,
                cot: Cot::SpontaneousData,
            })]
        );

        // M_ME_NA_1(9) IOA=51 nva=16384 → 16384/32767（归一化，满量程 32767）
        let raw = [
            9u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x33, 0x00, 0x00, 0x00, 0x40, 0x00,
        ];
        let a = Asdu::parse(&raw).unwrap();
        let ups = to_updates(&a);
        let Event::Point(p) = &ups[0] else { panic!() };
        assert_eq!(p.tid, TypeId::M_ME_NA_1);
        let v = p.value.as_f64().unwrap();
        assert!(
            (v - 16384.0 / 32767.0).abs() < 1e-12,
            "归一化值必须按 /32767，实际 {v}"
        );
    }

    fn ack_asdu(tid: TypeId, negative: bool) -> Asdu {
        let mut raw = vec![
            tid as u8,
            0x01,
            if negative { 0x47 } else { 0x07 },
            0x00,
            0x01,
            0x00,
        ];
        match tid {
            TypeId::C_SC_NA_1 => raw.extend([0x07, 0x00, 0x00, 0x01]),
            TypeId::C_DC_NA_1 => raw.extend([0x09, 0x00, 0x00, 0x02]),
            TypeId::C_RC_NA_1 => raw.extend([0x0B, 0x00, 0x00, 0x02]),
            TypeId::C_SE_NA_1 => {
                raw.extend([0x0C, 0x00, 0x00]);
                raw.extend(16384i16.to_le_bytes());
                raw.push(0);
            }
            TypeId::C_SE_NB_1 => {
                raw.extend([0x0D, 0x00, 0x00]);
                raw.extend((-1234i16).to_le_bytes());
                raw.push(0);
            }
            TypeId::C_SE_NC_1 => {
                raw.extend([0x05, 0x00, 0x00]);
                raw.extend(12.5f32.to_le_bytes());
                raw.push(0);
            }
            TypeId::C_BO_NA_1 => {
                raw.extend([0x0E, 0x00, 0x00]);
                raw.extend(0x9234_56F8u32.to_le_bytes());
            }
            _ => panic!("unsupported"),
        }
        Asdu::parse(&raw).unwrap()
    }

    #[test]
    fn invalid_quality_makes_point_null() {
        // R4：IV=1（无效）的点不能当正常值入库（框架 F-3：坏质量投 Null）。
        // M_SP_NA_1 SIQ = IV|NT|SB|BL|SPI → 0x81 = IV+On
        let raw = [1u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x07, 0x00, 0x00, 0x81];
        let a = Asdu::parse(&raw).unwrap();
        let ups = to_updates(&a);
        assert_eq!(ups.len(), 1);
        let Event::Point(p) = &ups[0] else { panic!() };
        assert!(
            p.invalid,
            "IV=1 的点必须标记 invalid，实际 value={:?}",
            p.value
        );
        // 好质量不受影响。
        let good = [1u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x07, 0x00, 0x00, 0x01];
        let a = Asdu::parse(&good).unwrap();
        let Event::Point(p) = &to_updates(&a)[0] else {
            panic!()
        };
        assert!(!p.invalid);
    }

    #[test]
    fn measured_value_bad_quality_is_invalid() {
        // M_ME_NC_1 + QDS.IV=1 → invalid。
        let mut raw = vec![13u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x64, 0x00, 0x00];
        raw.extend_from_slice(&1234.0f32.to_le_bytes());
        raw.push(0x80);
        let a = Asdu::parse(&raw).unwrap();
        let Event::Point(p) = &to_updates(&a)[0] else {
            panic!()
        };
        assert!(p.invalid, "QDS.IV=1 必须标记 invalid");
    }

    #[test]
    fn normalized_value_uses_32767_full_scale() {
        // R5：IEC 60870-5-101 归一化值范围 −1 .. +1−2⁻¹⁵，满量程对应 32767。
        // simulator 编码 nva = round(v × 32767)，解码必须用 /32767 才能往返。
        let mut raw = vec![9u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x33, 0x00, 0x00];
        raw.extend_from_slice(&32767i16.to_le_bytes());
        raw.push(0);
        let a = Asdu::parse(&raw).unwrap();
        let Event::Point(p) = &to_updates(&a)[0] else {
            panic!()
        };
        assert_eq!(
            p.value,
            serde_json::json!(1.0),
            "nva=32767 必须解码为 1.0（/32767），实际 {:?}",
            p.value
        );
    }

    #[test]
    fn activation_con_is_recognized() {
        let a = ack_asdu(TypeId::C_SC_NA_1, false);
        assert_eq!(
            to_updates(&a),
            vec![Event::CommandAck(CommandAck {
                ca: 1,
                ioa: 7,
                ok: true,
            })]
        );
        let a = ack_asdu(TypeId::C_SC_NA_1, true);
        assert_eq!(
            to_updates(&a),
            vec![Event::CommandAck(CommandAck {
                ca: 1,
                ioa: 7,
                ok: false,
            })]
        );
        let a = ack_asdu(TypeId::C_SE_NC_1, false);
        assert_eq!(
            to_updates(&a),
            vec![Event::CommandAck(CommandAck {
                ca: 1,
                ioa: 5,
                ok: true,
            })]
        );
    }

    /// 双点命令（TI 46）的回执必须归一成 CommandAck：漏掉这个形状时，
    /// `dp` 写会一路等到 io_timeout 才失败，看起来像「对端不响应」而不是没接线。
    #[test]
    fn double_command_con_is_recognized() {
        let a = ack_asdu(TypeId::C_DC_NA_1, false);
        assert_eq!(
            to_updates(&a),
            vec![Event::CommandAck(CommandAck {
                ca: 1,
                ioa: 9,
                ok: true,
            })]
        );
        let a = ack_asdu(TypeId::C_DC_NA_1, true);
        assert_eq!(
            to_updates(&a),
            vec![Event::CommandAck(CommandAck {
                ca: 1,
                ioa: 9,
                ok: false,
            })]
        );
    }

    /// 其余四种命令形状的回执同样必须归一成 CommandAck，否则对应写命令
    /// 只能等到 io_timeout 才失败。
    #[test]
    fn remaining_command_cons_are_recognized() {
        for (tid, ioa) in [
            (TypeId::C_RC_NA_1, 11),
            (TypeId::C_SE_NA_1, 12),
            (TypeId::C_SE_NB_1, 13),
            (TypeId::C_BO_NA_1, 14),
        ] {
            let a = ack_asdu(tid, false);
            assert_eq!(
                to_updates(&a),
                vec![Event::CommandAck(CommandAck {
                    ca: 1,
                    ioa,
                    ok: true
                })],
                "{tid:?} positive con"
            );
            let a = ack_asdu(tid, true);
            assert_eq!(
                to_updates(&a),
                vec![Event::CommandAck(CommandAck {
                    ca: 1,
                    ioa,
                    ok: false
                })],
                "{tid:?} negative con"
            );
        }
    }

    #[test]
    fn interrogation_act_con_yields_no_point_events() {
        // 总召确认（COT=7）不是点更新，也不是本客户端的命令回执。
        let mut a = interrogation_asdu(1);
        a.cot = Cot::ActivationConfirmation;
        let mut buf = Vec::new();
        a.to_bytes(&mut buf).unwrap();
        let parsed = Asdu::parse(&buf).unwrap();
        assert_eq!(parsed.type_id, TypeId::C_IC_NA_1);
        assert!(matches!(
            parsed.information_objects,
            InformationObjects::CIcNa1(_)
        ));
        assert!(to_updates(&parsed).is_empty());
    }
}
