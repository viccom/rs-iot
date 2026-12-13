//! 位级 PDI 映射（缺口 G1）。
//!
//! ethercrab 的 PDI 只提供**字节**粒度（`src/pdi.rs:9` 的位打包分支被注释禁用），
//! 而 EtherCAT 的 `bool` 点位按位打包，因此位序与各类型的线格式由本模块负责。
//!
//! 线格式依据（设计 §4.2 / §8）：
//! - 整数与浮点一律**小端**（EtherCAT 全链路小端；KickCAT 官方 Known limitations
//!   亦声明 little-endian only）；
//! - 位序 **LSB-first**：`byte.0` 是最低位，与 ETG 的 PDO 位编号一致。
//!
//! 越界与非法载荷一律返回 `Err`（可读文本），绝不静默给旧值或截断值——
//! 坏值由调用方投 [`SampleValue::Null`]（指南 §8.1）。

use serde_json::Value;

use super::address::{check_write_value, Kind};
use crate::types::SampleValue;
/// 点位占用范围校验（读/写共用），返回 `byte + width`。
///
/// 越界必须报错而不是夹取——读到/写到邻居从站的字节会静默产出错值，
/// 比直接失败危险得多（设计 §4.3 校验闸 2 的运行期对应物）。
fn check_bounds(
    len: usize,
    byte: usize,
    bit: Option<u8>,
    kind: Kind,
    what: &str,
) -> Result<usize, String> {
    if let Some(b) = bit {
        if b > 7 {
            return Err(format!("EtherCAT 位号 {b} 越界（合法 0..=7）"));
        }
        if kind != Kind::Bool {
            return Err(format!(
                "EtherCAT 位寻址只对 bool 有效，当前类型 {}",
                kind.as_str()
            ));
        }
    }
    let end = byte
        .checked_add(kind.width())
        .ok_or_else(|| format!("EtherCAT 偏移溢出: byte={byte} width={}", kind.width()))?;
    if end > len {
        return Err(format!(
            "EtherCAT {what}越界: 分段共 {len} 字节, {byte}+{} 需要 {end}",
            kind.width()
        ));
    }
    Ok(end)
}

/// 从 PDI 字节段读一个点位。
///
/// `byte` 是该点所在从站分段内的字节偏移（不是全局逻辑地址——全局地址随拓扑
/// 漂移，写进点表就锁死了，见设计 §4.2）；`bit` 仅对 [`Kind::Bool`] 有意义。
#[must_use]
pub(crate) fn read_pdu(
    bytes: &[u8],
    byte: usize,
    bit: Option<u8>,
    kind: Kind,
) -> Result<SampleValue, String> {
    let end = check_bounds(bytes.len(), byte, bit, kind, "读")?;
    if let Some(b) = bit {
        // 位点只看目标位，同字节其余位属于别的点位，一律忽略。
        return Ok(SampleValue::Bool((bytes[byte] >> b) & 1 == 1));
    }
    let s = &bytes[byte..end];
    Ok(match kind {
        // 整字节 bool：任一非零位即 true（与写入侧「true 落 1」互为可逆）。
        Kind::Bool => SampleValue::Bool(s.iter().any(|&x| x != 0)),
        Kind::U8 => SampleValue::UInt(u8::from_le_bytes([s[0]]) as u64),
        Kind::I8 => SampleValue::Int(i8::from_le_bytes([s[0]]) as i64),
        Kind::U16 => SampleValue::UInt(u16::from_le_bytes([s[0], s[1]]) as u64),
        Kind::I16 => SampleValue::Int(i16::from_le_bytes([s[0], s[1]]) as i64),
        Kind::U32 => SampleValue::UInt(u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as u64),
        Kind::I32 => SampleValue::Int(i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as i64),
        Kind::F32 => SampleValue::Float(f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64),
        // SDO 专用类型不进 PDI；address::parse_pdo 已在建表期拒绝，这里是防御性兜底。
        Kind::U64 | Kind::I64 | Kind::Str64 => {
            return Err(format!("EtherCAT {} 不支持过程数据寻址", kind.as_str()));
        }
    })
}

