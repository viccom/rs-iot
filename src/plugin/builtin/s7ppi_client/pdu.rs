//! PPI SD2 载荷里的 S7 PDU 子集（主站侧）。
//!
//! PPI 只是链路层：每个 SD2 帧里装的是普通 S7 job PDU。主站只需要三个服务：
//! `SetupCommunication`（0xF0，PDU 协商）、`Read Var`（0x04）、`Write Var`（0x05）。
//! 布局与 simulator-v2 的从站实现及 python-snap7 / rs-snap7 两套客户端逐字节对齐。
//!
//! Job 头（10 字节）：`32 <type> <reserved u16> <reference u16> <param_len u16> <data_len u16>`；
//! AckData 响应头（12 字节）在长度字段后多插 `error_class`、`error_code` 两字节。

/// 协议层错误类：请求本身畸形。
pub(crate) const ERR_CLASS_PROTOCOL: u8 = 0x81;
/// 应用层错误类：不支持的服务/对象不存在。
pub(crate) const ERR_CLASS_APPLICATION: u8 = 0x82;

/// S7 功能码：SetupCommunication。
pub(crate) const FN_SETUP: u8 = 0xF0;
/// S7 功能码：Read Var。
pub(crate) const FN_READ: u8 = 0x04;
/// S7 功能码：Write Var。
pub(crate) const FN_WRITE: u8 = 0x05;

/// PDU 类型：Job（主站请求）。
pub(crate) const TYPE_JOB: u8 = 0x01;
/// PDU 类型：Ack（无数据应答）。
pub(crate) const TYPE_ACK: u8 = 0x02;
/// PDU 类型：AckData（带数据应答）。
pub(crate) const TYPE_ACK_DATA: u8 = 0x03;

/// 协商 PDU 下限（与 S7-200 从站/rs-snap7 一致）。
pub(crate) const MIN_PDU: u16 = 128;
/// 协商 PDU 上限（SD2 单帧能装下的最大 S7 PDU；S7-200 默认 240）。
pub(crate) const MAX_PDU: u16 = 240;

/// S7-ANY 请求字长：位。
pub(crate) const W_BIT: u8 = 0x01;
/// S7-ANY 请求字长：字节。
pub(crate) const W_BYTE: u8 = 0x02;
/// S7-ANY 请求字长：字符。
pub(crate) const W_CHAR: u8 = 0x03;
/// S7-ANY 请求字长：字。
pub(crate) const W_WORD: u8 = 0x04;
/// S7-ANY 请求字长：有符号 16 位整数。
pub(crate) const W_INT: u8 = 0x05;
/// S7-ANY 请求字长：双字。
pub(crate) const W_DWORD: u8 = 0x06;
/// S7-ANY 请求字长：有符号 32 位整数。
pub(crate) const W_DINT: u8 = 0x07;
/// S7-ANY 请求字长：32 位浮点。
pub(crate) const W_REAL: u8 = 0x08;
/// S7-200 计数器（按元素索引）。
pub(crate) const W_COUNTER200: u8 = 0x1E;
/// S7-200 定时器（按元素索引）。
pub(crate) const W_TIMER200: u8 = 0x1F;

/// 数据段/响应传输尺寸：位（长度按字节计）。
pub(crate) const T_BIT: u8 = 0x03;
/// 数据段/响应传输尺寸：字（长度按**位**计）。
pub(crate) const T_WORD: u8 = 0x04;
/// 数据段/响应传输尺寸：整数（长度按**位**计）。
pub(crate) const T_INT: u8 = 0x05;
/// 数据段/响应传输尺寸：双字（长度按字节计）。
pub(crate) const T_DWORD: u8 = 0x06;
/// 数据段/响应传输尺寸：浮点（长度按字节计）。
pub(crate) const T_REAL: u8 = 0x07;
/// 数据段/响应传输尺寸：字节串（长度按字节计）。
pub(crate) const T_OCTET: u8 = 0x09;

/// 请求 S7-ANY 字长对应的单元素字节宽度；未知码返回 `None`（拒绝而非猜宽度）。
#[must_use]
pub(crate) const fn transport_width(transport: u8) -> Option<usize> {
    match transport {
        W_BIT | W_BYTE | W_CHAR => Some(1),
        W_WORD | W_INT => Some(2),
        W_DWORD | W_DINT | W_REAL => Some(4),
        0x1C..=0x1F => Some(2),
        _ => None,
    }
}

