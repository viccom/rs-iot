//! 语义 trace（`TraceKind::Semantic`，§4.12）：收发 ASDU → 一行人读的协议语义行。
//!
//! `iec104` 库自管 socket（`Client::connect` 内部建连），外层拿不到裸字节；报文
//! trace 激活时以这些行替代 hex dump——每个收到的 ASDU 一行（类型 / COT / CA /
//! 信息对象取值），下发的总召与命令各一行，链路事件一行。行经
//! `io_trace::Semantic` 输出到 target `proto_trace`，只在该实例 trace 激活期间产生。
//!
//! spec：`docs/designs/2026-08-10-packet-trace-design.md`「覆盖状态回写」（语义日志面）；
//! 接入规范：`docs/guides/plugin-development-guide.md` §4.12。

use super::points::Event;
use super::CommandPayload;
use iec104::asdu::Asdu;
use iec104::cot::Cot;
use iec104::types_id::TypeId;
use serde_json::Value as Json;
use std::borrow::Cow;

/// 单行最多列出的信息对象数（超出折叠为 `+N`，防大帧撑爆一行日志）。
const MAX_ITEMS: usize = 16;

/// ASDU 类型名（IEC 60870-5-101 标识）。未列出的类型退回 `T<编号>`。
pub(crate) fn type_name(id: TypeId) -> Cow<'static, str> {
    match id {
        TypeId::M_SP_NA_1 => Cow::Borrowed("M_SP_NA_1"),
        TypeId::M_SP_TA_1 => Cow::Borrowed("M_SP_TA_1"),
        TypeId::M_DP_NA_1 => Cow::Borrowed("M_DP_NA_1"),
        TypeId::M_DP_TA_1 => Cow::Borrowed("M_DP_TA_1"),
        TypeId::M_ST_NA_1 => Cow::Borrowed("M_ST_NA_1"),
        TypeId::M_ST_TA_1 => Cow::Borrowed("M_ST_TA_1"),
        TypeId::M_BO_NA_1 => Cow::Borrowed("M_BO_NA_1"),
        TypeId::M_ME_NA_1 => Cow::Borrowed("M_ME_NA_1"),
        TypeId::M_ME_TA_1 => Cow::Borrowed("M_ME_TA_1"),
        TypeId::M_ME_NB_1 => Cow::Borrowed("M_ME_NB_1"),
        TypeId::M_ME_TB_1 => Cow::Borrowed("M_ME_TB_1"),
        TypeId::M_ME_NC_1 => Cow::Borrowed("M_ME_NC_1"),
        TypeId::M_ME_TC_1 => Cow::Borrowed("M_ME_TC_1"),
        TypeId::M_IT_NA_1 => Cow::Borrowed("M_IT_NA_1"),
        TypeId::M_SP_TB_1 => Cow::Borrowed("M_SP_TB_1"),
        TypeId::M_DP_TB_1 => Cow::Borrowed("M_DP_TB_1"),
        TypeId::M_ST_TB_1 => Cow::Borrowed("M_ST_TB_1"),
        TypeId::M_BO_TB_1 => Cow::Borrowed("M_BO_TB_1"),
        TypeId::M_ME_ND_1 => Cow::Borrowed("M_ME_ND_1"),
        TypeId::C_IC_NA_1 => Cow::Borrowed("C_IC_NA_1"),
        TypeId::C_CI_NA_1 => Cow::Borrowed("C_CI_NA_1"),
        TypeId::C_RD_NA_1 => Cow::Borrowed("C_RD_NA_1"),
        TypeId::C_CS_NA_1 => Cow::Borrowed("C_CS_NA_1"),
        TypeId::C_TS_NA_1 => Cow::Borrowed("C_TS_NA_1"),
        TypeId::C_SC_NA_1 => Cow::Borrowed("C_SC_NA_1"),
        TypeId::C_DC_NA_1 => Cow::Borrowed("C_DC_NA_1"),
        TypeId::C_RC_NA_1 => Cow::Borrowed("C_RC_NA_1"),
        TypeId::C_SE_NA_1 => Cow::Borrowed("C_SE_NA_1"),
        TypeId::C_SE_NB_1 => Cow::Borrowed("C_SE_NB_1"),
        TypeId::C_SE_NC_1 => Cow::Borrowed("C_SE_NC_1"),
        TypeId::C_BO_NA_1 => Cow::Borrowed("C_BO_NA_1"),
        other => Cow::Owned(format!("T{}", other as u8)),
    }
}