/// 往 PDI 字节段写一个点位（下拍生效：写的是本地 PDI 影子，随下一次 tx_rx 上线）。
///
/// 先过 check_write_value 的值域闸（校验闸 5），再落字节；
/// 任一步失败都不得改动缓冲。
pub(crate) fn write_pdu(
    bytes: &mut [u8],
    byte: usize,
    bit: Option<u8>,
    kind: Kind,
    value: &Value,
) -> Result<(), String> {
    // 值域闸先行：越界/非有限/类型不符一律在**改动缓冲之前**失败。
    check_write_value(kind, value)?;
    let end = check_bounds(bytes.len(), byte, bit, kind, "写")?;

    if let Some(b) = bit {
        let on = value
            .as_bool()
            .ok_or_else(|| format!("EtherCAT bool 位点只接受 true/false, 收到 {value}"))?;
        let mask = 1u8 << b;
        // 读-改-写：只动目标位，同字节其余位是别的点位的数据。
        bytes[byte] = if on {
            bytes[byte] | mask
        } else {
            bytes[byte] & !mask
        };
        return Ok(());
    }

    let s = &mut bytes[byte..end];
    match kind {
        Kind::Bool => s[0] = u8::from(value.as_bool().unwrap_or(false)),
        Kind::F32 => {
            let f = value
                .as_f64()
                .filter(|x| x.is_finite())
                .ok_or_else(|| format!("EtherCAT f32 点位收到非数值 {value}"))?;
            s.copy_from_slice(&(f as f32).to_le_bytes());
        }
        other => {
            let n = as_int(value)
                .ok_or_else(|| format!("EtherCAT {} 点位收到非整数载荷 {value}", other.as_str()))?;
            let raw: [u8; 4] = match other {
                Kind::U8 | Kind::I8 => [(n & 0xFF) as u8, 0, 0, 0],
                Kind::U16 | Kind::I16 => ((n as u16) as u32).to_le_bytes(),
                Kind::U32 | Kind::I32 => (n as u32).to_le_bytes(),
                Kind::Bool | Kind::F32 => unreachable!("由上面分支处理"),
                Kind::U64 | Kind::I64 | Kind::Str64 => {
                    unreachable!("SDO 专用类型不会进入 PDI 写路径")
                }
            };
            s.copy_from_slice(&raw[..other.width()]);
        }
    }
    Ok(())
}

