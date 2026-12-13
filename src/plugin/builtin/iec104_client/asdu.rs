//! ASDU 直构（系统命令无 IOA，不能用 `Asdu::parse`——L-4）与入站解析。

use iec104::asdu::Asdu;
use iec104::cot::Cot;
use iec104::types::commands::Qu;
use iec104::types::commands::{CIcNa1, CScNa1, CSeNc1, CdcNa1, Dco, Qoi, Sco};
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
}
