//! 写后回读比较（T2.1，借鉴 ThingsGateway `RpcWriteCheck`，设计见
//! `docs/designs/2026-12-16-thingsgateway-borrowings-todo.md` §4）。
//!
//! 只做**纯比较与计数**：设备 I/O、类型解码、超时都留在各插件。S7 的 `value_matches`
//! 与 MELSEC 的 `verify_single` 是既有先例，本模块把两者的比较口径统一，避免每个
//! 协议插件各写一份。T2.5 再收敛回读指标（失败/超时分类/耗时）的计数壳，插件只在
//! 回读后调用 [`VerifyMetrics`] 并在写命令处理后 `apply` 到 stat extra。
//!
//! 比较口径：
//! - 布尔/整数/字符串：精确；
//! - 浮点：相对误差 ≤ [`DEFAULT_FLOAT_RTOL`]（下限 1 避免 0 附近除零式误判）；
//! - 位写：调用方把读回的寄存器/字解出目标位后传 [`verify_bit`]，只比目标位。
//!
//! **不自动回滚**：读回不一致意味着写入已发出但设备状态未知，由调用方以 `Err`
//! 回报上层（回滚策略属业务决策，工业现场自动回滚可能引发二次事故）。

use crate::plugin::stat_tracker::StatTracker;
use crate::types::SampleValue;
use std::time::Duration;

/// 浮点比较缺省相对误差（与 S7 `value_matches` 既有口径一致）。
pub(crate) const DEFAULT_FLOAT_RTOL: f64 = 1e-6;

/// 写后回读观测计数（T2.5）。
///
/// 由各协议插件的写路径在每次回读后记录；`run()` 在处理完写命令后调用
/// [`Self::apply`] 写入 `/inst/stats` 的 `extra`（仅观测有变化时写）：
/// - `write_verify_fail_count`：回读校验失败累计（不一致 / 读回失败 / 超时）；
/// - `write_verify_timeout_count`：其中读回超时的累计（超时分类）；
/// - `write_verify_duration_ms`：最近一次回读耗时（毫秒，含成功与失败）。
#[derive(Debug, Default)]
pub(crate) struct VerifyMetrics {
    fail_count: u64,
    timeout_count: u64,
    duration_ms: u64,
    dirty: bool,
}

/// [`VerifyMetrics`] 的一次性快照（仅有观测变化时产出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VerifySnapshot {
    fail_count: u64,
    timeout_count: u64,
    duration_ms: u64,
}

impl VerifyMetrics {
    /// 回读完成且一致：刷新耗时。
    pub(crate) fn record_ok(&mut self, elapsed: Duration) {
        self.duration_ms = elapsed.as_millis() as u64;
        self.dirty = true;
    }

    /// 回读完成但不一致 / 读回失败 / 解码失败。
    pub(crate) fn record_fail(&mut self, elapsed: Duration) {
        self.fail_count = self.fail_count.saturating_add(1);
        self.duration_ms = elapsed.as_millis() as u64;
        self.dirty = true;
    }

    /// 回读超时：同时计入失败总数与超时分类（保持既有失败口径）。
    pub(crate) fn record_timeout(&mut self, elapsed: Duration) {
        self.fail_count = self.fail_count.saturating_add(1);
        self.timeout_count = self.timeout_count.saturating_add(1);
        self.duration_ms = elapsed.as_millis() as u64;
        self.dirty = true;
    }

    /// 累计失败次数（含超时），供写回执错误文本与周期运行摘要（§4.8.1）使用。
    #[cfg(any(
        feature = "s7",
        feature = "s7ppi",
        feature = "dlt645",
        feature = "melsec",
        feature = "modbus",
        test
    ))]
    pub(crate) fn fail_count(&self) -> u64 {
        self.fail_count
    }

    /// 有观测变化时返回快照并清脏；无变化返回 `None`。
    fn take_snapshot(&mut self) -> Option<VerifySnapshot> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        Some(VerifySnapshot {
            fail_count: self.fail_count,
            timeout_count: self.timeout_count,
            duration_ms: self.duration_ms,
        })
    }

    /// 把观测同步到 `/inst/stats` 的 `extra`（仅变化时写入，避免空转覆盖）。
    pub(crate) fn apply(&mut self, tracker: &mut StatTracker) {
        let Some(s) = self.take_snapshot() else {
            return;
        };
        tracker.extra_insert("write_verify_fail_count", serde_json::json!(s.fail_count));
        tracker.extra_insert(
            "write_verify_timeout_count",
            serde_json::json!(s.timeout_count),
        );
        tracker.extra_insert("write_verify_duration_ms", serde_json::json!(s.duration_ms));
    }
}

