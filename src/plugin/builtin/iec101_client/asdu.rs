//! ASDU 直构（系统命令无 IOA 的形态见各 builder）与编码。
//!
//! `iec60870` 是 sans-I/O 的：`Cs101Link::submit` 只接受**已编码**的 ASDU
//! 字节，编码宽度由构造时显式指定的 [`Profile`] 决定（§2.5：默认 profile
//! 与 simulator 差一字节，必须共用同一个）。

use iec60870::asdu::{Asdu, InformationObject, Profile};
use iec60870::types::{
    BitstringCommand, ClockSync, CommonAddress, Cot, DoubleCommand, Interrogation, Ioa, Normalized,
    SetpointFloat, SetpointNormalized, SetpointScaled, SingleCommand, StepCommand, StepDirection,
};
use iec60870::Cp56Time2a;

/// 总召 C_IC_NA_1：IOA=0 + QOI=Global(20)，COT=6（激活）。
pub(crate) fn interrogation(ca: u16) -> Asdu {
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(0), Interrogation::STATION),
    )
}

/// 单点遥控 C_SC_NA_1：On/Off。`select = true` 发 select 半程（S/E=1，只登记不生效）。
pub(crate) fn single_command(ca: u16, ioa: u32, on: bool, select: bool) -> Asdu {
    let cmd = SingleCommand::new(on);
    let cmd = if select { cmd.select() } else { cmd };
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(ioa), cmd),
    )
}

/// 双点遥控 C_DC_NA_1：DCS 2=合 / 1=分。
pub(crate) fn double_command(ca: u16, ioa: u32, on: bool, select: bool) -> Asdu {
    let cmd = if on {
        DoubleCommand::on()
    } else {
        DoubleCommand::off()
    };
    let cmd = if select { cmd.select() } else { cmd };
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(ioa), cmd),
    )
}

/// 步调节 C_RC_NA_1：`up = true` → RCS=2（增一档）。
pub(crate) fn step_command(ca: u16, ioa: u32, up: bool, select: bool) -> Asdu {
    let cmd = StepCommand::new(if up {
        StepDirection::Higher
    } else {
        StepDirection::Lower
    });
    let cmd = if select { cmd.select() } else { cmd };
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(ioa), cmd),
    )
}

/// 归一化设定值 C_SE_NA_1：NVA i16 + QOS。
pub(crate) fn normalized_setpoint(ca: u16, ioa: u32, nva: i16, select: bool) -> Asdu {
    let sp = SetpointNormalized::new(Normalized(nva));
    let sp = if select { sp.select() } else { sp };
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(ioa), sp),
    )
}

/// 标度化设定值 C_SE_NB_1：SVA i16 + QOS。
pub(crate) fn scaled_setpoint(ca: u16, ioa: u32, sva: i16, select: bool) -> Asdu {
    let sp = SetpointScaled::new(sva);
    let sp = if select { sp.select() } else { sp };
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(ioa), sp),
    )
}

/// 短浮点设定值 C_SE_NC_1：f32 + QOS。
pub(crate) fn setpoint_float(ca: u16, ioa: u32, value: f32, select: bool) -> Asdu {
    let sp = SetpointFloat::new(value);
    let sp = if select { sp.select() } else { sp };
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(ioa), sp),
    )
}

/// 位串命令 C_BO_NA_1：u32 位型。该类型线上没有 S/E 位，不支持 SBO。
pub(crate) fn bitstring_command(ca: u16, ioa: u32, bits: u32) -> Asdu {
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(ioa), BitstringCommand(bits)),
    )
}

/// 对时 C_CS_NA_1：IOA=0 + CP56Time2a（本地时间，毫秒精度）。
pub(crate) fn clock_sync(ca: u16, time: Cp56Time2a) -> Asdu {
    Asdu::new(
        CommonAddress(ca),
        Cot::ACTIVATION,
        InformationObject::new(Ioa(0), ClockSync).at(time),
    )
}

/// 当前本地时间的 CP56Time2a（超出 2000–2099 或非法日历 → None）。
pub(crate) fn now_cp56() -> Option<Cp56Time2a> {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    Cp56Time2a::from_date_time(iec60870::time::DateTime {
        year: now.year() as u16,
        month: now.month() as u8,
        day: now.day() as u8,
        hour: now.hour() as u8,
        minute: now.minute() as u8,
        second: now.second() as u8,
        millisecond: now.timestamp_subsec_millis() as u16,
    })
}

/// 按 profile 编码（buffer 太小的错误在构造期已由长度计算排除）。
pub(crate) fn encode(a: &Asdu, profile: &Profile) -> Result<Vec<u8>, String> {
    a.to_vec(profile).map_err(|e| format!("ASDU 编码失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iec60870::types::{Cause, TypeId};

    fn profile() -> Profile {
        super::super::points::profile_of(2, 1, 3).expect("simulator profile")
    }

    #[test]
    fn interrogation_encodes_to_the_expected_five_byte_header() {
        let bytes = encode(&interrogation(1), &profile()).unwrap();
        // TI=100, VSQ=1, COT=6, OA=0, CA=1, IOA=0 (3B), QOI=20
        assert_eq!(bytes, [100, 1, 6, 0, 1, 0, 0, 0, 20]);
    }

    #[test]
    fn single_command_encodes_select_and_execute_distinctly() {
        let exec = encode(&single_command(1, 11, true, false), &profile()).unwrap();
        let sel = encode(&single_command(1, 11, true, true), &profile()).unwrap();
        assert_eq!(exec[0], TypeId::C_SC_NA_1.0);
        assert_eq!(sel[0], TypeId::C_SC_NA_1.0);
        // 最后一个字节是 SCO：execute=0x01，select=0x81。
        assert_eq!(*exec.last().unwrap(), 0x01);
        assert_eq!(*sel.last().unwrap(), 0x81);
    }

    #[test]
    fn clock_sync_carries_cp56_and_type_103() {
        let t = Cp56Time2a::from_date_time(iec60870::time::DateTime {
            year: 2026,
            month: 12,
            day: 14,
            hour: 10,
            minute: 30,
            second: 15,
            millisecond: 250,
        })
        .unwrap();
        let bytes = encode(&clock_sync(1, t), &profile()).unwrap();
        assert_eq!(bytes[0], TypeId::C_CS_NA_1.0);
        assert_eq!(bytes[2], Cause::ACTIVATION.value());
        assert_eq!(&bytes[bytes.len() - 7..], &t.octets());
    }

    #[test]
    fn bitstring_command_has_no_select_bit() {
        let bytes = encode(&bitstring_command(1, 19, 0xA5A5_5A5A), &profile()).unwrap();
        assert_eq!(bytes[0], TypeId::C_BO_NA_1.0);
        // 信息元素按 IEC 60870-5 惯例小端上线（低字节在前）。
        assert_eq!(&bytes[bytes.len() - 4..], &[0x5A, 0x5A, 0xA5, 0xA5]);
    }
}
