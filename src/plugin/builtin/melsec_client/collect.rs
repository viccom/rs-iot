//! 采集编排：点位 → 批量读段规划，库读回的原始字/位 → `SampleValue`。
//!
//! 字序依据（2026-12-12 对码核实）：`plc-comm-slmp` 的 dword 拆字为
//! `words[0]=low, words[1]=high`（`client.rs` `write_dwords`），`read_float32s` 走
//! `f32::from_bits(dword)`——即 **low-high**；simulator 的 `melsec.word_order` 默认同为
//! `low_high`，故本模块不做字序开关。

use super::address::Kind;
use crate::types::SampleValue;
use plc_comm_slmp::{SlmpDeviceAddress, SlmpPlcProfile};

/// 一个已解析点位。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PointSpec {
    /// `Sample.values` 的 key。
    pub(crate) field: String,
    /// 协议地址（设备码 + 号，进制由 profile 决定）。
    pub(crate) addr: SlmpDeviceAddress,
    /// 值类型。
    pub(crate) kind: Kind,
}

impl PointSpec {
    /// 占用的字/位数（dword 类为 2）。
    #[must_use]
    pub(crate) fn width(&self) -> u32 {
        match self.kind {
            Kind::U32 | Kind::I32 | Kind::F32 => 2,
            _ => 1,
        }
    }
}

/// 相邻点位合并成批量读时允许的最大空洞（字/位）的缺省值。可经 `max_merge_gap` 配置。
///
/// 取舍：一次请求覆盖未映射区段会让**整段**失败（simulator 与真实 PLC 皆有 extent
/// 限制，L-9），因此空洞上限要小；但每段都是一次往返，切太碎会拖慢整轮采集。
/// 16 字/位覆盖常见的「寄存器块内相邻参数」形态。
pub(crate) const DEFAULT_MAX_MERGE_GAP: u32 = 16;

/// 一段批量读。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadPlan {
    /// 段起点地址。
    pub(crate) start: SlmpDeviceAddress,
    /// 段内点数（字或位，按 `bit` 语义）。
    pub(crate) points: u16,
    /// 是否位设备段。
    pub(crate) bit: bool,
    /// 段内点位（按地址号升序）。
    pub(crate) members: Vec<PointSpec>,
}

/// 点表 → 批量读段：按（设备码, 字/位）分组，组内按地址号排序，
/// 相邻空洞 ≤ `max_merge_gap` 合并。
#[must_use]
pub(crate) fn plan_reads(
    points: &[PointSpec],
    profile: SlmpPlcProfile,
    max_merge_gap: u32,
) -> Vec<ReadPlan> {
    let mut sorted: Vec<PointSpec> = points.to_vec();
    // 排序键：设备码（仅取稳定序）→ 位/字 → 地址号；随后线性分段。
    sorted.sort_by_key(|p| {
        (
            p.addr.code() as u16,
            if p.kind == Kind::Bit { 1u8 } else { 0u8 },
            p.addr.number(),
        )
    });

    let mut plans: Vec<ReadPlan> = Vec::new();
    let mut members: Vec<PointSpec> = Vec::new();
    let mut cur_end: u32 = 0;
    for p in sorted {
        let continues = !members.is_empty()
            && members[0].addr.code() == p.addr.code()
            && (members[0].kind == Kind::Bit) == (p.kind == Kind::Bit)
            && p.addr.number() <= cur_end.saturating_add(max_merge_gap);
        if !continues && !members.is_empty() {
            plans.push(build_plan(&members, profile));
            members.clear();
        }
        if members.is_empty() {
            cur_end = p.addr.number();
        }
        cur_end = cur_end.max(p.addr.number() + p.width());
        members.push(p);
    }
    if !members.is_empty() {
        plans.push(build_plan(&members, profile));
    }
    plans
}

fn build_plan(members: &[PointSpec], profile: SlmpPlcProfile) -> ReadPlan {
    let first = members.first().expect("非空分组");
    let last = members.last().expect("非空分组");
    let start_no = first.addr.number();
    ReadPlan {
        start: SlmpDeviceAddress::new(first.addr.code(), start_no, profile),
        points: (last.addr.number() + last.width() - start_no) as u16,
        bit: first.kind == Kind::Bit,
        members: members.to_vec(),
    }
}

/// 库读回的原始字/位 → `SampleValue`（`words` 为 u16 序列，dword 按 low-high 两字）。
pub(crate) fn to_sample_value(kind: Kind, words: &[u16]) -> Result<SampleValue, String> {
    match kind {
        Kind::Bit => match words.first() {
            Some(w) => Ok(SampleValue::Bool(*w != 0)),
            None => Err("位点缺少数据".to_string()),
        },
        Kind::U16 => one(words).map(|w| SampleValue::UInt(u64::from(w))),
        Kind::I16 => {
            one(words).map(|w| SampleValue::Int(i16::from_be_bytes(w.to_be_bytes()) as i64))
        }
        Kind::U32 | Kind::I32 | Kind::F32 => pair(words).map(|d| match kind {
            Kind::U32 => SampleValue::UInt(u64::from(d)),
            Kind::I32 => SampleValue::Int(d as i32 as i64),
            _ => SampleValue::Float(f32::from_bits(d) as f64),
        }),
    }
}