/// 传送原因（COT）短名。组召唤保留组号，未列出的退回 `cot<编号>`。
pub(crate) fn cot_name(cot: Cot) -> Cow<'static, str> {
    match cot {
        Cot::Cyclic => Cow::Borrowed("cyc"),
        Cot::Background => Cow::Borrowed("back"),
        Cot::SpontaneousData => Cow::Borrowed("spont"),
        Cot::Initiated => Cow::Borrowed("init"),
        Cot::Request => Cow::Borrowed("req"),
        Cot::Activation => Cow::Borrowed("act"),
        Cot::ActivationConfirmation => Cow::Borrowed("actcon"),
        Cot::Deactivation => Cow::Borrowed("deact"),
        Cot::DeactivationConfirmation => Cow::Borrowed("deactcon"),
        Cot::ActivationTermination => Cow::Borrowed("actterm"),
        Cot::InterrogationGeneral => Cow::Borrowed("inrogen"),
        Cot::InterrogationGroup1 => Cow::Borrowed("inro1"),
        Cot::InterrogationGroup2 => Cow::Borrowed("inro2"),
        Cot::InterrogationGroup3 => Cow::Borrowed("inro3"),
        Cot::InterrogationGroup4 => Cow::Borrowed("inro4"),
        Cot::InterrogationGroup5 => Cow::Borrowed("inro5"),
        Cot::InterrogationGroup6 => Cow::Borrowed("inro6"),
        Cot::InterrogationGroup7 => Cow::Borrowed("inro7"),
        Cot::InterrogationGroup8 => Cow::Borrowed("inro8"),
        Cot::InterrogationGroup9 => Cow::Borrowed("inro9"),
        Cot::InterrogationGroup10 => Cow::Borrowed("inro10"),
        Cot::InterrogationGroup11 => Cow::Borrowed("inro11"),
        Cot::InterrogationGroup12 => Cow::Borrowed("inro12"),
        Cot::InterrogationGroup13 => Cow::Borrowed("inro13"),
        Cot::InterrogationGroup14 => Cow::Borrowed("inro14"),
        Cot::InterrogationGroup15 => Cow::Borrowed("inro15"),
        Cot::InterrogationGroup16 => Cow::Borrowed("inro16"),
        Cot::CounterInterrogationGeneral => Cow::Borrowed("cinrogen"),
        Cot::CounterInterrogationGroup1 => Cow::Borrowed("cinro1"),
        Cot::CounterInterrogationGroup2 => Cow::Borrowed("cinro2"),
        Cot::CounterInterrogationGroup3 => Cow::Borrowed("cinro3"),
        Cot::CounterInterrogationGroup4 => Cow::Borrowed("cinro4"),
        other => Cow::Owned(format!("cot{}", other as u8)),
    }
}

/// 收到的 ASDU 一行：`<类型> cot=<COT> ca=<公共地址> oa=<起源地址> neg=<P/N> <IOA=值>…`。
///
/// - 信息对象按 `IOA=值` 列出（质量位无效的值带 `?` 后缀），超过 [`MAX_ITEMS`] 个
///   折叠为 `+N`；值用紧凑 JSON（`true` / `-3.25` / `2`）。
/// - 命令确认（`points::Event::CommandAck`）追加在 `ack:` 之后。
pub(crate) fn describe_asdu(a: &Asdu, events: &[Event]) -> String {
    let mut items: Vec<String> = Vec::new();
    let mut acks: Vec<String> = Vec::new();
    let mut total = 0usize;
    for ev in events {
        match ev {
            Event::Point(p) => {
                total += 1;
                if items.len() < MAX_ITEMS {
                    items.push(format!(
                        "{}={}{}",
                        p.ioa,
                        compact(&p.value),
                        if p.invalid { "?" } else { "" }
                    ));
                }
            }
            Event::CommandAck(k) => acks.push(format!(
                "{} ca={} ioa={}",
                if k.ok { "actcon" } else { "negcon" },
                k.ca,
                k.ioa
            )),
        }
    }
    let mut line = format!(
        "{} cot={} ca={} oa={} neg={}{}",
        type_name(a.type_id),
        cot_name(a.cot),
        a.address_field,
        a.originator_address,
        u8::from(a.negative),
        if a.test { " test" } else { "" }
    );
    if total > 0 {
        line.push(' ');
        line.push_str(&items.join(" "));
        if total > items.len() {
            line.push_str(&format!(" +{}", total - items.len()));
        }
    }
    if !acks.is_empty() {
        line.push_str(&format!("  ack: {}", acks.join(", ")));
    }
    line
}

/// 下发的总召一行。
pub(crate) fn interrogation(ca: u16, oa: u8) -> String {
    format!("C_IC_NA_1 cot=act ca={ca} oa={oa} 总召")
}

/// 下发的命令一行（select / execute 两半程各一行）。
pub(crate) fn command(
    id: TypeId,
    ca: u16,
    ioa: u32,
    payload: CommandPayload,
    select: bool,
) -> String {
    format!(
        "{} cot=act ca={ca} ioa={ioa} {} {}",
        type_name(id),
        payload_desc(payload),
        if select { "select" } else { "execute" }
    )
}

