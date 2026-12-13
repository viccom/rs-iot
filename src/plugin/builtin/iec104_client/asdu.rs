//! ASDU 直构（系统命令无 IOA，不能用 `Asdu::parse`——L-4）与入站解析。

use iec104::asdu::Asdu;
use iec104::cot::Cot;
use iec104::types::commands::Qu;
use iec104::types::commands::{
    CBoNa1, CIcNa1, CScNa1, CSeNa1, CSeNb1, CSeNc1, CdcNa1, CrcNa1, Dco, Qoi, Rco, Rcs, Sco,
};
use iec104::types::information_elements::{Dpi, SelectExecute, Spi};
use iec104::types::quality_descriptors::Qos;
use iec104::types::{GenericObject, InformationObjects};
use iec104::types_id::TypeId;

/// 总召 C_IC_NA_1：type=100，1 个对象（IOA=0 + QOI=Global(20)），COT=6（激活）。
pub(crate) fn interrogation_asdu(ca: u16) -> Asdu {
    Asdu {
        type_id: TypeId::C_IC_NA_1,
        cot: Cot::Activation,
        originator_address: 0,
        address_field: ca,
        sequence: false,
        test: false,
        negative: false,
        information_objects: InformationObjects::CIcNa1(vec![GenericObject {
            address: 0,
            object: CIcNa1 { qoi: Qoi::Global },
        }]),
    }
}

/// 单点遥控 C_SC_NA_1：On/Off。`select = true` 发 select 半程（S/E=1，只登记不生效）。
pub(crate) fn single_command_asdu(ca: u16, ioa: u32, on: bool, select: bool) -> Asdu {
    Asdu {
        type_id: TypeId::C_SC_NA_1,
        cot: Cot::Activation,
        originator_address: 0,
        address_field: ca,
        sequence: false,
        test: false,
        negative: false,
        information_objects: InformationObjects::CScNa1(vec![GenericObject {
            address: ioa,
            object: CScNa1 {
                sco: Sco {
                    se: if select {
                        SelectExecute::Select
                    } else {
                        SelectExecute::Execute
                    },
                    qu: Qu::Unspecified,
                    scs: if on { Spi::On } else { Spi::Off },
                },
            },
        }]),
    }
}

/// 设定值 C_SE_NC_1：短浮点 + QOS。`select = true` 发 select 半程。
pub(crate) fn setpoint_asdu(ca: u16, ioa: u32, value: f32, select: bool) -> Asdu {
    Asdu {
        type_id: TypeId::C_SE_NC_1,
        cot: Cot::Activation,
        originator_address: 0,
        address_field: ca,
        sequence: false,
        test: false,
        negative: false,
        information_objects: InformationObjects::CSeNc1(vec![GenericObject {
            address: ioa,
            object: CSeNc1 {
                value,
                qos: Qos {
                    se: if select {
                        SelectExecute::Select
                    } else {
                        SelectExecute::Execute
                    },
                    ql: 0,
                },
            },
        }]),
    }
}

/// 双点遥控 C_DC_NA_1：`on` 编成 DCS（2=合，1=分）。
///
/// DCS 只有两个可命令状态：`Dpi::On`(2) / `Dpi::Off`(1)；0（不确定）与
/// 3（无效）是**监视**状态，不能作为命令下发（IEC 60870-5-101 §7.2.6.2）。
/// 因此本函数接受 bool，由调用方完成数值→bool 的口径判定（见 `handle_write`）。
/// `select = true` 发 select 半程（S/E=1，只登记不生效）。
pub(crate) fn double_command_asdu(ca: u16, ioa: u32, on: bool, select: bool) -> Asdu {
    Asdu {
        type_id: TypeId::C_DC_NA_1,
        cot: Cot::Activation,
        originator_address: 0,
        address_field: ca,
        sequence: false,
        test: false,
        negative: false,
        information_objects: InformationObjects::CdcNa1(vec![GenericObject {
            address: ioa,
            object: CdcNa1 {
                dco: Dco {
                    se: if select {
                        SelectExecute::Select
                    } else {
                        SelectExecute::Execute
                    },
                    qu: Qu::Unspecified,
                    dcs: if on { Dpi::On } else { Dpi::Off },
                },
            },
        }]),
    }
}

/// 步调节 C_RC_NA_1：`up = true` 编成 RCS Increment(2)，否则 Decrement(1)。
///
/// RCS 是**方向**而不是位置：对端把当前位置 ±1（并夹在 VTI −64..=63）。
/// 0（not allowed）与 3（invalid）不是可命令状态，由调用方在解析写值时拒绝。
pub(crate) fn step_command_asdu(ca: u16, ioa: u32, up: bool, select: bool) -> Asdu {
    Asdu {
        type_id: TypeId::C_RC_NA_1,
        cot: Cot::Activation,
        originator_address: 0,
        address_field: ca,
        sequence: false,
        test: false,
        negative: false,
        information_objects: InformationObjects::CrcNa1(vec![GenericObject {
            address: ioa,
            object: CrcNa1 {
                rco: Rco {
                    se: if select {
                        SelectExecute::Select
                    } else {
                        SelectExecute::Execute
                    },
                    qu: Qu::Unspecified,
                    rcs: if up { Rcs::Increment } else { Rcs::Decrement },
                },
            },
        }]),
    }
}