fn one(words: &[u16]) -> Result<u16, String> {
    words
        .first()
        .copied()
        .ok_or_else(|| "字数据为空".to_string())
}

/// low-high 双字 → u32（与库的 dword 拆字一致）。
fn pair(words: &[u16]) -> Result<u32, String> {
    if words.len() < 2 {
        return Err(format!("dword 需 2 字，实际 {}", words.len()));
    }
    Ok(u32::from(words[0]) | (u32::from(words[1]) << 16))
}

/// 一段批量读的响应 → 各点位的取值结果（失败点位带原因，不拖累同段其它点）。
#[must_use]
pub(crate) fn extract_from_plan(
    plan: &ReadPlan,
    data: &[u16],
) -> Vec<(String, Result<SampleValue, String>)> {
    plan.members
        .iter()
        .map(|m| {
            let off = (m.addr.number() - plan.start.number()) as usize;
            let w = m.width() as usize;
            let res = if off + w > data.len() {
                Err(short_data(w, data.len().saturating_sub(off)))
            } else {
                to_sample_value(m.kind, &data[off..off + w])
            };
            (m.field.clone(), res)
        })
        .collect()
}

/// 响应长度不足时的坏值原因。
#[must_use]
pub(crate) fn short_data(need: usize, got: usize) -> String {
    format!("响应数据不足：需 {need}，实际 {got}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use plc_comm_slmp::{SlmpDeviceCode, SlmpPlcProfile};
    use std::collections::BTreeMap;

    fn pt(field: &str, code: SlmpDeviceCode, no: u32, kind: Kind) -> PointSpec {
        PointSpec {
            field: field.into(),
            addr: SlmpDeviceAddress::new(code, no, SlmpPlcProfile::QnU),
            kind,
        }
    }

    #[test]
    fn word_pair_low_high_is_little_word_order() {
        assert_eq!(
            to_sample_value(Kind::U32, &[0x0001, 0x0002]).unwrap(),
            SampleValue::UInt(0x0002_0001)
        );
        assert_eq!(
            to_sample_value(Kind::I32, &[0xFFFF, 0xFFFF]).unwrap(),
            SampleValue::Int(-1)
        );
        // 1.5f32 = 0x3FC00000 → low=0x0000, high=0x3FC0
        assert_eq!(
            to_sample_value(Kind::F32, &[0x0000, 0x3FC0]).unwrap(),
            SampleValue::Float(1.5)
        );
    }

    #[test]
    fn single_word_kinds_use_first_word() {
        assert_eq!(
            to_sample_value(Kind::U16, &[0xFFFF]).unwrap(),
            SampleValue::UInt(65535)
        );
        assert_eq!(
            to_sample_value(Kind::I16, &[0xFFFF]).unwrap(),
            SampleValue::Int(-1)
        );
    }

    #[test]
    fn bit_kind_needs_one_word() {
        assert_eq!(
            to_sample_value(Kind::Bit, &[1]).unwrap(),
            SampleValue::Bool(true)
        );
        assert_eq!(
            to_sample_value(Kind::Bit, &[0]).unwrap(),
            SampleValue::Bool(false)
        );
        assert_eq!(to_sample_value(Kind::Bit, &[]).unwrap_err(), "位点缺少数据");
    }

    #[test]
    fn too_few_words_is_error() {
        assert!(to_sample_value(Kind::U32, &[1]).is_err());
    }

    #[test]
    fn width_counts_dword_as_two() {
        assert_eq!(pt("a", SlmpDeviceCode::D, 0, Kind::U16).width(), 1);
        assert_eq!(pt("a", SlmpDeviceCode::D, 0, Kind::F32).width(), 2);
        assert_eq!(pt("a", SlmpDeviceCode::M, 0, Kind::Bit).width(), 1);
    }

    #[test]
    fn adjacent_words_merge_into_one_plan() {
        let pts = [
            pt("temp", SlmpDeviceCode::D, 100, Kind::U16),
            pt("wave", SlmpDeviceCode::D, 110, Kind::F32),
        ];
        let plans = plan_reads(&pts, SlmpPlcProfile::QnU, DEFAULT_MAX_MERGE_GAP);
        assert_eq!(plans.len(), 1, "D100..D112 空洞 8 应合并");
        assert_eq!(plans[0].start.number(), 100);
        assert_eq!(plans[0].points, 12);
        assert!(!plans[0].bit);
        assert_eq!(plans[0].members.len(), 2);
    }

    #[test]
    fn far_apart_words_split_into_two_plans() {
        let pts = [
            pt("a", SlmpDeviceCode::D, 100, Kind::U16),
            pt("b", SlmpDeviceCode::D, 900, Kind::U16),
        ];
        let plans = plan_reads(&pts, SlmpPlcProfile::QnU, DEFAULT_MAX_MERGE_GAP);
        assert_eq!(plans.len(), 2, "空洞远超 8 必须分段");
        assert!(plans.iter().all(|p| p.points == 1));
    }

    #[test]
    fn bit_devices_never_merge_with_words() {
        let pts = [
            pt("t", SlmpDeviceCode::D, 100, Kind::U16),
            pt("p", SlmpDeviceCode::M, 10, Kind::Bit),
            pt("q", SlmpDeviceCode::M, 11, Kind::Bit),
        ];
        let plans = plan_reads(&pts, SlmpPlcProfile::QnU, DEFAULT_MAX_MERGE_GAP);
        assert_eq!(plans.len(), 2);
        let bit = plans.iter().find(|p| p.bit).expect("有位段");
        assert_eq!(bit.members.len(), 2);
        assert_eq!(bit.points, 2);
    }

    #[test]
    fn different_device_codes_split_even_when_adjacent() {
        let pts = [
            pt("a", SlmpDeviceCode::D, 10, Kind::U16),
            pt("b", SlmpDeviceCode::W, 10, Kind::U16),
        ];
        assert_eq!(
            plan_reads(&pts, SlmpPlcProfile::QnU, DEFAULT_MAX_MERGE_GAP).len(),
            2
        );
    }

    fn plan_bit(fields_and_nos: &[(&str, u32)], code: SlmpDeviceCode) -> ReadPlan {
        let members: Vec<PointSpec> = fields_and_nos
            .iter()
            .map(|(f, n)| pt(f, code, *n, Kind::Bit))
            .collect();
        build_plan(&members, SlmpPlcProfile::QnU)
    }

    #[test]
    fn extract_slices_words_by_offset_and_width() {
        // 段起点 100，两点：D100 u16=0x1234，D110 f32=1.5（low=0，high=0x3FC0）
        let pts = [
            pt("temp", SlmpDeviceCode::D, 100, Kind::U16),
            pt("wave", SlmpDeviceCode::D, 110, Kind::F32),
        ];
        let plan = plan_reads(&pts, SlmpPlcProfile::QnU, DEFAULT_MAX_MERGE_GAP).remove(0);
        assert_eq!(plan.points, 12);
        let mut data = vec![0u16; 12];
        data[0] = 0x1234;
        data[10] = 0x0000;
        data[11] = 0x3FC0;
        let got = extract_from_plan(&plan, &data);
        let map: BTreeMap<_, _> = got.into_iter().collect();
        assert_eq!(map["temp"], Ok(SampleValue::UInt(0x1234)));
        assert_eq!(map["wave"], Ok(SampleValue::Float(1.5)));
    }

    #[test]
    fn extract_marks_only_undersupplied_points_as_bad() {
        // 段需 12 字，响应只给 11 字 → D110 的 f32 缺第二字，D100 仍可取
        let pts = [
            pt("temp", SlmpDeviceCode::D, 100, Kind::U16),
            pt("wave", SlmpDeviceCode::D, 110, Kind::F32),
        ];
        let plan = plan_reads(&pts, SlmpPlcProfile::QnU, DEFAULT_MAX_MERGE_GAP).remove(0);
        let data = vec![0x1234u16; 11];
        let map: BTreeMap<_, _> = extract_from_plan(&plan, &data).into_iter().collect();
        assert_eq!(map["temp"], Ok(SampleValue::UInt(0x1234)));
        assert!(map["wave"].is_err(), "dword 缺字应报该点坏值");
    }

    #[test]
    fn extract_bit_plan_returns_each_bit() {
        let plan = plan_bit(&[("p", 10), ("q", 11)], SlmpDeviceCode::M);
        let map: BTreeMap<_, _> = extract_from_plan(&plan, &[1, 0]).into_iter().collect();
        assert_eq!(map["p"], Ok(SampleValue::Bool(true)));
        assert_eq!(map["q"], Ok(SampleValue::Bool(false)));
    }

    #[test]
    fn extract_empty_data_marks_all_bad() {
        let pts = [pt("a", SlmpDeviceCode::D, 0, Kind::U16)];
        let plan = plan_reads(&pts, SlmpPlcProfile::QnU, DEFAULT_MAX_MERGE_GAP).remove(0);
        let got = extract_from_plan(&plan, &[]);
        assert_eq!(got.len(), 1);
        assert!(got[0].1.is_err());
    }

    /// R6 回归：`max_merge_gap` 可配——0 表示不合并，每点独立成段。
    #[test]
    fn merge_gap_is_configurable() {
        let pts = [
            pt("a", SlmpDeviceCode::D, 100, Kind::U16),
            pt("b", SlmpDeviceCode::D, 110, Kind::U16),
        ];
        let merged = plan_reads(&pts, SlmpPlcProfile::QnU, DEFAULT_MAX_MERGE_GAP);
        assert_eq!(merged.len(), 1, "默认空洞 16 应合并 D100..D110");
        assert_eq!(merged[0].points, 11);
        let split = plan_reads(&pts, SlmpPlcProfile::QnU, 0);
        assert_eq!(split.len(), 2, "max_merge_gap=0 时不得合并");
        assert_eq!(split[0].points, 1);
        assert_eq!(split[1].points, 1);
    }
}
