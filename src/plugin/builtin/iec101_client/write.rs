//! 写命令的值语义与载荷构造。
//!
//! 口径与 `iec104Client` 一致（同一份点表在 104/101 间切换时行为不变）：
//! - `sp` 单点：true/false 或 0/1，编成 SCO；
//! - `dp` 双点：1=分 / 2=合（或 bool），0/3 是监视态，拒绝；
//! - `st` 步调节：1=减 / 2=增（或 bool），是**方向**不是位置；
//! - `na` 归一化：−1.0..=1.0 → NVA ×32767；
//! - `nb` 标度化：i16 整数；
//! - `nc` 短浮点：任意有限 f32；
//! - `bo` 位串：0..=u32::MAX（该类型无 S/E，SBO 时明确拒绝）。

use super::asdu;
use super::points::PointType;
use iec60870::asdu::Asdu;

/// 已按点位类型解析、可重复下发（select / execute）的命令载荷。
#[derive(Debug, Clone, Copy)]
pub(crate) enum CommandPayload {
    Single(bool),
    Double(bool),
    Step(bool),
    Bitstring(u32),
    Normalized(i16),
    Scaled(i16),
    Setpoint(f32),
}

impl CommandPayload {
    /// 按点位类型解析写值。
    pub(crate) fn parse(kind: PointType, value: &serde_json::Value) -> Result<Self, String> {
        match kind {
            PointType::Sp => json_bool(value).map(Self::Single),
            PointType::Dp => json_double_point(value).map(Self::Double),
            PointType::St => json_step_direction(value).map(Self::Step),
            PointType::Bo => json_bitstring(value).map(Self::Bitstring),
            PointType::Na => json_normalized(value).map(Self::Normalized),
            PointType::Nb => json_scaled(value).map(Self::Scaled),
            PointType::Nc => match value.as_f64() {
                Some(f) if f.is_finite() => Ok(Self::Setpoint(f as f32)),
                Some(f) => Err(format!("写值 {f} 不能写入 f32 设定值（非有限浮点）")),
                None => Err(format!("写值 {value} 不能写入 f32 设定值（需数值）")),
            },
        }
    }

    /// 该载荷是否有 S/E 位（位串命令没有）。
    pub(crate) fn supports_sbo(self) -> bool {
        !matches!(self, Self::Bitstring(_))
    }

    /// 构造一帧命令 ASDU；`select = true` 是 SBO 的 select 半程。
    pub(crate) fn build(self, ca: u16, ioa: u32, select: bool) -> Asdu {
        match self {
            Self::Single(on) => asdu::single_command(ca, ioa, on, select),
            Self::Double(on) => asdu::double_command(ca, ioa, on, select),
            Self::Step(up) => asdu::step_command(ca, ioa, up, select),
            Self::Bitstring(bits) => asdu::bitstring_command(ca, ioa, bits),
            Self::Normalized(nva) => asdu::normalized_setpoint(ca, ioa, nva, select),
            Self::Scaled(sva) => asdu::scaled_setpoint(ca, ioa, sva, select),
            Self::Setpoint(f) => asdu::setpoint_float(ca, ioa, f, select),
        }
    }
}

fn json_bool(v: &serde_json::Value) -> Result<bool, String> {
    if let Some(b) = v.as_bool() {
        return Ok(b);
    }
    if let Some(i) = v.as_i64() {
        return match i {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("写值 {other} 不能写入 bool 点位（只接受 0/1）")),
        };
    }
    Err(format!(
        "写值 {v} 不能写入 bool 点位（只接受 true/false 或 0/1）"
    ))
}

/// 双点命令值 → On/Off。0/3 是监视态，不是可命令状态（IEC 60870-5-101 §7.2.6.2）。
fn json_double_point(v: &serde_json::Value) -> Result<bool, String> {
    if let Some(b) = v.as_bool() {
        return Ok(b);
    }
    if let Some(n) = v.as_i64() {
        return match n {
            1 => Ok(false),
            2 => Ok(true),
            other => Err(format!(
                "写值 {other} 不能写入双点（dp）点位：只接受 1=分 / 2=合\
                 （或 true/false）；0=不确定、3=无效 是监视态，不可命令"
            )),
        };
    }
    Err(format!(
        "写值 {v} 不能写入双点（dp）点位（只接受 1/2 或 true/false）"
    ))
}

