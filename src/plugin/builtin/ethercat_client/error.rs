//! EtherCAT 错误分类（缺口 G5）。
//!
//! ethercrab 0.7.1 把「载荷超 4 字节的 SDO 写」「邮箱 abort」「PDU 超时」「链路
//! 故障」挤进少数几个变体，其中 `Error::Internal` 语义尤其粗（设计 §5-G5：连 4
//! 字节限制都用它）。上层必须区分两类处置：
//!
//! - 链路类：总线/对端不可用，需要重连（丢组、重走 ESM）；
//! - 业务类：点表或载荷本身不对，只拒绝这一次，链路保持。
//!
//! 把业务失败当链路失败，一次误配就能拆掉整条总线；把链路失败当业务失败，实例
//! 会停在「假活」（持续报单点错误但永不重连）。

use ethercrab::error::{Error as EtherCrabError, MailboxError};

/// 分类结果。四个变体一一对应设计 §5-G5 列出的四类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EcatError {
    /// 链路类：需要重建组 / 重连。
    Link(String),
    /// AL 状态机类：从站停在某个 AL 状态并带状态码（设计 §8 要求逐一映射成可读
    /// 文本，禁止「未知 AL 错误」兜底）。
    Al { state: String, code: String },
    /// SDO abort 类：业务失败，不拆链（对端明确拒绝了这个对象访问）。
    ///
    /// `code` 取上游 `CoeAbortCode` 的 Display（形如
    /// `0x06090030: Value range of parameter exceeded`）。不在本仓另建一张
    /// abort code 表：那是把 ETG.1000.6 表 41 抄第二遍，抄错就是错的诊断文本。
    SdoAbort { code: String, index: u16, sub: u8 },
    /// 配置类：点表 / 实例配置非法，拒绝启动或拒写。
    Config(String),
}

impl EcatError {
    /// 是否属于「必须重连」的链路类故障。
    ///
    /// 判定刻意保守：`SdoAbort` / `Config` 永不重连（对端明确答复了，链路是好的）；
    /// 超时与收发失败一律算链路（宁可多重连一次，也不要在死链上假装采集）。
    #[must_use]
    pub(crate) fn is_link(&self) -> bool {
        matches!(self, Self::Link(_))
    }
}

impl std::fmt::Display for EcatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Link(m) => write!(f, "链路故障: {m}"),
            Self::Al { state, code } => write!(f, "从站未进入 {state}（AL 状态码 {code}）"),
            Self::SdoAbort { code, index, sub } => {
                write!(f, "SDO 拒绝 0x{index:04X}:{sub} abort={code}")
            }
            Self::Config(m) => write!(f, "配置/点表非法: {m}"),
        }
    }
}

impl std::error::Error for EcatError {}

