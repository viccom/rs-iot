//! Lua 实例（luaClient / luaNorth / luaTransform）reload 核心（Q11/Q15，T10 自
//! `api/routes_lua.rs` 移入；V2B-9 起手动 reload 覆盖三类 Lua 实例）。
//!
//! 落位依据：`_lib/` 全局 watcher（hotload，Q15）与 REST 端点（api）共用本入口；
//! 若留在 api 层，lua_core → api 反向依赖破坏分层（api → lua_core 已存在）。
//! 移入 lua_core 后两个调用方都单向依赖本模块。lux 直连（HGET/HGETALL
//! `execute_value`），不借 `api::hget*` helper。
//!
//! 两条 reload 路径（阶段 A 审查修复后语义对齐 Q11）：
//! - **批量**（[`reload_all_lua_instances`]，stdlib sync / `_lib` watcher 触发）：
//!   经控制通道发 `"reload"` → 实例 task 内走既有 `Evt::Reload`（`reload_vm`
//!   VM 级替换，**失败回退旧 VM**）——不再 stop+start（旧实现会复活管理员已停
//!   实例，且坏库语法错误会让实例停机无回退，两条均违背 Q11）。
//! - **单实例**（[`reload_lua_inst`]，REST `POST /lua/reload` 显式操作）：保持
//!   stop + start 全量重启（管理员显式指定，语义 = 重启该实例）。

use crate::db::instances;
use crate::plugin::instance::{InstState, InstanceManager};
use crate::types::{AppType, InstConfig};
use std::path::Path;

/// 三类 Lua 实例 app_code 判定（手动 reload 与批量 VM 级 reload 共用）。
pub(crate) fn is_lua_app_code(app_code: &str) -> bool {
    matches!(app_code, "luaClient" | "luaNorth" | "luaTransform")
}
/// 单实例 reload 结果（REST `reload` 端点映射 HTTP 码、批量版映射 JSON，
/// 两出口共用 [`reload_lua_inst`] 的分类语义）。
pub(crate) enum ReloadOutcome {
    /// 成功。
    Ok,
    /// 实例不在 lux `instances` 表。
    NotFound,
    /// 配置不可解析 / 非 Lua 实例（消息随原因）。
    BadRequest(String),
    /// stop+start 启动失败（旧实例已停）。
    StartFail(String),
}

/// reload 核心：读 lux `instances` 配置 → 校验三类 Lua 实例 → stop + start
///（South→`start_source`、North→`start_sink`，与 `startinst` 同分发；复用
/// `InstanceManager`，spec §5.3）。非 Lua 实例拒绝（V2B-9 前仅接受 luaClient）。
pub(crate) async fn reload_lua_inst(
    lux: &lux::EmbeddedClient,
    mgr: &InstanceManager,
    inst_id: &str,
) -> ReloadOutcome {
    let Some(raw) = instances::get_raw(lux, inst_id).await.unwrap_or(None) else {
        return ReloadOutcome::NotFound;
    };
    let cfg: InstConfig = match serde_json::from_str(&raw) {
        Ok(c) => c,
        Err(e) => return ReloadOutcome::BadRequest(format!("invalid config: {e}")),
    };
    if !is_lua_app_code(cfg.app_code.as_ref()) {
        return ReloadOutcome::BadRequest(format!(
            "not a lua instance (app_code={}；支持 luaClient/luaNorth/luaTransform)",
            cfg.app_code
        ));
    }
    let _ = mgr.stop(inst_id).await;
    let started = match cfg.app_type {
        AppType::South => mgr.start_source(cfg).await,
        AppType::North => mgr.start_sink(cfg).await,
    };
    match started {
        Ok(()) => ReloadOutcome::Ok,
        Err(e) => ReloadOutcome::StartFail(e.to_string()),
    }
}