/// 比较结果：一致，或带可读原因的不一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VerifyOutcome {
    /// 读回值与写入值一致。
    Match,
    /// 不一致；`reason` 已含期望/实际，可直接拼进写回执错误。
    Mismatch { reason: String },
}

impl VerifyOutcome {
    /// 一致返回 `true`。
    pub(crate) fn is_match(&self) -> bool {
        matches!(self, Self::Match)
    }

    /// 不一致时取出原因（一致返回 `None`）。
    #[cfg(any(
        feature = "modbus",
        feature = "opcua",
        feature = "eip",
        feature = "fins",
        feature = "dlms",
        test
    ))]
    pub(crate) fn mismatch_reason(&self) -> Option<&str> {
        match self {
            Self::Match => None,
            Self::Mismatch { reason } => Some(reason),
        }
    }
}

/// 写后读回比较：布尔/整数/字符串精确，浮点相对误差 ≤ `rtol`。
///
/// `Null` 任一侧出现即判不一致（读回坏质量 = 不能证明写入生效；写入值为 `Null`
/// 本就不该到这里——OPC-17 已在写前拒）。
pub(crate) fn verify_value(want: &SampleValue, got: &SampleValue, rtol: f64) -> VerifyOutcome {
    let mismatch = |detail: String| VerifyOutcome::Mismatch {
        reason: format!("期望 {want:?}，读回 {got:?}（{detail}）"),
    };
    match (want, got) {
        // 浮点：先按 f64 视图比较，Int/UInt 与 Float 混型也允许（设备读回的
        // 数值类型与命令 JSON 推断出的类型可能不同，数值相等即算一致）。
        (SampleValue::Float(_), _) | (_, SampleValue::Float(_)) => {
            match (as_f64(want), as_f64(got)) {
                (Some(a), Some(b)) => {
                    let scale = a.abs().max(b.abs()).max(1.0);
                    if (a - b).abs() <= rtol * scale {
                        VerifyOutcome::Match
                    } else {
                        mismatch(format!("相对误差超过 {rtol}"))
                    }
                }
                _ => mismatch("无法按数值比较".into()),
            }
        }
        (SampleValue::Null, _) | (_, SampleValue::Null) => {
            mismatch("读回值为 Null（坏质量）".into())
        }
        (SampleValue::Bool(a), SampleValue::Bool(b)) if a == b => VerifyOutcome::Match,
        (SampleValue::Str(a), SampleValue::Str(b)) if a == b => VerifyOutcome::Match,
        // Int 与 UInt 混型按 i128 精确比较（u64 全量装得下）。
        _ => match (as_i128(want), as_i128(got)) {
            (Some(a), Some(b)) if a == b => VerifyOutcome::Match,
            (Some(_), Some(_)) => mismatch("整数不等".into()),
            _ => mismatch("类型不匹配".into()),
        },
    }
}

/// 位写比较：`want_bit` 与 `got_bit` 都是**已解出的目标位**，不是整寄存器。
#[cfg(any(feature = "s7", feature = "s7ppi", feature = "melsec", test))]
pub(crate) fn verify_bit(want_bit: bool, got_bit: bool) -> VerifyOutcome {
    if want_bit == got_bit {
        VerifyOutcome::Match
    } else {
        VerifyOutcome::Mismatch {
            reason: format!("期望位 {want_bit}，读回位 {got_bit}"),
        }
    }
}

/// 数值视图（浮点比较用）。
fn as_f64(v: &SampleValue) -> Option<f64> {
    match v {
        SampleValue::Float(f) => Some(*f),
        SampleValue::Int(i) => Some(*i as f64),
        SampleValue::UInt(u) => Some(*u as f64),
        SampleValue::Bool(b) => Some(u8::from(*b) as f64),
        _ => None,
    }
}

