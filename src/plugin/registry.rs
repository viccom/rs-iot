//! 插件注册表：基于 `inventory` 在编译期静态注册（对标 Go 的匿名 import +
//! `init()`）。最终插件编进单一二进制，零运行时加载开销。

use super::traits::{Sink, Source};
use inventory::{collect, iter};

/// 插件的报文诊断面（`SourceEntry::trace`，§4.12）。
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
#[derive(Debug)]
pub struct SinkEntry {
    /// 插件名（`app_code`）。
    pub name: &'static str,
    /// 工厂函数：构造插件实例。
    pub create: fn() -> Box<dyn Sink>,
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