/// 响应 PDU 解码失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PduError {
    /// 少于 12 字节响应头，或长度字段与实到字节不符。
    Truncated,
    /// 首字节不是 S7 协议号 `0x32`。
    BadProtocolId(u8),
    /// 保留字段（`bytes[2..4]`）非零。
    BadReserved,
    /// 长度字段与实到字节不符。
    LengthMismatch,
    /// PDU 类型不是 Ack/AckData。
    NotAResponse(u8),
}

impl std::fmt::Display for PduError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => write!(f, "PDU 短于 12 字节响应头"),
            Self::BadProtocolId(b) => write!(f, "协议号 {b:#04x}，应为 0x32"),
            Self::BadReserved => write!(f, "响应头保留字段非零"),
            Self::LengthMismatch => write!(f, "参数/数据长度字段与 PDU 实长不符"),
            Self::NotAResponse(t) => write!(f, "PDU 类型 {t} 不是响应（Ack/AckData）"),
        }
    }
}

impl std::error::Error for PduError {}

/// 响应内容解析失败：协议错误（应重连）或条目级错误（该点坏值）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReplyError {
    /// 响应结构与请求不匹配（会话层视为协议错误并重连）。
    Protocol(String),
    /// 条目级返回码非 `0xFF`（设备/地址问题，不拆连接）。
    Item(u8),
}

impl std::fmt::Display for ReplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protocol(reason) => write!(f, "{reason}"),
            Self::Item(code) => write!(f, "S7 条目返回码 {code:#04x}"),
        }
    }
}

/// 解码后的 S7 Ack/AckData 响应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PduResponse {
    /// 请求/响应关联号。
    pub(crate) reference: u16,
    /// 头级错误类（0 = 成功）。
    pub(crate) error_class: u8,
    /// 头级错误码（0 = 成功）。
    pub(crate) error_code: u8,
    /// 参数字节。
    pub(crate) params: Vec<u8>,
    /// 数据字节。
    pub(crate) data: Vec<u8>,
}

/// 一条 S7-ANY 读/写项规格（单 item/PDU：S7-200 PPI 与两套参考客户端都按单 item）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spec {
    /// S7-ANY 请求字长（`W_*`）。
    pub(crate) transport: u8,
    /// 元素数量。
    pub(crate) count: u16,
    /// DB 号（仅 V 区为 1，其余 0）。
    pub(crate) db: u16,
    /// S7 区码。
    pub(crate) area: u8,
    /// 24 位起始地址：字节区是位地址（字节偏移 × 8），C/T 是元素序号，位访问是位地址。
    pub(crate) address: u32,
}

impl Spec {
    /// 该项期望的载荷字节数；未知字长返回 `None`。
    #[must_use]
    pub(crate) fn expected_len(self) -> Option<usize> {
        if self.transport == W_BIT {
            return Some(usize::from(self.count));
        }
        let width = transport_width(self.transport)?;
        usize::from(self.count).checked_mul(width)
    }
}

/// 解码一个 S7 Ack/AckData 响应 PDU。
///
/// # Errors
/// 响应头畸形/长度不符返回 [`PduError`]。
pub(crate) fn decode_response(bytes: &[u8]) -> Result<PduResponse, PduError> {
    if bytes.len() < 12 {
        return Err(PduError::Truncated);
    }
    if bytes[0] != 0x32 {
        return Err(PduError::BadProtocolId(bytes[0]));
    }
    if bytes[2..4] != [0, 0] {
        return Err(PduError::BadReserved);
    }
    if bytes[1] != TYPE_ACK && bytes[1] != TYPE_ACK_DATA {
        return Err(PduError::NotAResponse(bytes[1]));
    }
    let params_len = usize::from(u16::from_be_bytes([bytes[6], bytes[7]]));
    let data_len = usize::from(u16::from_be_bytes([bytes[8], bytes[9]]));
    if bytes.len() != 12 + params_len + data_len {
        return Err(PduError::LengthMismatch);
    }
    Ok(PduResponse {
        reference: u16::from_be_bytes([bytes[4], bytes[5]]),
        error_class: bytes[10],
        error_code: bytes[11],
        params: bytes[12..12 + params_len].to_vec(),
        data: bytes[12 + params_len..].to_vec(),
    })
}

