//! DLMS wrapper（IEC 62056-4-7）分帧与关联状态机。

use dlms_cosem_kit::client::AssociationStep;
use dlms_cosem_kit::codec::Encode;
use dlms_cosem_kit::transport::wrapper::{StreamReassembler, Wpdu};
use std::collections::VecDeque;

/// 客户端 wrapper 端口（public client）。
pub(crate) const CLIENT_SAP: u16 = 0x10;
/// 对端逻辑设备 wrapper 端口（simulator `device_sap` 缺省 1）。
pub(crate) const SERVER_SAP: u16 = 0x01;
/// 首版最大 APDU（与 simulator `max_pdu_size` 缺省一致）。
pub(crate) const MAX_APDU: u16 = 1024;

/// 编码一个 client → server 的 wrapper PDU（8 字节头 + APDU）。
#[cfg(test)]
pub(crate) fn wrap(apdu: &[u8]) -> Result<Vec<u8>, String> {
    wrap_sap(CLIENT_SAP, SERVER_SAP, apdu)
}

/// 按配置的 wrapper SAP 编码（client → server）。
pub(crate) fn wrap_sap(client_sap: u16, server_sap: u16, apdu: &[u8]) -> Result<Vec<u8>, String> {
    let wpdu = Wpdu::new(client_sap, server_sap, apdu)
        .map_err(|e| format!("DLMS wrapper 编码失败: {e}"))?;
    let mut out = Vec::with_capacity(8 + apdu.len());
    wpdu.encode(&mut out)
        .map_err(|e| format!("DLMS wrapper 编码失败: {e}"))?;
    Ok(out)
}

/// 传输/协议错误分类：`Conn` 拆链接重关联；`Biz` 是对端明确拒绝（链路保留）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DlmsErr {
    Conn(String),
    Biz(String),
}

impl DlmsErr {
    pub(crate) fn msg(self) -> String {
        match self {
            Self::Conn(m) | Self::Biz(m) => m,
        }
    }

    /// 是否为接收/交换超时（超时分支包进 `Conn` 文本；T2.5 超时分类用）。
    pub(crate) fn is_timeout(&self) -> bool {
        matches!(self, Self::Conn(m) if m.contains("超时"))
    }
}

/// TCP 增量分帧：半帧等待、粘包排队、仅接受 server → client 方向。
pub(crate) struct DlmsDecoder {
    reasm: StreamReassembler,
    buf: Vec<u8>,
    frames: VecDeque<Vec<u8>>,
}

impl DlmsDecoder {
    #[cfg(test)]
    pub(crate) fn new(max_apdu: u16) -> Self {
        Self::with_ports(CLIENT_SAP, SERVER_SAP, max_apdu)
    }

    pub(crate) fn with_ports(client_sap: u16, server_sap: u16, max_apdu: u16) -> Self {
        Self {
            reasm: StreamReassembler::new(max_apdu).with_peer(server_sap, client_sap),
            buf: Vec::new(),
            frames: VecDeque::new(),
        }
    }

    /// 追加一段字节，返回最早完成的一个 APDU；后续 APDU 用 [`Self::pop`] 取。
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
        self.buf.extend_from_slice(bytes);
        loop {
            match self.reasm.next_pdu(&self.buf) {
                Ok(Some((wpdu, used))) => {
                    self.frames.push_back(wpdu.apdu.to_vec());
                    self.buf.drain(..used);
                }
                Ok(None) => break,
                Err(e) => return Err(format!("DLMS wrapper 分帧失败: {e}")),
            }
        }
        Ok(self.frames.pop_front())
    }

    pub(crate) fn pop(&mut self) -> Option<Vec<u8>> {
        self.frames.pop_front()
    }
}

/// 关联状态机（`ClientSession::SessionState` 之上的插件侧折叠）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AssocState {
    #[default]
    Disconnected,
    Associating,
    Associated,
    Failed,
}

impl AssocState {
    pub(crate) fn begin(self) -> Self {
        Self::Associating
    }

