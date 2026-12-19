//! 历史引擎门面（P5）。
//!
//! 引擎实现已全部收敛到 [`super::chronix`]；本模块仅保留 `maybe_init`
//! 启动入口，供编排层与既有调用点平滑切换。不再包含旧引擎类型或实现。
//!
//! D7 后 cardinality 不再依赖 effective 白名单：auto 模式固定 1,000,000 series
//! 上限，Chronix 无运行期 setter，故旧的 `auto_cardinality` /
//! `reconcile_cardinality` 已删除（2026-12-19 死代码审查）。

use crate::config::HistoryConfig;
use crate::error::TResult;

use super::chronix::ChronixEngine;

pub use super::chronix::ChronixEngine as HistoryEngine;

/// 启动入口：`enabled=false` 时零副作用返回 `None`；否则打开 Chronix。
pub fn maybe_init(cfg: &HistoryConfig) -> Option<TResult<HistoryEngine>> {
    if !cfg.enabled {
        return None;
    }
    Some(ChronixEngine::open(cfg))
}
