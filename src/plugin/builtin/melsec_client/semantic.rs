//! 语义 trace（`TraceKind::Semantic`，§4.12）：SLMP 收发 → 一行人读的协议语义行。
//!
//! `plc-comm-slmp` 库自管 socket（`SlmpClient::connect` 内部建连），外层拿不到
//! 裸字节；报文 trace 激活时以这些行替代 hex dump——每个读段 / 写命令 / 写后回读
//! 各有 TX 与 RX 两行，建连一行。行经 `io_trace::Semantic` 输出到 target
//! `proto_trace`，只在该实例 trace 激活期间产生。
//!
//! 行首标签：`RD`（批量读）、`WR`（写）、`VR`（写后回读）。
//!
//! spec：`docs/designs/2026-08-10-packet-trace-design.md`「覆盖状态回写」（语义日志面）；
//! 接入规范：`docs/guides/plugin-development-guide.md` §4.12。

use super::address::Kind;
use super::collect::{PointSpec, ReadPlan};
use super::WriteData;

/// 批量读请求：`RD <起始地址> x<点数> word|bit`。
pub(crate) fn read(plan: &ReadPlan) -> String {
    format!(
        "RD {} x{} {}",
        plan.start,
        plan.points,
        if plan.bit { "bit" } else { "word" }
    )
}

/// 写命令请求：`WR <地址> <类型> <载荷>`。
pub(crate) fn write(kind: Kind, spec: &PointSpec, data: &WriteData) -> String {
    format!(
        "WR {} {} {}",
        spec.addr,
        super::kind_name(kind),
        write_data(data)
    )
}

/// 写后回读请求：`VR <地址> x1`。
pub(crate) fn verify(spec: &PointSpec) -> String {
    format!("VR {} x1（写后回读）", spec.addr)
}

/// 写载荷的人读形式。
pub(crate) fn write_data(data: &WriteData) -> String {
    match data {
        WriteData::Words(v) => format!("words={v:?}"),
        WriteData::DWords(v) => format!("dwords={v:?}"),
        WriteData::Floats(v) => format!("f32={v:?}"),
        WriteData::Bits(v) => format!("bits={v:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plc_comm_slmp::{SlmpDeviceAddress, SlmpDeviceCode, SlmpPlcProfile};

    fn spec(code: SlmpDeviceCode, no: u32, kind: Kind) -> PointSpec {
        PointSpec {
            field: "f".into(),
            addr: SlmpDeviceAddress::new(code, no, SlmpPlcProfile::QnU),
            kind,
        }
    }

    fn plan(code: SlmpDeviceCode, start_no: u32, points: u16, bit: bool) -> ReadPlan {
        ReadPlan {
            start: SlmpDeviceAddress::new(code, start_no, SlmpPlcProfile::QnU),
            points,
            bit,
            members: Vec::new(),
        }
    }

    #[test]
    fn read_line_has_addr_count_and_width() {
        assert!(read(&plan(SlmpDeviceCode::D, 100, 8, false)).starts_with("RD D100 x8 word"));
        assert!(read(&plan(SlmpDeviceCode::M, 0, 16, true)).ends_with("x16 bit"));
    }

    #[test]
    fn write_lines_carry_kind_and_payload() {
        let s = spec(SlmpDeviceCode::D, 200, Kind::U16);
        assert_eq!(
            write(Kind::U16, &s, &WriteData::Words(vec![15])),
            "WR D200 u16 words=[15]"
        );
        assert_eq!(write_data(&WriteData::Bits(vec![true])), "bits=[true]");
        assert_eq!(write_data(&WriteData::Floats(vec![1.5])), "f32=[1.5]");
        assert!(verify(&s).starts_with("VR D200 x1"));
    }
}