/// 归一化设定值 C_SE_NA_1：NVA i16 + QOS。
///
/// 线上 NVA 与归一化值按 /32767 互换（与读方向的解码口径一致）。
/// `select = true` 发 select 半程。
pub(crate) fn normalized_setpoint_asdu(ca: u16, ioa: u32, nva: i16, select: bool) -> Asdu {
    Asdu {
        type_id: TypeId::C_SE_NA_1,
        cot: Cot::Activation,
        originator_address: 0,
        address_field: ca,
        sequence: false,
        test: false,
        negative: false,
        information_objects: InformationObjects::CSeNa1(vec![GenericObject {
            address: ioa,
            object: CSeNa1 {
                nva,
                qos: Qos {
                    se: if select {
                        SelectExecute::Select
                    } else {
                        SelectExecute::Execute
                    },
                    ql: 0,
                },
            },
        }]),
    }
}

/// 标度化设定值 C_SE_NB_1：SVA i16 + QOS（整数，无缩放）。
pub(crate) fn scaled_setpoint_asdu(ca: u16, ioa: u32, sva: i16, select: bool) -> Asdu {
    Asdu {
        type_id: TypeId::C_SE_NB_1,
        cot: Cot::Activation,
        originator_address: 0,
        address_field: ca,
        sequence: false,
        test: false,
        negative: false,
        information_objects: InformationObjects::CSeNb1(vec![GenericObject {
            address: ioa,
            object: CSeNb1 {
                sva,
                qos: Qos {
                    se: if select {
                        SelectExecute::Select
                    } else {
                        SelectExecute::Execute
                    },
                    ql: 0,
                },
            },
        }]),
    }
}

