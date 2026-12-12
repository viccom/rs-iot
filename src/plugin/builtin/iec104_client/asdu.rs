//! ASDU 直构（系统命令无 IOA，不能用 `Asdu::parse`——L-4）与入站解析。

use iec104::asdu::Asdu;
use iec104::cot::Cot;
use iec104::types::commands::Qu;
use iec104::types::commands::{CIcNa1, CScNa1, CSeNc1, Qoi, Sco};
use iec104::types::information_elements::{SelectExecute, Spi};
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

/// 单点遥控 C_SC_NA_1：执行 + On/Off。
pub(crate) fn single_command_asdu(ca: u16, ioa: u32, on: bool) -> Asdu {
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
                    se: SelectExecute::Execute,
                    qu: Qu::Unspecified,
                    scs: if on { Spi::On } else { Spi::Off },
                },
            },
        }]),
    }
}

/// 设定值 C_SE_NC_1：短浮点 + QOS（直接执行）。
pub(crate) fn setpoint_asdu(ca: u16, ioa: u32, value: f32) -> Asdu {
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
                    se: SelectExecute::Execute,
                    ql: 0,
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
        let buf = encode(&setpoint_asdu(1, 5, 12.5));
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

    #[test]
    fn single_command_asdu_wire_layout() {
        let buf = encode(&single_command_asdu(1, 7, true));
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
}
