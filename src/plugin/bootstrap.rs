//! 启动期钩子（inventory 静态注册，P2-4 2026-12-19 耦合审查）。
//!
//! 此前 `lib.rs` 的装配序直接点名三个内置插件的内部函数
//! （`self_monitor::ensure_sys_model_registered`、`lua_north::compat::start_default_north`、
//! `sidecar_client::acceptor`），其余 15 个插件却只走 `registry`——加/改这三个
//! 插件要同步改应用根，且 feature 门控散落在 `lib.rs`。现在改为插件自己在
//! 所属模块 `inventory::submit!` 一个 [`BootHook`]，由 `lib.rs` 在对应
//! [`Phase`] 调 [`run`]；`lib.rs` 不再引用 `plugin::builtin::*` 内部。
//!
//! 与 `plugin::registry` 同构（`collect!` 静态表、零运行时开销）。约束：
//! - `BootCtx` 只暴露启动期确实存在的句柄（lux / cfg / hwid / bridge / shutdown，
//!   以及 `AfterManager` 起的 [`crate::plugin::instance::InstanceManager`]）；
//! - 钩子返回 `Option<JoinHandle<()>>`：需要常驻的后台任务（如 bridge acceptor）
//!   由 `lib.rs` 统一持有并在停机时 abort；
//! - 同 phase 内按 `priority` 升序再按 `name` 排序（确定性，不依赖链接顺序）。

use crate::config::AppConfig;
use crate::host::BridgeRegistry;
use crate::plugin::instance::InstanceManager;
use crate::types::Hwid;
use lux::EmbeddedClient;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// 启动阶段（`lib.rs` 在装配序的对应位置调用 [`run`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// effective 缓存装载**之前**（如 selfMonitor 隐式模型预注册）。
    BeforeEffectiveLoad,
    /// `InstanceManager` 就绪、pipeline 启动前（如默认 luaNorth 实例）。
    AfterManager,
    /// 服务面装配完成（如 sidecar bridge acceptor）。
    AfterServices,
}

/// 钩子可见的启动上下文（全借用；钩子按需 clone 进 `'static` future）。
///
/// `lux::EmbeddedClient` 未实现 `Debug`，故以 `expect` 放行
/// `missing_debug_implementations`（同 `HostContext` 口径）。
#[expect(missing_debug_implementations)]
pub struct BootCtx<'a> {
    /// 启动期配置（只读）。
    pub cfg: &'a AppConfig,
    /// 本机硬件 ID。
    pub hwid: &'a Hwid,
    /// 配置 lux 客户端（持久库）。
    pub lux: &'a EmbeddedClient,
    /// bridge 连接分发表（sidecarClient acceptor 用）。
    pub bridge_registry: &'a BridgeRegistry,
    /// 根停机信号。
    pub shutdown: &'a CancellationToken,
    /// `Phase::AfterManager` 起为 `Some`；之前为 `None`。
    pub manager: Option<&'a Arc<InstanceManager>>,
}

/// 钩子返回的 future（`'static`：钩子先 clone 所需句柄再 async move）。
pub type BootFuture = Pin<Box<dyn Future<Output = Option<JoinHandle<()>>> + Send + 'static>>;

/// 一条启动钩子。
#[expect(missing_debug_implementations)]
pub struct BootHook {
    /// 诊断名（日志/测试）。
    pub name: &'static str,
    /// 触发阶段。
    pub phase: Phase,
    /// 同阶段内越小越先跑（当前每个阶段至多一个钩子）。
    pub priority: i32,
    /// 执行体。
    pub run: fn(&BootCtx<'_>) -> BootFuture,
}

inventory::collect!(BootHook);

/// 全部已注册钩子（诊断/测试用）。
pub fn hooks() -> Vec<&'static BootHook> {
    let mut all: Vec<&'static BootHook> = inventory::iter::<BootHook>().collect();
    all.sort_by(|a, b| (a.priority, a.name).cmp(&(b.priority, b.name)));
    all
}

/// 跑某个阶段的全部钩子，返回需要常驻的任务句柄（由调用方在停机时 abort）。
pub async fn run(phase: Phase, ctx: &BootCtx<'_>) -> Vec<JoinHandle<()>> {
    let mut tasks = Vec::new();
    for hook in hooks().into_iter().filter(|h| h.phase == phase) {
        if let Some(handle) = (hook.run)(ctx).await {
            tasks.push(handle);
        }
    }
    tasks
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P2-4 守卫：三个阶段各有且仅有预期插件注册的钩子（改插件/漏 inventory::submit
    /// 时立刻红）。
    #[test]
    fn expected_boot_hooks_are_registered_per_phase() {
        let all = hooks();
        let names: Vec<&str> = all.iter().map(|h| h.name).collect();
        assert!(
            names.contains(&"selfMonitor.sys-model"),
            "缺 BeforeEffectiveLoad 钩子，实际 {names:?}"
        );
        assert!(
            names.contains(&"luaNorth.default-instance"),
            "缺 AfterManager 钩子，实际 {names:?}"
        );
        assert!(
            names.contains(&"sidecarClient.bridge-acceptor"),
            "缺 AfterServices 钩子，实际 {names:?}"
        );
        for phase in [
            Phase::BeforeEffectiveLoad,
            Phase::AfterManager,
            Phase::AfterServices,
        ] {
            assert!(
                all.iter().any(|h| h.phase == phase),
                "阶段 {phase:?} 没有任何钩子"
            );
        }
        // 排序确定性：同 priority 按 name 升序
        let mut sorted = all.clone();
        sorted.sort_by_key(|h| (h.priority, h.name));
        assert_eq!(
            all.iter().map(|h| h.name).collect::<Vec<_>>(),
            sorted.iter().map(|h| h.name).collect::<Vec<_>>()
        );
    }
}