/// 整数视图（精确比较用；i128 装得下 u64 全量）。
fn as_i128(v: &SampleValue) -> Option<i128> {
    match v {
        SampleValue::Int(i) => Some(*i as i128),
        SampleValue::UInt(u) => Some(*u as i128),
        SampleValue::Bool(b) => Some(*b as i128),
        SampleValue::Float(f) if f.is_finite() && f.fract() == 0.0 => Some(*f as i128),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mismatch_reason(want: SampleValue, got: SampleValue) -> String {
        verify_value(&want, &got, DEFAULT_FLOAT_RTOL)
            .mismatch_reason()
            .unwrap_or("expected mismatch")
            .to_string()
    }

    #[test]
    fn exact_int_uint_bool_str_match() {
        assert!(verify_value(
            &SampleValue::Int(42),
            &SampleValue::Int(42),
            DEFAULT_FLOAT_RTOL
        )
        .is_match());
        assert!(verify_value(
            &SampleValue::UInt(42),
            &SampleValue::UInt(42),
            DEFAULT_FLOAT_RTOL
        )
        .is_match());
        assert!(verify_value(
            &SampleValue::Bool(true),
            &SampleValue::Bool(true),
            DEFAULT_FLOAT_RTOL
        )
        .is_match());
        assert!(verify_value(
            &SampleValue::Str("DEADBEEF".into()),
            &SampleValue::Str("DEADBEEF".into()),
            DEFAULT_FLOAT_RTOL
        )
        .is_match());
    }

    /// 写入用 u64（OPC UA UInt64 / S7 U64），读回可能经 Int 通道回来——
    /// 数值相等即一致，不因变体不同误报。
    #[test]
    fn int_and_uint_mixed_compare_numerically() {
        assert!(verify_value(
            &SampleValue::UInt(7),
            &SampleValue::Int(7),
            DEFAULT_FLOAT_RTOL
        )
        .is_match());
        assert!(verify_value(
            &SampleValue::Int(7),
            &SampleValue::UInt(7),
            DEFAULT_FLOAT_RTOL
        )
        .is_match());
        assert!(!verify_value(
            &SampleValue::UInt(7),
            &SampleValue::Int(8),
            DEFAULT_FLOAT_RTOL
        )
        .is_match());
    }

    /// 浮点容差：相对 1e-6，且 0 附近用下限 1 兜底（避免除零式误判）。
    #[test]
    fn float_uses_relative_tolerance() {
        let rtol = DEFAULT_FLOAT_RTOL;
        assert!(verify_value(
            &SampleValue::Float(100.0),
            &SampleValue::Float(100.00005),
            rtol
        )
        .is_match());
        assert!(!verify_value(
            &SampleValue::Float(100.0),
            &SampleValue::Float(100.01),
            rtol
        )
        .is_match());
        // 0 附近：|0 - 1e-9| <= 1e-6 * max(0, 1e-9, 1) = 1e-6 → 一致
        assert!(verify_value(&SampleValue::Float(0.0), &SampleValue::Float(1e-9), rtol).is_match());
        // Float 与 Int 混型按数值比
        assert!(verify_value(&SampleValue::Float(5.0), &SampleValue::Int(5), rtol).is_match());
    }

    /// 读回 `Null`（坏质量/读失败）不能算写入生效。
    #[test]
    fn null_readback_is_mismatch() {
        let reason = mismatch_reason(SampleValue::Int(1), SampleValue::Null);
        assert!(reason.contains("Null"), "{reason}");
        let reason = mismatch_reason(SampleValue::Null, SampleValue::Int(1));
        assert!(reason.contains("Null"), "{reason}");
    }

    /// 不一致的原因必须带期望值与读回值（回执 422 的可读文本）。
    #[test]
    fn mismatch_reason_contains_both_values() {
        let reason = mismatch_reason(SampleValue::Int(42), SampleValue::Int(43));
        assert!(reason.contains("42") && reason.contains("43"), "{reason}");
    }

    /// 位写只比目标位，不比整寄存器。
    #[test]
    fn bit_compare_only_target_bit() {
        assert!(verify_bit(true, true).is_match());
        assert!(verify_bit(false, false).is_match());
        let outcome = verify_bit(true, false);
        let reason = outcome.mismatch_reason().unwrap();
        assert!(
            reason.contains("true") && reason.contains("false"),
            "{reason}"
        );
    }

    /// T2.5：未发生回读时不产生快照；成功只刷新耗时、不计失败。
    #[test]
    fn metrics_ok_only_updates_duration() {
        let mut m = VerifyMetrics::default();
        assert_eq!(m.take_snapshot(), None, "未回读不写 extra");
        m.record_ok(Duration::from_millis(7));
        assert_eq!(
            m.take_snapshot(),
            Some(VerifySnapshot {
                fail_count: 0,
                timeout_count: 0,
                duration_ms: 7,
            })
        );
        assert_eq!(m.take_snapshot(), None, "快照消费后清脏");
    }

    /// T2.5：失败与超时分类——超时同时计入 fail_count 与 timeout_count。
    #[test]
    fn metrics_classify_fail_and_timeout() {
        let mut m = VerifyMetrics::default();
        m.record_fail(Duration::from_millis(3));
        assert_eq!(
            m.take_snapshot(),
            Some(VerifySnapshot {
                fail_count: 1,
                timeout_count: 0,
                duration_ms: 3,
            })
        );
        m.record_timeout(Duration::from_millis(1000));
        assert_eq!(m.fail_count(), 2);
        assert_eq!(
            m.take_snapshot(),
            Some(VerifySnapshot {
                fail_count: 2,
                timeout_count: 1,
                duration_ms: 1000,
            })
        );
    }
}