/// 位串命令 C_BO_NA_1：BSI u32。
///
/// 该类型线上**没有 S/E 位**（元素就是 IOA + 4 字节 BSI），因此不存在
/// select 半程——`select_before_operate` 对它是无效配置，由调用方拒绝。
pub(crate) fn bitstring_asdu(ca: u16, ioa: u32, bsi: u32) -> Asdu {
    Asdu {
        type_id: TypeId::C_BO_NA_1,
        cot: Cot::Activation,
        originator_address: 0,
        address_field: ca,
        sequence: false,
        test: false,
        negative: false,
        information_objects: InformationObjects::CBoNa1(vec![GenericObject {
            address: ioa,
            object: CBoNa1 { bsi },
        }]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(a: &Asdu) -> Vec<u8> {
        let mut buf = Vec::new();
        a.to_bytes(&mut buf).unwrap();
        buf
    }

    #[test]
    fn interrogation_asdu_wire_layout() {
        let buf = encode(&interrogation_asdu(1));
        assert_eq!(
            buf,
            vec![100, 0x01, 0x06, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 20],
            "type=100 VSQ=1 COT=6 OA=0 CA=1(LE) IOA=0(3B) QOI=20"
        );
    }

    #[test]
    fn setpoint_asdu_wire_layout() {
        let buf = encode(&setpoint_asdu(1, 5, 12.5, false));
        assert_eq!(
            buf,
            vec![
                50, // type C_SE_NC_1
                0x01, 0x06, 0x00, 0x01, 0x00, // VSQ=1 COT=6 OA=0 CA=1
                0x05, 0x00, 0x00, // IOA=5 (LE)
                0x00, 0x00, 0x48, 0x41, // f32 12.5 (LE)
                0x00, // QOS: execute + ql=0
            ]
        );
    }

    /// Select half: S/E is bit 7 of SCO/QOS — a select must not look like an
    /// execute, otherwise `select_before_operate` silently writes on step 1.
    #[test]
    fn select_half_sets_the_select_execute_bit() {
        let sel = encode(&single_command_asdu(1, 7, true, true));
        let exe = encode(&single_command_asdu(1, 7, true, false));
        // ASDU layout (no APCI prefix): head 6 + IOA 3 + element.
        assert_eq!(
            &sel[..3],
            &[45, 0x01, 0x06],
            "TI/VSQ/COT unchanged by select"
        );
        assert_eq!(sel[9], 0x81, "SCO = select(1<<7) | on(1)");
        assert_eq!(exe[9], 0x01, "SCO = execute | on");

        let sbuf = encode(&setpoint_asdu(1, 5, 12.5, true));
        assert_eq!(sbuf[13], 0x80, "QOS select bit");
        assert_eq!(
            sbuf[9..13],
            12.5f32.to_le_bytes(),
            "value rides through select"
        );

        let dsel = encode(&double_command_asdu(1, 9, true, true));
        assert_eq!(dsel[9], 0x82, "DCO = select(1<<7) | DCS on(2)");
    }

    #[test]
    fn single_command_asdu_wire_layout() {
        let buf = encode(&single_command_asdu(1, 7, true, false));
        assert_eq!(
            buf,
            vec![
                45, // type C_SC_NA_1
                0x01, 0x06, 0x00, 0x01, 0x00, // VSQ=1 COT=6 OA=0 CA=1
                0x07, 0x00, 0x00, // IOA=7 (LE)
                0x01, // SCO: execute + qu=0 + on
            ]
        );
    }

    /// 双点命令的 DCS 拼写是这条路径唯一「看起来对但语义错」的地方：
    /// on 必须是 **2**（Dpi::On）而不是 1——写 1 会被对端解成 Off。
    #[test]
    fn double_command_asdu_wire_layout() {
        let on = encode(&double_command_asdu(1, 9, true, false));
        assert_eq!(
            on,
            vec![
                46, // type C_DC_NA_1
                0x01, 0x06, 0x00, 0x01, 0x00, // VSQ=1 COT=6 OA=0 CA=1
                0x09, 0x00, 0x00, // IOA=9 (LE)
                0x02, // DCO: execute + qu=0 + DCS on(2)
            ]
        );
        let off = encode(&double_command_asdu(1, 9, false, false));
        assert_eq!(off[9], 0x01, "DCO: execute + qu=0 + DCS off(1)");
    }

    /// C_RC 的 RCS 是方向码：increment 必须是 **2**、decrement 1，
    /// 写成 0/1 的"位置语义"会让一次"升一档"变成"降一档"。
    #[test]
    fn step_command_asdu_wire_layout() {
        let up = encode(&step_command_asdu(1, 21, true, false));
        assert_eq!(
            up,
            vec![
                47, // type C_RC_NA_1
                0x01, 0x06, 0x00, 0x01, 0x00, // VSQ=1 COT=6 OA=0 CA=1
                0x15, 0x00, 0x00, // IOA=21 (LE)
                0x02, // RCO: execute + qu=0 + RCS increment(2)
            ]
        );
        let down = encode(&step_command_asdu(1, 21, false, false));
        assert_eq!(down[9], 0x01, "RCO: execute + RCS decrement(1)");
        let sel = encode(&step_command_asdu(1, 21, true, true));
        assert_eq!(sel[9], 0x82, "RCO: select bit7 + RCS increment(2)");
    }

    /// 归一化/标度化设定值：IOA(3) + i16 LE + QOS(bit7 S/E)。
    #[test]
    fn normalized_and_scaled_setpoint_wire_layout() {
        let na = encode(&normalized_setpoint_asdu(1, 23, 16384, false));
        assert_eq!(
            na,
            vec![
                48, // type C_SE_NA_1
                0x01, 0x06, 0x00, 0x01, 0x00, // VSQ=1 COT=6 OA=0 CA=1
                0x17, 0x00, 0x00, // IOA=23 (LE)
                0x00, 0x40, // NVA=16384 (LE)
                0x00, // QOS: execute + ql=0
            ]
        );
        let na_sel = encode(&normalized_setpoint_asdu(1, 23, 16384, true));
        assert_eq!(na_sel.len(), 12, "head 6 + IOA 3 + NVA 2 + QOS 1");
        assert_eq!(na_sel[11], 0x80, "QOS select bit");

        let nb = encode(&scaled_setpoint_asdu(1, 24, -1234, false));
        assert_eq!(
            nb,
            vec![
                49, // type C_SE_NB_1
                0x01, 0x06, 0x00, 0x01, 0x00, // VSQ=1 COT=6 OA=0 CA=1
                0x18, 0x00, 0x00, // IOA=24 (LE)
                0x2E, 0xFB, // SVA=-1234 (LE)
                0x00, // QOS: execute
            ]
        );
    }

    /// 位串命令：IOA(3) + BSI(4)，**没有** QOS/S/E 字节；低字节 bit7 是数据。
    #[test]
    fn bitstring_asdu_wire_layout() {
        let buf = encode(&bitstring_asdu(1, 22, 0x9234_56F8));
        assert_eq!(
            buf,
            vec![
                51, // type C_BO_NA_1
                0x01, 0x06, 0x00, 0x01, 0x00, // VSQ=1 COT=6 OA=0 CA=1
                0x16, 0x00, 0x00, // IOA=22 (LE)
                0xF8, 0x56, 0x34, 0x92, // BSI LE — 4 bytes and nothing else
            ],
            "C_BO_NA_1 has no S/E byte; appending a QOS would corrupt the BSI"
        );
    }
}