/// 构造一个 S7 job PDU（10 字节头 + 参数 + 数据）。
fn job(reference: u16, params: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let params_len = u16::try_from(params.len()).map_err(|_| "PDU 参数段超过 u16".to_string())?;
    let data_len = u16::try_from(data.len()).map_err(|_| "PDU 数据段超过 u16".to_string())?;
    let mut out = Vec::with_capacity(10 + params.len() + data.len());
    out.push(0x32);
    out.push(TYPE_JOB);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&reference.to_be_bytes());
    out.extend_from_slice(&params_len.to_be_bytes());
    out.extend_from_slice(&data_len.to_be_bytes());
    out.extend_from_slice(params);
    out.extend_from_slice(data);
    Ok(out)
}

/// 编码 14 字节的读写项参数段：`fn item_count 12 0A 10 <transport> <count> <db> <area> <addr u24>`。
fn read_write_params(function: u8, spec: Spec) -> Result<Vec<u8>, String> {
    if spec.count == 0 {
        return Err("S7-ANY count 不能为 0".to_string());
    }
    if spec.address > 0x00FF_FFFF {
        return Err(format!("S7 地址 {:#x} 超出 24 位字段", spec.address));
    }
    let mut params = Vec::with_capacity(14);
    params.extend_from_slice(&[function, 1, 0x12, 0x0A, 0x10, spec.transport]);
    params.extend_from_slice(&spec.count.to_be_bytes());
    params.extend_from_slice(&spec.db.to_be_bytes());
    params.push(spec.area);
    params.extend_from_slice(&spec.address.to_be_bytes()[1..]);
    Ok(params)
}

/// 构造 `SetupCommunication` 请求（`f0 00 0001 0001 <pdu>`）。
///
/// # Errors
/// `requested_pdu` 超出 [`MIN_PDU`]..=[`MAX_PDU`] 返回错误。
pub(crate) fn setup_request(reference: u16, requested_pdu: u16) -> Result<Vec<u8>, String> {
    if !(MIN_PDU..=MAX_PDU).contains(&requested_pdu) {
        return Err(format!(
            "requested_pdu={requested_pdu} 超出 {MIN_PDU}..={MAX_PDU}"
        ));
    }
    let mut params = vec![FN_SETUP, 0x00];
    params.extend_from_slice(&1u16.to_be_bytes());
    params.extend_from_slice(&1u16.to_be_bytes());
    params.extend_from_slice(&requested_pdu.to_be_bytes());
    job(reference, &params, &[])
}

/// 构造单 item `Read Var` 请求。
///
/// # Errors
/// 未知字长、count 为 0 或地址越界返回错误。
pub(crate) fn read_request(reference: u16, spec: Spec) -> Result<Vec<u8>, String> {
    if transport_width(spec.transport).is_none() {
        return Err(format!("未知 S7-ANY 字长 {:#04x}", spec.transport));
    }
    let params = read_write_params(FN_READ, spec)?;
    job(reference, &params, &[])
}

/// 写数据段使用的 transport size 及长度计数方式（按位还是按字节）。
fn write_data_transport(request_transport: u8) -> Result<(u8, bool), String> {
    match request_transport {
        W_BIT => Ok((T_BIT, false)),
        // python-snap7 对 BYTE/WORD/DWORD 统一用 0x04（按位计长）；simulator-v2
        // 与真实 S7-200 均按此解析。
        W_BYTE | W_WORD | W_DWORD => Ok((T_WORD, true)),
        W_INT | W_DINT => Ok((T_INT, true)),
        W_REAL => Ok((T_REAL, false)),
        W_COUNTER200 | W_TIMER200 | 0x1C..=0x1F => Ok((T_OCTET, false)),
        other => Err(format!("未知 S7-ANY 字长 {other:#04x}")),
    }
}