    /// AARE 处理结果 →（新状态, 业务结果）。非 `Established` 一律失败。
    pub(crate) fn apply_step(self, step: AssociationStep) -> (Self, Result<(), String>) {
        match step {
            AssociationStep::Established => (Self::Associated, Ok(())),
            AssociationStep::HlsReplyRequired => (
                Self::Failed,
                Err("DLMS 对端要求 HLS 认证（首版仅支持 none/low）".to_string()),
            ),
            AssociationStep::Rejected { result, diagnostic } => (
                Self::Failed,
                Err(format!("DLMS 关联被拒绝: {result:?} / {diagnostic:?}")),
            ),
            AssociationStep::Exception(e) => {
                (Self::Failed, Err(format!("DLMS 关联异常响应: {e:?}")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlms_cosem_kit::acse::{AssociationResult, Diagnostic, UserDiagnostic};

    #[test]
    fn wrap_roundtrip_header() {
        let w = wrap(&[0xC0, 0x01, 0x81]).unwrap();
        assert_eq!(&w[0..2], &0x0001u16.to_be_bytes(), "version");
        assert_eq!(&w[2..4], &CLIENT_SAP.to_be_bytes(), "source = client SAP");
        assert_eq!(&w[4..6], &SERVER_SAP.to_be_bytes(), "dest = server SAP");
        assert_eq!(&w[6..8], &0x0003u16.to_be_bytes(), "length");
        assert_eq!(&w[8..], &[0xC0, 0x01, 0x81]);
    }

    fn reply(apdu: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        Wpdu::new(SERVER_SAP, CLIENT_SAP, apdu)
            .unwrap()
            .encode(&mut out)
            .unwrap();
        out
    }

    #[test]
    fn decoder_handles_partial_and_coalesced_frames() {
        let mut d = DlmsDecoder::new(MAX_APDU);
        let f = reply(&[1, 2, 3]);
        assert!(d.feed(&f[..5]).unwrap().is_none(), "半帧不出包");
        assert_eq!(d.feed(&f[5..]).unwrap().unwrap(), vec![1, 2, 3]);

        let mut buf = reply(&[4]);
        buf.extend(reply(&[5]));
        assert_eq!(d.feed(&buf).unwrap().unwrap(), vec![4]);
        assert_eq!(d.pop().unwrap(), vec![5]);
        assert!(d.pop().is_none());
    }

    #[test]
    fn decoder_rejects_wrong_ports_and_oversized_length() {
        let mut d = DlmsDecoder::new(MAX_APDU);
        // 反方向（client → server）的帧不是客户端应接受的响应。
        let mut wrong = Vec::new();
        Wpdu::new(CLIENT_SAP, SERVER_SAP, &[1])
            .unwrap()
            .encode(&mut wrong)
            .unwrap();
        assert!(d.feed(&wrong).is_err(), "端口不匹配必须拒绝");

        let mut d = DlmsDecoder::new(MAX_APDU);
        let mut huge = Vec::new();
        huge.extend_from_slice(&0x0001u16.to_be_bytes()); // version
        huge.extend_from_slice(&SERVER_SAP.to_be_bytes());
        huge.extend_from_slice(&CLIENT_SAP.to_be_bytes());
        huge.extend_from_slice(&0xFFFFu16.to_be_bytes()); // 超 max_apdu
        assert!(d.feed(&huge).is_err(), "对端可控长度必须设界");
    }

    #[test]
    fn assoc_state_machine_classifies_steps() {
        assert_eq!(AssocState::Disconnected.begin(), AssocState::Associating);
        let (st, res) = AssocState::Associating.apply_step(AssociationStep::Established);
        assert_eq!(st, AssocState::Associated);
        assert!(res.is_ok());

        let (st, res) = AssocState::Associating.apply_step(AssociationStep::HlsReplyRequired);
        assert_eq!(st, AssocState::Failed);
        assert!(res.unwrap_err().contains("HLS"), "首版不支持 HLS");

        let (st, res) = AssocState::Associating.apply_step(AssociationStep::Rejected {
            result: AssociationResult::RejectedPermanent,
            diagnostic: Diagnostic::User(UserDiagnostic::NoReasonGiven),
        });
        assert_eq!(st, AssocState::Failed);
        assert!(res.unwrap_err().contains("拒绝"));
    }
}