/// 全实例 reload（Q11，设计 §3.6 D1「同步后引用实例自动 reload」；Q15 `_lib/`
/// watcher 同走此入口）：遍历 lux `instances`，**仅当前 Running 的 Lua 实例**
///（luaClient / luaNorth / luaTransform，V2B-9 统一）经控制通道发 `"reload"`
/// → 实例 task 内 `reload_vm` VM 级替换（require 重执行
/// 天然生效；manifest dry-run 失败或 on_init dry-run 超限 → **回退旧 VM**，Q11）。
///
/// 阶段 A 审查修复（原实现 stop+start 的两个缺陷）：
/// 1. **不复活已停实例**——`auto_start=false` 从未启动或运行中手动停止的实例
///    被隐式全量操作拉起，破坏 InstanceManager 按实例启停语义；
/// 2. **失败有回退**——坏 `_lib`/`_stdlib` 文件让 `start_source` 失败后实例停机
///    （旧实现仅在响应 JSON 报告），现在 reload 失败旧 VM 继续。
///
/// 非运行实例记 `skipped`（响应可见，管理员可判断哪些实例下次启动时自然取新库）。
/// 返回 `[{inst_id, result}]` 供 REST 响应与审计。
pub(crate) async fn reload_all_lua_instances(
    lux: &lux::EmbeddedClient,
    mgr: &InstanceManager,
) -> Vec<serde_json::Value> {
    let Ok(pairs) = instances::list_raw(lux).await else {
        return Vec::new();
    };
    let states = mgr.status();
    let mut out = Vec::new();
    for (inst_id, raw) in pairs {
        let app_code: String = serde_json::from_str::<InstConfig>(&raw)
            .ok()
            .map(|c| c.app_code.as_ref().to_string())
            .unwrap_or_default();
        if !batch_reload_target(&app_code, states.get(&inst_id).copied()) {
            // 非 lua 实例静默跳过（批量语义只管 lua）；lua 但非 Running 记 skipped。
            if is_lua_app_code(&app_code) {
                out.push(serde_json::json!({
                    "inst_id": inst_id,
                    "result": format!("skipped（非运行态 {:?}，不复活；下次启动自然取新库）",
                        states.get(&inst_id).copied()),
                }));
            }
            continue;
        }
        // 控制通道直达（fire-and-forget）：reload 结果由实例侧日志/stat 呈现
        // （reload_vm 失败 → "热加载失败，旧 VM 继续" warn + 旧 VM 不受影响）。
        let result = if mgr.ctl_send(&inst_id, "reload", "") {
            "ok（VM 级 reload 触发，失败自动回退旧 VM）"
        } else {
            "控制通道不可达（实例可能刚停止，跳过）"
        };
        out.push(serde_json::json!({"inst_id": inst_id, "result": result}));
    }
    out
}

/// 定向 reload：仅运行中、且引用指定托管包之一的 lua 实例（包安装/回滚后调用）。
pub(crate) async fn reload_instances_referencing(
    lux: &lux::EmbeddedClient,
    mgr: &InstanceManager,
    scripts_root: &Path,
    install_names: &[String],
) -> usize {
    if install_names.is_empty() {
        return 0;
    }
    let Ok(pairs) = instances::list_raw(lux).await else {
        return 0;
    };
    let states = mgr.status();
    let mut reloaded = 0usize;
    for (inst_id, raw) in pairs {
        let Ok(cfg) = serde_json::from_str::<InstConfig>(&raw) else {
            continue;
        };
        if !is_lua_app_code(cfg.app_code.as_ref())
            || !matches!(states.get(&inst_id), Some(InstState::Running))
        {
            continue;
        }
        if !install_names.iter().any(|name| {
            crate::plugin::lua_core::packages::query::inst_references(&cfg, scripts_root, name)
        }) {
            continue;
        }
        if mgr.ctl_send(&inst_id, "reload", "") {
            reloaded += 1;
        }
    }
    reloaded
}

/// 批量 reload 目标判定（纯函数便于单测）：三类 Lua 实例且当前 Running 才触发。
fn batch_reload_target(app_code: &str, state: Option<InstState>) -> bool {
    is_lua_app_code(app_code) && matches!(state, Some(InstState::Running))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 批量 reload 目标判定（阶段 A 审查修复：不复活非运行实例）：
    /// 仅「luaClient 且 Running」触发；未启动/已停/失败态/非 lua 一律跳过。
    #[test]
    fn batch_reload_target_only_running_lua() {
        use crate::plugin::instance::InstState;
        assert!(batch_reload_target("luaClient", Some(InstState::Running)));
        assert!(batch_reload_target("luaNorth", Some(InstState::Running)));
        assert!(batch_reload_target(
            "luaTransform",
            Some(InstState::Running)
        ));
        // 管理员已停（含从未启动的 None）→ 不复活
        assert!(!batch_reload_target("luaClient", Some(InstState::Stopped)));
        assert!(!batch_reload_target("luaClient", Some(InstState::Failed)));
        assert!(!batch_reload_target("luaClient", None));
        assert!(!batch_reload_target("luaNorth", None), "北向同口径：不复活");
        // 非 lua 实例不进批量语义
        assert!(!batch_reload_target(
            "modbusClient",
            Some(InstState::Running)
        ));
        assert!(!batch_reload_target("dataSim", Some(InstState::Running)));
    }
}
