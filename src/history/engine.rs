//! 历史引擎门面（P5）。
//!
//! 引擎实现已全部收敛到 [`super::chronix`]；本模块仅保留旧的
//! `maybe_init`/`auto_cardinality` 名称，供编排层与既有调用点平滑切换。
//! 不再包含旧引擎类型或实现。

use std::collections::HashMap;

use crate::config::HistoryConfig;
use crate::error::TResult;
use crate::types::TagProps;

use super::chronix::ChronixEngine;

pub use super::chronix::ChronixEngine as HistoryEngine;

/// 启动入口：`enabled=false` 时零副作用返回 `None`；否则打开 Chronix。
///
/// `effective` 参数仅为兼容旧调用点保留。D7 起 auto 模式固定使用
/// 1,000,000 series 上限，不再按 effective 白名单做运行期收紧。
pub fn maybe_init(
    cfg: &HistoryConfig,
    _effective: &HashMap<String, TagProps>,
) -> Option<TResult<HistoryEngine>> {
    if !cfg.enabled {
        return None;
    }
    Some(ChronixEngine::open(cfg))
}

/// D7：auto cardinality 固定使用 1,000,000 上限。
#[must_use]
pub fn auto_cardinality(_effective: &HashMap<String, TagProps>) -> usize {
    1_000_000
}

/// 兼容旧调用点：Chronix 没有运行期 cardinality setter，auto 模式固定 1M，
/// 白名单增长不再需要热重校准。
pub(crate) fn reconcile_cardinality(_effective: &HashMap<String, TagProps>) {}