/// 把 ethercrab 的错误映射成四类。
///
/// 归属原则（设计 §5-G5）：**对端明确拒绝 = 业务类（不拆链）；对端无响应 = 链路类**。
///
/// 据此，邮箱 *超时* 归链路而不归业务：超时意味着从站邮箱卡住或没答，无法与
/// 「总线断了」区分；只有从站明确回了 abort 才可能是业务拒绝。反过来若把超时当
/// 业务失败，实例会在一条实际已死的总线上持续刷单点错误、永不重连（假活）。
#[must_use]
pub(crate) fn classify(e: &EtherCrabError) -> EcatError {
    match e {
        EtherCrabError::Mailbox(MailboxError::Aborted { code, address, sub_index }) => {
            EcatError::SdoAbort {
                code: code.to_string(),
                index: *address,
                sub: *sub_index,
            }
        }
        // 从站把 AL status code 直接报上来（error.rs:94）。这是设计 §8「AL 状态码
        // 逐一映射为可读文本」的落点：用上游 Display（已含 0x 码 + 语义，见
        // al_status_code.rs:121-127），本仓不复制一份码表——抄错就是错的诊断。
        // 归业务类：对端明确告知了原因，重连不会改变它。
        EtherCrabError::SubDevice(code) => EcatError::Al {
            state: "当前请求态".to_string(),
            code: code.to_string(),
        },
        // DC 目前只有「找不到参考从站」一种错误，且首版不做 DC 控制环；发生在
        // 配置阶段，属配置类（重连不会变好）。
        EtherCrabError::DistributedClock(d) => {
            EcatError::Config(format!("分布式时钟配置不可用: {d}"))
        }
        // 从站**压根没有 CoE 邮箱**（只有 SII 声明了 CoE 的从站才有）。这是设备的静态
        // 属性，重连一万次也不会变：点表对一台纯 I/O 从站写 `ecat:0:sdo:...` 就会走到
        // 这里。归链路类的后果是整条总线为一个点反复重建，且日志里永远看不到「这个从站
        // 不支持 SDO」这句真话——T7 的 e2e 实测把它逼了出来。
        EtherCrabError::Mailbox(MailboxError::NoReadMailbox)
        | EtherCrabError::Mailbox(MailboxError::NoWriteMailbox) => EcatError::Config(format!(
            "该从站没有可用邮箱（不支持 CoE SDO 访问）：{e}；请改用过程数据点 ecat:N:i/o:... 或换支持 CoE 的从站"
        )),
        // 响应超长 / 响应非法：载荷与对象不匹配，同样是「这一笔不对」而不是链路坏了。
        // 归 Config 后写命令拿到确定错误文本，过程数据继续跑（§5-G5）。
        e @ EtherCrabError::Mailbox(
            MailboxError::TooLong { .. } | MailboxError::SdoResponseInvalid { .. },
        ) => EcatError::Config(format!("SDO 载荷与对象不匹配: {e}")),
        // 其余邮箱故障（含 InvalidCount / Emergency）：无法与「对端没答」区分，按链路处理。
        EtherCrabError::Mailbox(m) => EcatError::Link(format!("邮箱故障: {m}")),
        // 状态迁移超时单列：它是「从站不肯进到我们请求的状态」，不是链路坏了。
        //
        // 现场最典型的就是 SAFE-OP 从站拒绝进 OP（输出数据未生效 / SM 配置不对 /
        // 从站在做内部自检）。这类拒绝在**重建主站之后一模一样**，所以按链路类
        // 处理只会让实例无限重连、永远不出数——正是本文件开头警告的「假活」。
        // 归 Al 后实例带着可读文本停下来，运维看日志就知道去找从站。
        // （Lane B e2e `ecat_stays_failed_when_slave_refuses_op` 是这条的回归锁。）
        EtherCrabError::Timeout(ethercrab::error::TimeoutError::StateTransition) => EcatError::Al {
            state: "请求态".to_string(),
            code: "状态迁移超时：从站在超时内未进入请求的 AL 状态（检查从站是否拒绝进 OP）"
                .to_string(),
        },
        // 其余超时（PDU / EEPROM / 邮箱应答与回声）：帧根本没回来，无法与「总线断了」
        // 区分，按链路处理触发重连。
        EtherCrabError::Timeout(t) => EcatError::Link(format!("超时: {t:?}")),
        EtherCrabError::WorkingCounter { expected, received } => EcatError::Link(format!(
            "工作计数器不符（期望 {expected}，实际 {received}）——从站未按预期命中数据报"
        )),
        EtherCrabError::SendFrame | EtherCrabError::ReceiveFrame => {
            EcatError::Link(format!("收发失败: {e:?}"))
        }
        EtherCrabError::PartialSend { len, sent } => {
            EcatError::Link(format!("帧只发出 {sent}/{len} 字节"))
        }
        // 状态迁移失败：从站回了 AL 状态码，是设备侧原因，重连前应先报状态码。
        // 字段名以 src/error.rs:79-88 为准：expected / actual / configured_address。
        EtherCrabError::InvalidState { expected, actual, configured_address } => EcatError::Al {
            state: format!("{expected:?}（实际停在 {actual:?}）"),
            code: format!("从站 {configured_address:#06x} 拒绝了该状态"),
        },
        EtherCrabError::StateTransition => EcatError::Al {
            state: "请求态".to_string(),
            code: "状态迁移被从站拒绝（详见 AL status code 寄存器 0x0134）".to_string(),
        },
        // 配置/容量类：都是「我方点表或上限不对」，重连也不会变好。
        EtherCrabError::PdiTooLong { max_length, desired_length } => EcatError::Config(format!(
            "过程数据总长 {desired_length} 字节超出实例上限 {max_length}（裁点表或提高 MAX_PDI）"
        )),
        EtherCrabError::Capacity(item) => {
            EcatError::Config(format!("容量不足（{item:?}），需调低实例上限或裁点表"))
        }
        EtherCrabError::Topology => {
            EcatError::Config("拓扑异常（发现阶段失败）".to_string())
        }
        EtherCrabError::NotFound { item, index } => {
            EcatError::Config(format!("找不到目标（{item:?}，index {index:?}）"))
        }
        EtherCrabError::UnknownSubDevice => EcatError::Config("未知从站".to_string()),
        EtherCrabError::IntegerTypeConversion => {
            EcatError::Config("数值无法转换为目标线格式类型".to_string())
        }
        EtherCrabError::StringTooLong { max_length, string_length } => EcatError::Config(format!(
            "字符串长度 {string_length} 超出固定缓冲 {max_length}"
        )),
        EtherCrabError::Wire(w) => EcatError::Link(format!("线格式解码失败: {w:?}")),
        EtherCrabError::Eeprom(er) => EcatError::Link(format!("EEPROM 读失败: {er:?}")),
        EtherCrabError::Pdu(p) => EcatError::Link(format!("PDU 故障: {p:?}")),
        // Internal 被上游同时用于「>4 字节 SDO 写」与真内部错误（§5-G5 的病根）。
        // 本插件自己实现了 >4B 路径，因此走到这里只剩「不该发生」，按链路处理
        // 触发重连，同时保留原文供排障。
        other @ EtherCrabError::Internal => {
            EcatError::Link(format!("上游内部错误（不应发生）: {other:?}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ethercrab::error::{CoeAbortCode, Item, PduError};

    /// §5-G5 验收：**每一类**都要有归属断言，且 `is_link()` 必须与处置一致。
    ///
    /// 为什么逐变体列：`classify` 的价值全在「这条错该重连还是该只拒这一次」。
    /// 漏一个变体 = 该类错误落进 `other =>` 兜底，而兜底是链路类——于是一个点表写错
    /// 就能让实例在死循环重连里假活。表格化断言让「新增变体没归类」直接编译不过或红。
    #[test]
    fn every_category_maps_to_the_right_disposition() {
        let cases: Vec<(EtherCrabError, bool, &str)> = vec![
            // ---- 链路类（is_link = true）----
            (
                EtherCrabError::Timeout(ethercrab::error::TimeoutError::Pdu),
                true,
                "超时",
            ),
            // 从站拒绝状态迁移 ≠ 链路故障：必须**不**重连（否则无限重连假活）。
            (
                EtherCrabError::Timeout(ethercrab::error::TimeoutError::StateTransition),
                false,
                "状态迁移超时",
            ),
            (EtherCrabError::SendFrame, true, "收发"),
            (EtherCrabError::ReceiveFrame, true, "收发"),
            (
                EtherCrabError::PartialSend { len: 100, sent: 10 },
                true,
                "只发出 10/100",
            ),
            (
                EtherCrabError::WorkingCounter {
                    expected: 3,
                    received: 1,
                },
                true,
                "工作计数器不符（期望 3，实际 1）",
            ),
            (EtherCrabError::Pdu(PduError::Decode), true, "PDU"),
            (
                EtherCrabError::Mailbox(ethercrab::error::MailboxError::InvalidCount),
                true,
                "邮箱",
            ),
            // ---- 业务/配置类（is_link = false：重连不会变好）----
            (
                EtherCrabError::Mailbox(ethercrab::error::MailboxError::NoReadMailbox),
                false,
                "no read",
            ),
            (
                EtherCrabError::Mailbox(ethercrab::error::MailboxError::NoWriteMailbox),
                false,
                "no write",
            ),
            (
                EtherCrabError::Mailbox(ethercrab::error::MailboxError::TooLong {
                    address: 0x2001,
                    sub_index: 0,
                }),
                false,
                "too long",
            ),
            (
                EtherCrabError::Mailbox(ethercrab::error::MailboxError::SdoResponseInvalid {
                    address: 0x2000,
                    sub_index: 1,
                }),
                false,
                "0x2000",
            ),
            (EtherCrabError::Capacity(Item::SubDevice), false, "容量不足"),
            (EtherCrabError::Topology, false, "拓扑"),
            (
                EtherCrabError::PdiTooLong {
                    max_length: 512,
                    desired_length: 900,
                },
                false,
                "512",
            ),
            (
                EtherCrabError::NotFound {
                    item: Item::SubDevice,
                    index: Some(4),
                },
                false,
                "找不到",
            ),
            (EtherCrabError::UnknownSubDevice, false, "未知从站"),
            (EtherCrabError::IntegerTypeConversion, false, "转换"),
            (
                EtherCrabError::StringTooLong {
                    max_length: 8,
                    string_length: 40,
                },
                false,
                "超出固定缓冲",
            ),
            (
                EtherCrabError::DistributedClock(
                    ethercrab::error::DistributedClockError::NoReference,
                ),
                false,
                "分布式时钟",
            ),
            (
                EtherCrabError::InvalidState {
                    expected: ethercrab::SubDeviceState::Op,
                    actual: ethercrab::SubDeviceState::SafeOp,
                    configured_address: 0x1001,
                },
                false,
                "从站 0x1001",
            ),
            (EtherCrabError::StateTransition, false, "状态迁移"),
        ];
        for (e, expect_link, needle) in cases {
            let c = classify(&e);
            assert_eq!(
                c.is_link(),
                expect_link,
                "{e:?} 归类成 {c:?}（is_link={}），期望 is_link={expect_link}",
                c.is_link()
            );
            let text = c.to_string();
            assert!(
                text.contains(needle),
                "{e:?} 的诊断文本 {text:?} 应包含 {needle:?}（现场要靠这句话定位）"
            );
        }
    }

    #[test]
    fn abort_is_business_and_carries_the_real_code() {
        // 对端明确拒绝 = 业务类。把 abort 当链路故障会让「一个只读对象写错」拆掉整条总线。
        let e = classify(&EtherCrabError::Mailbox(MailboxError::Aborted {
            code: CoeAbortCode::ValueOutOfRange,
            address: 0x2002,
            sub_index: 0,
        }));
        assert!(!e.is_link());
        let text = e.to_string();
        assert!(text.contains("0x2002"), "{text}");
        // abort code 原文必须在（设计 §5-G2 验收：对端 abort 返回**真实** abort 码）。
        assert!(
            text.contains("0x06090030") || text.contains("range"),
            "{text}"
        );
    }

    #[test]
    fn al_status_code_is_reported_verbatim_not_as_unknown() {
        // 设计 §8：AL 状态码逐一映射成可读文本，禁止「未知 AL 错误」兜底。
        let e = classify(&EtherCrabError::SubDevice(
            ethercrab::AlStatusCode::InvalidSyncManagerConfiguration,
        ));
        assert!(!e.is_link(), "对端报了状态码 = 它活着，重连不改变结果");
        let text = e.to_string();
        assert!(!text.contains("未知"), "不得用『未知 AL 错误』兜底：{text}");
        assert!(!text.is_empty());
    }

    #[test]
    fn no_mailbox_is_not_a_link_fault_regression() {
        // T7 的 e2e 实测回来的回归锁：从站没有 CoE 邮箱时，上游给 NoReadMailbox。
        // 这条曾被兜底分支当链路故障 ⇒ 实例对一台永远不可能支持 SDO 的设备无限重连。
        let e = classify(&EtherCrabError::Mailbox(MailboxError::NoReadMailbox));
        assert!(matches!(e, EcatError::Config(_)), "{e:?}");
        assert!(e.to_string().contains("不支持 CoE SDO 访问"), "{e}");
    }
}