/// 命令载荷的人读形式（线上字段名：SCO / DCO / RCS / S/E 位的取值）。
pub(crate) fn payload_desc(p: CommandPayload) -> String {
    match p {
        CommandPayload::Single(on) => format!("sco={}", u8::from(on)),
        CommandPayload::Double(on) => format!("dco={}", u8::from(on)),
        CommandPayload::Step(up) => format!("rcs={}", u8::from(up)),
        CommandPayload::Bitstring(bits) => format!("bo=0x{bits:08X}"),
        CommandPayload::Normalized(nva) => format!("nva={nva}"),
        CommandPayload::Scaled(sva) => format!("sva={sva}"),
        CommandPayload::Setpoint(f) => format!("setp={f}"),
    }
}

/// 命令确认结果一行（`actcon` / `negcon` / 超时）。
pub(crate) fn ack(
    ca: u16,
    ioa: u32,
    phase: &str,
    elapsed_ms: u128,
    result: &Result<(), String>,
) -> String {
    match result {
        Ok(()) => format!("{phase} ca={ca} ioa={ioa} actcon（{elapsed_ms}ms）"),
        Err(e) => format!("{phase} ca={ca} ioa={ioa} 未获正向确认（{elapsed_ms}ms）: {e}"),
    }
}

/// 点表未映射的收到的点（诊断点表错位 / 漏点最常见的一手证据）。
pub(crate) fn unmapped(ca: u16, ioa: u32, tid: TypeId) -> String {
    format!(
        "未映射点（点表无此地址）: {} ca={ca} ioa={ioa}",
        type_name(tid)
    )
}

fn compact(v: &Json) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "?".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::builtin::iec104_client::{asdu, points};
    use iec104::types_id::TypeId;

    #[test]
    fn type_and_cot_names_cover_common_ids_and_fall_back() {
        assert_eq!(type_name(TypeId::M_ME_NC_1), "M_ME_NC_1");
        assert_eq!(type_name(TypeId::C_SC_NA_1), "C_SC_NA_1");
        assert_eq!(cot_name(Cot::SpontaneousData), "spont");
        assert_eq!(cot_name(Cot::ActivationTermination), "actterm");
        assert_eq!(cot_name(Cot::InterrogationGroup7), "inro7");
        // 未列出：其余传送原因退回编号
        assert_eq!(cot_name(Cot::Unused), "cot0");
    }

    #[test]
    fn describe_asdu_lists_values_and_folds_long_frames() {
        let asdu = asdu::single_command_asdu(1, 100, true, false);
        let mut events = Vec::new();
        for i in 0..(MAX_ITEMS + 5) as u32 {
            events.push(Event::Point(points::PointUpdate {
                ca: 1,
                ioa: 100 + i,
                tid: TypeId::M_ME_NC_1,
                value: Json::from(i as f64 / 4.0),
                cot: Cot::SpontaneousData,
                invalid: false,
            }));
        }
        let line = describe_asdu(&asdu, &events);
        // 类型取自 ASDU 头；取值列出前 MAX_ITEMS 个，其余折叠
        assert!(line.starts_with("C_SC_NA_1 cot=act ca=1"), "{line}");
        assert!(line.contains("100=0.0 101=0.25"), "{line}");
        assert!(line.contains("115=3.75 +5"), "{line}");
        assert!(line.ends_with("+5"), "{line}");
        assert!(!line.contains("116="), "{line}");
    }

    #[test]
    fn describe_asdu_marks_invalid_quality_and_acks() {
        let asdu = asdu::interrogation_asdu(7);
        let events = vec![
            Event::Point(points::PointUpdate {
                ca: 7,
                ioa: 3,
                tid: TypeId::M_SP_NA_1,
                value: Json::Bool(true),
                cot: Cot::SpontaneousData,
                invalid: true,
            }),
            Event::CommandAck(points::CommandAck {
                ca: 7,
                ioa: 0,
                ok: false,
            }),
        ];
        let line = describe_asdu(&asdu, &events);
        assert!(line.contains("3=true?"), "{line}");
        assert!(line.ends_with("ack: negcon ca=7 ioa=0"), "{line}");
    }

    #[test]
    fn command_and_ack_lines() {
        let line = command(
            TypeId::C_SE_NC_1,
            1,
            200,
            CommandPayload::Setpoint(12.5),
            true,
        );
        assert_eq!(line, "C_SE_NC_1 cot=act ca=1 ioa=200 setp=12.5 select");
        assert_eq!(payload_desc(CommandPayload::Bitstring(5)), "bo=0x00000005");
        let ok: Result<(), String> = Ok(());
        assert!(ack(1, 200, "execute", 12, &ok).contains("actcon（12ms）"));
        let neg: Result<(), String> = Err("IEC104 负确认".into());
        assert!(ack(1, 200, "select", 30, &neg).contains("未获正向确认"));
    }
}