/// 步调节值 → 方向（true = 增）。RCS 1=减 / 2=增。
fn json_step_direction(v: &serde_json::Value) -> Result<bool, String> {
    if let Some(b) = v.as_bool() {
        return Ok(b);
    }
    if let Some(n) = v.as_i64() {
        return match n {
            1 => Ok(false),
            2 => Ok(true),
            other => Err(format!(
                "写值 {other} 不能作为步调节方向：只接受 1=减 / 2=增（或 true/false）；\
                 这不是位置目标值"
            )),
        };
    }
    Err(format!(
        "写值 {v} 不能作为步调节方向（只接受 1/2 或 true/false）"
    ))
}

/// 归一化设定值：−1.0 ..= 1.0 的工程值 → 线上 NVA（×32767）。
fn json_normalized(v: &serde_json::Value) -> Result<i16, String> {
    let Some(f) = v.as_f64() else {
        return Err(format!(
            "写值 {v} 不能写入归一化（na）点位（需 -1.0..=1.0 的数值）"
        ));
    };
    if !f.is_finite() {
        return Err(format!("写值 {f} 不是有限数值，不能写入归一化点位"));
    }
    if !(-1.0..=1.0).contains(&f) {
        return Err(format!(
            "写值 {f} 超出归一化范围 -1.0..=1.0（na 点位满量程即 ±1）"
        ));
    }
    Ok((f * f64::from(32_767)).round() as i16)
}

/// 标度化设定值：i16 整数，越界/小数一律拒绝。
fn json_scaled(v: &serde_json::Value) -> Result<i16, String> {
    let Some(f) = v.as_f64() else {
        return Err(format!(
            "写值 {v} 不能写入标度化（nb）点位（需 -32768..=32767 的整数）"
        ));
    };
    if !f.is_finite() || f.fract() != 0.0 {
        return Err(format!("写值 {f} 必须是整数才能写入标度化（nb）点位"));
    }
    if !(f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&f) {
        return Err(format!("写值 {f} 超出标度化（nb）点位范围 -32768..=32767"));
    }
    Ok(f as i16)
}

/// 位串写值：u32 位型（0..=4294967295）。
fn json_bitstring(v: &serde_json::Value) -> Result<u32, String> {
    let Some(n) = v.as_u64() else {
        return Err(format!(
            "写值 {v} 不能写入位串（bo）点位（需 0..=4294967295 的无符号整数）"
        ));
    };
    u32::try_from(n).map_err(|_| format!("写值 {n} 超出位串（bo）点位范围 0..=4294967295"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bool_accepts_only_true_false_and_0_1() {
        assert_eq!(json_bool(&json!(true)), Ok(true));
        assert_eq!(json_bool(&json!(0)), Ok(false));
        assert!(json_bool(&json!(2)).is_err());
        assert!(json_bool(&json!("true")).is_err());
    }

    #[test]
    fn double_point_rejects_monitoring_states() {
        assert_eq!(json_double_point(&json!(1)), Ok(false));
        assert_eq!(json_double_point(&json!(2)), Ok(true));
        assert!(json_double_point(&json!(0)).is_err());
        assert!(json_double_point(&json!(3)).is_err());
    }

    #[test]
    fn normalized_round_trips_via_32767() {
        assert_eq!(json_normalized(&json!(0.0)), Ok(0));
        assert_eq!(json_normalized(&json!(1.0)), Ok(32767));
        assert_eq!(json_normalized(&json!(-1.0)), Ok(-32767));
        assert!(json_normalized(&json!(1.5)).is_err());
    }

    #[test]
    fn scaled_requires_integral_i16() {
        assert_eq!(json_scaled(&json!(-12.0)), Ok(-12));
        assert!(json_scaled(&json!(1.5)).is_err());
        assert!(json_scaled(&json!(40000)).is_err());
    }

    #[test]
    fn bitstring_rejects_negative() {
        assert_eq!(json_bitstring(&json!(0xFFFF_FFFFu32)), Ok(0xFFFF_FFFF));
        assert!(json_bitstring(&json!(-1)).is_err());
    }

    #[test]
    fn bitstring_payload_reports_no_sbo() {
        assert!(!CommandPayload::Bitstring(1).supports_sbo());
        assert!(CommandPayload::Single(true).supports_sbo());
    }
}