/// 构造单 item `Write Var` 请求。
///
/// 数据段 `<00> <transport> <len u16> <payload>` 的 transport 与请求字长不是同一套码：
/// REAL 请求写 `0x08`、数据段写 `0x07`（长度按字节）；WORD/INT 的数据长度按**位**计。
///
/// # Errors
/// 未知字长、载荷长度与规格不符或长度溢出返回错误。
pub(crate) fn write_request(reference: u16, spec: Spec, payload: &[u8]) -> Result<Vec<u8>, String> {
    let expected = spec
        .expected_len()
        .ok_or_else(|| format!("未知 S7-ANY 字长 {:#04x}", spec.transport))?;
    if payload.len() != expected {
        return Err(format!(
            "写载荷 {} 字节与规格期望 {expected} 字节不符",
            payload.len()
        ));
    }
    let params = read_write_params(FN_WRITE, spec)?;
    let (data_transport, bits) = write_data_transport(spec.transport)?;
    let declared = if bits {
        payload
            .len()
            .checked_mul(8)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| "写数据段长度（位）溢出 u16".to_string())?
    } else {
        u16::try_from(payload.len()).map_err(|_| "写数据段长度溢出 u16".to_string())?
    };
    let mut data = Vec::with_capacity(4 + payload.len());
    data.push(0x00);
    data.push(data_transport);
    data.extend_from_slice(&declared.to_be_bytes());
    data.extend_from_slice(payload);
    job(reference, &params, &data)
}

/// 校验 `SetupCommunication` 响应并返回协商 PDU。
///
/// # Errors
/// 响应形状/协商范围不合法返回可读原因。
pub(crate) fn parse_setup(reply: &PduResponse, requested: u16) -> Result<u16, String> {
    if !reply.data.is_empty() {
        return Err("SetupCommunication 响应不应带数据段".to_string());
    }
    let p = &reply.params;
    if p.len() != 8 || p[0] != FN_SETUP || p[1] != 0 {
        return Err("SetupCommunication 响应参数段非法".to_string());
    }
    let caller = u16::from_be_bytes([p[2], p[3]]);
    let callee = u16::from_be_bytes([p[4], p[5]]);
    let pdu = u16::from_be_bytes([p[6], p[7]]);
    if caller == 0 || callee == 0 || !(MIN_PDU..=requested).contains(&pdu) {
        return Err(format!(
            "SetupCommunication 协商结果非法（caller={caller} callee={callee} pdu={pdu} requested={requested}）"
        ));
    }
    Ok(pdu)
}

/// 解析单 item `Read Var` 响应，返回载荷字节。
///
/// # Errors
/// 条目返回码非 `0xFF` 返回 [`ReplyError::Item`]；响应形状/长度不符返回
/// [`ReplyError::Protocol`]。
pub(crate) fn parse_read(reply: &PduResponse, spec: Spec) -> Result<Vec<u8>, ReplyError> {
    if reply.params.as_slice() != [FN_READ, 1] {
        return Err(ReplyError::Protocol(format!(
            "读响应参数段应为 [04 01]，实际 {:02X?}",
            reply.params
        )));
    }
    let d = &reply.data;
    if d.len() < 4 {
        return Err(ReplyError::Protocol("读响应数据项头不足 4 字节".into()));
    }
    let code = d[0];
    let transport = d[1];
    let declared = usize::from(u16::from_be_bytes([d[2], d[3]]));
    if code != 0xFF {
        if d.len() != 4 {
            return Err(ReplyError::Protocol("失败的读条目不应携带载荷".into()));
        }
        return Err(ReplyError::Item(code));
    }
    let bytes = match transport {
        T_BIT => declared,
        T_WORD | T_INT => {
            if !declared.is_multiple_of(8) {
                return Err(ReplyError::Protocol(format!(
                    "字/整数读长度 {declared} 位不是整字节"
                )));
            }
            declared / 8
        }
        T_DWORD | T_REAL | T_OCTET => declared,
        other => {
            return Err(ReplyError::Protocol(format!(
                "未知读响应 transport size {other:#04x}"
            )))
        }
    };
    if d.len() != 4 + bytes {
        return Err(ReplyError::Protocol(format!(
            "读响应载荷长度不符：声明 {bytes} 字节，数据段总长 {} 字节",
            d.len()
        )));
    }
    let want = spec
        .expected_len()
        .ok_or_else(|| ReplyError::Protocol("请求规格字长未知".into()))?;
    if bytes != want {
        return Err(ReplyError::Protocol(format!(
            "读响应长度与请求不符：期望 {want} 字节，响应 {bytes} 字节"
        )));
    }
    Ok(d[4..].to_vec())
}

