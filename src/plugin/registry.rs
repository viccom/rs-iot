//! 插件注册表：基于 `inventory` 在编译期静态注册（对标 Go 的匿名 import +
//! `init()`）。最终插件编进单一二进制，零运行时加载开销。

use super::traits::{Sink, Source};
use inventory::{collect, iter};

/// 插件的报文诊断面（`SourceEntry::trace` / `SinkEntry::trace`，指南 §4.12 / §5.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceKind {
    /// 无报文诊断面（非网络插件，或协议栈/安全层下线缆字节无诊断意义）。
    None,
    /// 裸报文：收发字节经 `io_trace` dump 成 hex（底层 IO 包 `TraceIo<T>` 或直接调 dump）。
    Raw,
    /// 语义日志：协议库自管 socket、拿不到裸字节；激活 trace 后输出**解码后的收发
    /// 语义行**（target `proto_trace`，`io_trace::Semantic`），诊断价值对齐裸报文。
    Semantic,
}

impl TraceKind {
    /// JSON 序列化名（roster 的 `trace_kind` 字段）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Raw => "raw",
            Self::Semantic => "semantic",
        }
    }

    /// 能否激活 trace（裸报文或语义日志，二者共用同一个按实例开关）。
    pub fn capable(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// 一个南向插件（Source）的注册项。
#[derive(Debug)]
pub struct SourceEntry {
    /// 插件名（`app_code`）。
    pub name: &'static str,
    /// 工厂函数：构造插件实例。
    pub create: fn() -> Box<dyn Source>,
    /// 报文诊断面（见 [`TraceKind`]）。
    ///
    /// **单一事实源**：`GET /api/v1/inst/roster` 的 `trace_capable` / `trace_kind`
    /// 字段由它派生，前端据此决定是否开放「激活 trace」入口、以及激活后展示
    /// 裸报文还是语义日志。新插件接入任一种诊断面后必须同步此字段。
    pub trace: TraceKind,
}
collect!(SourceEntry);

/// 一个北向插件（Sink）的注册项。
///
/// Sink = **北向出口**，两种角色（指南 §5）：D1 推送型（`luaNorth`，主动 PUBLISH）、
/// D2 服务端/从站型（Modbus slave / IEC-104 从站等，外部主站接入、按请求现算）。
#[derive(Debug)]
pub struct SinkEntry {
    /// 插件名（`app_code`）。
    pub name: &'static str,
    /// 工厂函数：构造插件实例。
    pub create: fn() -> Box<dyn Sink>,
    /// 报文诊断面（与 [`SourceEntry::trace`] 同源语义，接入义务按指南 §5.5 三档定档）。
    ///
    /// D1 推送型恒为 [`TraceKind::None`]——载荷自描述、无外部请求-响应，线缆报文无诊断
    /// 价值，可观测性走日志基线（§5.4）；D2 服务端型按协议形态取 `Raw`（自持 socket，
    /// 收发点包 `TraceIo<T>`）或 `Semantic`（库自管 socket，输出解码后语义行）。
    /// roster 的 `trace_capable` / `trace_kind` 由 [`plugin_trace_kind`] 派生。
    pub trace: TraceKind,
}
collect!(SinkEntry);

/// 按 `app_code` 查找 Source 工厂。
#[must_use]
pub fn find_source(name: &str) -> Option<fn() -> Box<dyn Source>> {
    iter::<SourceEntry>()
        .find(|e| e.name == name)
        .map(|e| e.create)
}

/// 按 `app_code` 查找 Sink 工厂。
#[must_use]
pub fn find_sink(name: &str) -> Option<fn() -> Box<dyn Sink>> {
    iter::<SinkEntry>()
        .find(|e| e.name == name)
        .map(|e| e.create)
}

/// 该 `app_code` 的 Source 插件的报文诊断面（见 [`SourceEntry::trace`]）。
/// 未注册的名字返回 [`TraceKind::None`]。
#[must_use]
pub fn source_trace_kind(name: &str) -> TraceKind {
    iter::<SourceEntry>()
        .find(|e| e.name == name)
        .map_or(TraceKind::None, |e| e.trace)
}

/// 该 `app_code` 的 Sink 插件的报文诊断面（见 [`SinkEntry::trace`]）。
/// 未注册的名字返回 [`TraceKind::None`]。
#[must_use]
pub fn sink_trace_kind(name: &str) -> TraceKind {
    iter::<SinkEntry>()
        .find(|e| e.name == name)
        .map_or(TraceKind::None, |e| e.trace)
}

/// 该 `app_code` 的报文诊断面——**Source 与 Sink 统一查询入口**（roster 用）。
///
/// 按 `app_code` 先后查 Source / Sink 两张注册表（名字全局唯一，不会双命中）；
/// 未注册返回 [`TraceKind::None`]。roster 的 `trace_capable` / `trace_kind` 只调本函数，
/// 不再按南北向分叉——新增 Sink 接入诊断面时 API/前端零改动。
#[must_use]
pub fn plugin_trace_kind(name: &str) -> TraceKind {
    let k = source_trace_kind(name);
    if k.capable() {
        k
    } else {
        sink_trace_kind(name)
    }
}

/// 所有已注册 Source 名（供 `/api/v1/plugins` 展示）。
#[must_use]
pub fn source_names() -> Vec<&'static str> {
    iter::<SourceEntry>().map(|e| e.name).collect()
}

/// 所有已注册 Sink 名。
#[must_use]
pub fn sink_names() -> Vec<&'static str> {
    iter::<SinkEntry>().map(|e| e.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D1 推送型唯一现役 Sink（luaNorth）：`SinkEntry.trace = None`，经统一查询入口
    /// 返回 None——roster 因此对北向实例显示「不可激活 trace」（2026-12-28 三档规范基线）。
    #[cfg(feature = "lua")]
    #[test]
    fn push_sink_lua_north_is_not_trace_capable() {
        assert_eq!(sink_trace_kind("luaNorth"), TraceKind::None);
        assert_eq!(plugin_trace_kind("luaNorth"), TraceKind::None);
        assert!(!plugin_trace_kind("luaNorth").capable());
    }

    /// Source 面查询不受 Sink 表加入影响：南向名走 SourceEntry，未知名两表皆 miss。
    #[test]
    fn plugin_trace_kind_covers_source_and_unknown() {
        // dataSim 无条件编译（AGENTS：系统能力非可选协议），可直接断言。
        assert_eq!(plugin_trace_kind("dataSim"), TraceKind::None);
        assert_eq!(plugin_trace_kind("noSuchPlugin"), TraceKind::None);
    }

    /// 裸报文南向（modbusClient）仍经统一入口返回 raw——防 Sink 表并入后查询顺序出错。
    #[cfg(feature = "modbus")]
    #[test]
    fn plugin_trace_kind_still_resolves_raw_source() {
        assert_eq!(plugin_trace_kind("modbusClient"), TraceKind::Raw);
    }
}