/// JSON 数值 → `i128`（整数点位用）。
///
/// 只认整数形态：`5.0` 之类**带小数点的载荷**已被
/// [`check_write_value`] 拒为「{} 点位不接受小数载荷」，两侧口径必须一致，
/// 这里若再放行就会出现「值域闸说行、落字节说不行」的分叉。
fn as_int(value: &Value) -> Option<i128> {
    let n = value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))?;
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bits(b: &[u8]) -> String {
        b.iter()
            .map(|x| format!("{x:08b}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn read_bool_each_bit_lsb_first() {
        // 0b0000_0100 => bit2 = true，其余 false。
        let bytes = [0b0000_0100u8];
        for bit in 0..8u8 {
            let v = read_pdu(&bytes, 0, Some(bit), Kind::Bool)
                .unwrap_or_else(|e| panic!("bit{bit} 应可读: {e}"));
            assert_eq!(
                v,
                SampleValue::Bool(bit == 2),
                "bit{bit} 解析错: {}",
                bits(&bytes)
            );
        }
    }

    #[test]
    fn eight_bools_share_one_byte() {
        // §6.3.3：8 个 bool 压 1 字节，逐位置位后全 1，再逐位清零后全 0。
        let mut bytes = [0u8; 1];
        for bit in 0..8u8 {
            write_pdu(&mut bytes, 0, Some(bit), Kind::Bool, &json!(true))
                .unwrap_or_else(|e| panic!("置位 {bit} 失败: {e}"));
            // u16 中转：bit=7 时 1u8<<8 会溢出（测试自身不能有未定义行为）。
            let want = ((1u16 << (bit + 1)) - 1) as u8;
            assert_eq!(bytes[0], want, "低 {} 位应全为 1", bit + 1);
        }
        for bit in 0..8u8 {
            write_pdu(&mut bytes, 0, Some(bit), Kind::Bool, &json!(false)).unwrap();
        }
        assert_eq!(bytes[0], 0, "逐位清零后必须全 0");
    }

    #[test]
    fn bit_write_does_not_touch_neighbours() {
        let mut bytes = [0b1010_1010u8];
        write_pdu(&mut bytes, 0, Some(0), Kind::Bool, &json!(true)).unwrap();
        assert_eq!(bytes[0], 0b1010_1011);
        write_pdu(&mut bytes, 0, Some(1), Kind::Bool, &json!(true)).unwrap();
        assert_eq!(bytes[0], 0b1010_1011, "bit0 已置位，写 bit1 不该改写它");
        write_pdu(&mut bytes, 0, Some(6), Kind::Bool, &json!(true)).unwrap();
        assert_eq!(bytes[0], 0b1110_1011);
    }

    #[test]
    fn bool_without_bit_reads_whole_byte() {
        // 非位寻址的 bool 点（整字节宽度）：任一非零位即为 true。
        assert_eq!(
            read_pdu(&[0x00], 0, None, Kind::Bool).unwrap(),
            SampleValue::Bool(false)
        );
        assert_eq!(
            read_pdu(&[0x80], 0, None, Kind::Bool).unwrap(),
            SampleValue::Bool(true)
        );
        assert_eq!(
            read_pdu(&[0x01], 0, None, Kind::Bool).unwrap(),
            SampleValue::Bool(true)
        );
    }

    #[test]
    fn integers_are_little_endian() {
        assert_eq!(
            read_pdu(&[0x34, 0x12], 0, None, Kind::U16).unwrap(),
            SampleValue::UInt(0x1234)
        );
        assert_eq!(
            read_pdu(&[0x34, 0x12], 0, None, Kind::I16).unwrap(),
            SampleValue::Int(4660)
        );
        // 0xFFFF => i16 = -1（符号扩展，不能读成 65535）
        assert_eq!(
            read_pdu(&[0xFF, 0xFF], 0, None, Kind::I16).unwrap(),
            SampleValue::Int(-1)
        );
        assert_eq!(
            read_pdu(&[0xFF, 0xFF, 0xFF, 0xFF], 0, None, Kind::I32).unwrap(),
            SampleValue::Int(-1)
        );
        assert_eq!(
            read_pdu(&[0xEF, 0xBE, 0xAD, 0xDE], 0, None, Kind::U32).unwrap(),
            SampleValue::UInt(0xDEAD_BEEF)
        );
        assert_eq!(
            read_pdu(&[0xFF], 0, None, Kind::U8).unwrap(),
            SampleValue::UInt(255)
        );
        assert_eq!(
            read_pdu(&[0xFF], 0, None, Kind::I8).unwrap(),
            SampleValue::Int(-1)
        );
    }

    #[test]
    fn i16_negative_roundtrip() {
        let mut b = [0u8; 2];
        write_pdu(&mut b, 0, None, Kind::I16, &json!(-2)).unwrap();
        assert_eq!(b, [0xFE, 0xFF], "小端补码");
        assert_eq!(
            read_pdu(&b, 0, None, Kind::I16).unwrap(),
            SampleValue::Int(-2)
        );
    }

    #[test]
    fn f32_roundtrip() {
        let mut b = [0u8; 4];
        write_pdu(&mut b, 0, None, Kind::F32, &json!(12.5)).unwrap();
        assert_eq!(
            read_pdu(&b, 0, None, Kind::F32).unwrap(),
            SampleValue::Float(12.5)
        );
        assert_eq!(b, 12.5f32.to_le_bytes());
    }

    #[test]
    fn offset_and_bounds_are_checked() {
        // 越界必须报错（而不是读到邻居从站的字节——那会静默产出错值）。
        assert!(read_pdu(&[0, 1], 2, None, Kind::U8).is_err());
        assert!(
            read_pdu(&[0, 1], 1, None, Kind::U16).is_err(),
            "byte+width 越界"
        );
        assert!(read_pdu(&[0, 1, 2, 3], 4, None, Kind::U8).is_err());
        assert!(
            read_pdu(&[0u8; 4], 0, Some(8), Kind::Bool).is_err(),
            "bit>7 必须拒"
        );
        assert!(write_pdu(&mut [0u8; 2], 0, None, Kind::U32, &json!(1)).is_err());
        assert!(write_pdu(&mut [0u8; 4], 0, Some(8), Kind::Bool, &json!(true)).is_err());
    }

    #[test]
    fn non_finite_and_oversized_writes_rejected() {
        let mut b = [0u8; 4];
        assert!(write_pdu(&mut b, 0, None, Kind::F32, &json!("NaN")).is_err());
        assert!(write_pdu(&mut b, 0, None, Kind::U8, &json!(256)).is_err());
        assert!(write_pdu(&mut b, 0, None, Kind::Bool, &json!("yes")).is_err());
        // 失败的写不得污染缓冲
        assert_eq!(b, [0u8; 4]);
    }

    #[test]
    fn bool_true_writes_single_bit_not_byte() {
        let mut b = [0u8; 2];
        write_pdu(&mut b, 0, Some(3), Kind::Bool, &json!(true)).unwrap();
        assert_eq!(b, [0b0000_1000, 0], "位写只影响目标位");
        assert_eq!(
            read_pdu(&b, 0, Some(3), Kind::Bool).unwrap(),
            SampleValue::Bool(true)
        );
    }

    #[test]
    fn whole_byte_bool_write_keeps_one_width() {
        // 不带 .bit 的 bool 点是整字节宽度：写 true 落 1、写 false 落 0，
        // 且不得越界改到下一字节。
        let mut b = [0xAAu8; 2];
        write_pdu(&mut b, 0, None, Kind::Bool, &json!(true)).unwrap();
        assert_eq!(b[0], 1);
        assert_eq!(b[1], 0xAA, "邻居字节不受影响");
        assert_eq!(
            read_pdu(&b, 0, None, Kind::Bool).unwrap(),
            SampleValue::Bool(true)
        );
        write_pdu(&mut b, 0, None, Kind::Bool, &json!(false)).unwrap();
        assert_eq!(b[0], 0);
    }

    #[test]
    fn cross_byte_bit_group() {
        // §6.3.3「跨字节位组」：连续 12 个 bool 点跨 2 字节，逐个写读一致。
        let mut bytes = [0u8; 2];
        for i in 0..12u8 {
            let (byte, bit) = ((i / 8) as usize, i % 8);
            write_pdu(&mut bytes, byte, Some(bit), Kind::Bool, &json!(i % 3 == 0)).unwrap();
        }
        for i in 0..12u8 {
            let (byte, bit) = ((i / 8) as usize, i % 8);
            let v = read_pdu(&bytes, byte, Some(bit), Kind::Bool).unwrap();
            assert_eq!(
                v,
                SampleValue::Bool(i % 3 == 0),
                "第 {i} 位（byte{byte}.{bit}）不符: {}",
                bits(&bytes)
            );
        }
    }

    #[test]
    fn width_helpers_agree_with_line_format() {
        // 对齐/宽度是校验闸 2/4 与 PDI 切片的共同依据，两边必须一致。
        assert_eq!(Kind::Bool.width(), 1);
        assert_eq!(Kind::U8.width(), 1);
        assert_eq!(Kind::I8.width(), 1);
        assert_eq!(Kind::U16.width(), 2);
        assert_eq!(Kind::I16.width(), 2);
        assert_eq!(Kind::U32.width(), 4);
        assert_eq!(Kind::I32.width(), 4);
        assert_eq!(Kind::F32.width(), 4);
    }
}