/// 解析单 item `Write Var` 响应（条目确认 `0xFF` 为成功）。
///
/// # Errors
/// 条目返回码非 `0xFF` 返回 [`ReplyError::Item`]；响应形状不符返回
/// [`ReplyError::Protocol`]。
pub(crate) fn parse_write(reply: &PduResponse) -> Result<(), ReplyError> {
    if reply.params.as_slice() != [FN_WRITE, 1] {
        return Err(ReplyError::Protocol(format!(
            "写响应参数段应为 [05 01]，实际 {:02X?}",
            reply.params
        )));
    }
    match reply.data.as_slice() {
        [0xFF] => Ok(()),
        [code] => Err(ReplyError::Item(*code)),
        other => Err(ReplyError::Protocol(format!(
            "写确认数据段应恰为 1 字节，实际 {} 字节",
            other.len()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ack(reference: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x32, TYPE_ACK_DATA, 0, 0];
        out.extend_from_slice(&reference.to_be_bytes());
        out.extend_from_slice(&(params.len() as u16).to_be_bytes());
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(params);
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn setup_request_matches_the_reference_clients() {
        // f0 00 0001 0001 00F0 — python-snap7 与 rs-snap7 发出的同一请求。
        let pdu = setup_request(1, 240).unwrap();
        assert_eq!(
            pdu,
            vec![0x32, TYPE_JOB, 0, 0, 0, 1, 0, 8, 0, 0, FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0]
        );
        let reply = decode_response(&ack(1, &[FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0], &[])).unwrap();
        assert_eq!(parse_setup(&reply, 240).unwrap(), 240);
    }

    #[test]
    fn read_request_golden_for_aiw0_and_v_word() {
        // AIW0（AI 区 0x06、字长 WORD、1 个、位地址 0）：
        // params = 04 01 12 0A 10 04 0001 0000 06 000000
        let pdu = read_request(
            7,
            Spec {
                transport: W_WORD,
                count: 1,
                db: 0,
                area: 0x06,
                address: 0,
            },
        )
        .unwrap();
        assert_eq!(
            pdu,
            vec![
                0x32, TYPE_JOB, 0, 0, 0, 7, 0, 14, 0, 0, 4, 1, 0x12, 0x0A, 0x10, W_WORD, 0, 1, 0,
                0, 0x06, 0, 0, 0
            ]
        );
        // VW0（V=0x84、db=1、字节 0 → 位地址 0）。
        let pdu = read_request(
            8,
            Spec {
                transport: W_BYTE,
                count: 2,
                db: 1,
                area: 0x84,
                address: 0,
            },
        )
        .unwrap();
        assert_eq!(
            &pdu[10..],
            &[4, 1, 0x12, 0x0A, 0x10, W_BYTE, 0, 2, 0, 1, 0x84, 0, 0, 0]
        );
        // C3：字长 0x1E、元素地址 3（不是位地址）。
        let pdu = read_request(
            9,
            Spec {
                transport: W_COUNTER200,
                count: 1,
                db: 0,
                area: 0x1E,
                address: 3,
            },
        )
        .unwrap();
        assert_eq!(
            &pdu[10..],
            &[
                4,
                1,
                0x12,
                0x0A,
                0x10,
                W_COUNTER200,
                0,
                1,
                0,
                0,
                0x1E,
                0,
                0,
                3
            ]
        );
    }

    #[test]
    fn write_request_data_transport_matches_python_snap7() {
        // REAL：请求字长 0x08，数据段 0x07、长度按字节（4）。
        let spec = Spec {
            transport: W_REAL,
            count: 1,
            db: 1,
            area: 0x84,
            address: 32,
        };
        let pdu = write_request(3, spec, &[0x3F, 0xC0, 0x00, 0x00]).unwrap();
        assert_eq!(
            &pdu[10..24],
            &[5, 1, 0x12, 0x0A, 0x10, W_REAL, 0, 1, 0, 1, 0x84, 0, 0, 32]
        );
        assert_eq!(
            &pdu[24..],
            &[0x00, T_REAL, 0x00, 0x04, 0x3F, 0xC0, 0x00, 0x00]
        );

        // WORD：数据段 0x04、长度按位（16）。
        let spec = Spec {
            transport: W_WORD,
            count: 1,
            db: 0,
            area: 0x07,
            address: 0,
        };
        let pdu = write_request(4, spec, &[0x12, 0x34]).unwrap();
        assert_eq!(&pdu[24..], &[0x00, T_WORD, 0x00, 0x10, 0x12, 0x34]);

        // 计数器：数据段 0x09、长度按字节（2）。
        let spec = Spec {
            transport: W_COUNTER200,
            count: 1,
            db: 0,
            area: 0x1E,
            address: 3,
        };
        let pdu = write_request(5, spec, &[0xAA, 0xBB]).unwrap();
        assert_eq!(&pdu[24..], &[0x00, T_OCTET, 0x00, 0x02, 0xAA, 0xBB]);

        // 位：数据段 0x03、长度 1 字节。
        let spec = Spec {
            transport: W_BIT,
            count: 1,
            db: 0,
            area: 0x05,
            address: 0,
        };
        let pdu = write_request(6, spec, &[1]).unwrap();
        assert_eq!(&pdu[24..], &[0x00, T_BIT, 0x00, 0x01, 0x01]);
    }

    #[test]
    fn parse_read_handles_word_bit_and_item_error() {
        let spec = Spec {
            transport: W_WORD,
            count: 1,
            db: 0,
            area: 0x06,
            address: 0,
        };
        let reply = decode_response(&ack(
            9,
            &[FN_READ, 1],
            &[0xFF, T_WORD, 0x00, 0x10, 0xBE, 0x00],
        ))
        .unwrap();
        assert_eq!(parse_read(&reply, spec).unwrap(), vec![0xBE, 0x00]);

        let bit_spec = Spec {
            transport: W_BIT,
            count: 1,
            db: 0,
            area: 0x05,
            address: 0,
        };
        let reply =
            decode_response(&ack(10, &[FN_READ, 1], &[0xFF, T_BIT, 0x00, 0x01, 0x01])).unwrap();
        assert_eq!(parse_read(&reply, bit_spec).unwrap(), vec![1]);

        // 未映射地址：条目返回码 0x0A，载荷为空 —— 条目错误而非协议错误。
        let reply = decode_response(&ack(11, &[FN_READ, 1], &[0x0A, T_WORD, 0, 0])).unwrap();
        assert_eq!(parse_read(&reply, spec), Err(ReplyError::Item(0x0A)));
    }

    #[test]
    fn parse_write_and_error_responses() {
        let ok = decode_response(&ack(12, &[FN_WRITE, 1], &[0xFF])).unwrap();
        assert_eq!(parse_write(&ok), Ok(()));
        let bad = decode_response(&ack(13, &[FN_WRITE, 1], &[0x0A])).unwrap();
        assert_eq!(parse_write(&bad), Err(ReplyError::Item(0x0A)));

        // 头级错误由会话层检查 error_class/error_code，这里验证解码保留它们。
        let mut raw = ack(14, &[], &[]);
        raw[10] = ERR_CLASS_APPLICATION;
        raw[11] = 0x05;
        let err = decode_response(&raw).unwrap();
        assert_eq!((err.error_class, err.error_code), (0x82, 0x05));
    }

    #[test]
    fn response_decode_rejects_corrupt_headers() {
        assert_eq!(decode_response(&[0x32, 3, 0, 0]), Err(PduError::Truncated));
        let mut bad = ack(1, &[], &[]);
        bad[0] = 0x33;
        assert_eq!(decode_response(&bad), Err(PduError::BadProtocolId(0x33)));
        let mut bad = ack(1, &[], &[]);
        bad[2] = 1;
        assert_eq!(decode_response(&bad), Err(PduError::BadReserved));
        let mut bad = ack(1, &[], &[]);
        bad[1] = TYPE_JOB;
        assert_eq!(decode_response(&bad), Err(PduError::NotAResponse(TYPE_JOB)));
        let mut bad = ack(1, &[], &[]);
        bad.push(0);
        assert_eq!(decode_response(&bad), Err(PduError::LengthMismatch));
    }
}
