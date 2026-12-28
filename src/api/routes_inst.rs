//! instance CRUD（lux Hash `instances`，经 `db::instances` 访问）。

use crate::api::{error_json, internal_error_json, AppState};
use crate::plugin::instance::InstState;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use lux::EmbeddedValue;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
pub struct IdQuery {
    pub inst_id: String,
}

pub async fn list(State(st): State<AppState>) -> Json<serde_json::Value> {
    // M3：回显脱敏——字面 password 遮蔽（与 /config 端点同规则）。
    Json(redact_inst_map(instances_map(&st.lux).await))
}

/// `instances` 全表 → JSON 对象（与 `db::hgetall` 同形态，但经 db 层访问）。
async fn instances_map(lux: &lux::EmbeddedClient) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    if let Ok(pairs) = crate::db::instances::list_raw(lux).await {
        for (inst_id, raw) in pairs {
            let parsed = serde_json::from_str(&raw).unwrap_or(serde_json::Value::String(raw));
            map.insert(inst_id, parsed);
        }
    }
    serde_json::Value::Object(map)
}

/// 实例名册（配置全集 ∪ 运行态合并）：每个实例配置附运行状态。
///
/// **单一权威数据源**——`/inststatus`（`mgr.status()`）只含已 start 过的实例，
/// `auto_start=false` 从未启动的配置实例会缺席，导致 MCP/AI 拿到的实例列表
/// 不完整（实测：页面 3 个实例，MCP 只看到 1 个运行中的）。roster 合并 lux
/// `instances` 配置全集与运行态，未在运行态的实例标 `state="stopped"`。
pub async fn roster(State(st): State<AppState>) -> Json<serde_json::Value> {
    // M3：回显脱敏后再并入名册（MCP `rsiot_list_instances` 亦经此，不得泄明文密码）。
    let cfgs = redact_inst_map(instances_map(&st.lux).await);
    let stats = st.mgr.status();
    Json(merge_roster(cfgs, &stats))
}

/// 合并配置全集与运行态为名册（纯函数，便于单测）。
///
/// - 配置中的实例：附 `state`（取自运行态），未运行标 `"stopped"`。
/// - 运行态中配置没有的实例（config.toml/代码启动，不在 lux `instances`）：追加，
///   仅含 `inst_id` + `state`。**必须合并**——否则 MCP/AI 漏看这类实例
///   （前端 roster 会合并，后端不合并则又不一致）。
fn merge_roster(cfgs: serde_json::Value, stats: &HashMap<String, InstState>) -> serde_json::Value {
    let mut out = Vec::new();
    let cfg_obj = cfgs.as_object();
    let cfg_keys: HashSet<&str> = cfg_obj
        .map(|m| m.keys().map(String::as_str).collect())
        .unwrap_or_default();
    // 1. 配置全集：每个实例附运行状态。
    if let Some(map) = cfg_obj {
        for (inst_id, cfg) in map {
            let mut entry = cfg.clone();
            if let Some(m) = entry.as_object_mut() {
                let state = stats
                    .get(inst_id)
                    .and_then(|s| serde_json::to_value(s).ok())
                    .unwrap_or_else(|| serde_json::json!("stopped"));
                m.insert("state".into(), state);
                // 报文诊断面：`SourceEntry.trace`（TraceKind）是唯一事实源（§4.12）——
                // `trace_capable` 决定前端「实例详情 → 通讯报文」是否开放「激活 trace」
                // 入口，`trace_kind` 决定激活后展示裸报文（raw）还是语义日志
                // （semantic）。前端不维护 app_code 白名单（2026-12-27 审查：硬编码
                // 名单曾与后端接入面脱节，新接入插件在前端不可达）。
                if let Some(code) = m
                    .get("app_code")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                {
                    let kind = crate::plugin::registry::plugin_trace_kind(&code);
                    m.insert("trace_capable".into(), serde_json::json!(kind.capable()));
                    m.insert("trace_kind".into(), serde_json::json!(kind.as_str()));
                }
            }
            out.push(entry);
        }
    }
    // 2. 运行态中配置没有的实例（config.toml 启动，不在 lux instances）。
    for (inst_id, state) in stats {
        if !cfg_keys.contains(inst_id.as_str()) {
            out.push(serde_json::json!({
                "inst_id": inst_id,
                "state": serde_json::to_value(state).unwrap_or_else(|_| serde_json::json!("stopped")),
            }));
        }
    }
    serde_json::Value::Array(out)
}

pub async fn get(State(st): State<AppState>, Query(q): Query<IdQuery>) -> Json<serde_json::Value> {
    match crate::db::instances::get_raw(&st.lux, &q.inst_id)
        .await
        .unwrap_or(None)
    {
        Some(s) => {
            let val = serde_json::from_str(&s).unwrap_or(serde_json::Value::String(s));
            // M3：回显脱敏（MCP `rsiot_get_instance_config` 亦经此）。
            Json(serde_json::json!({ q.inst_id: redact_inst(val) }))
        }
        None => Json(serde_json::json!({})),
    }
}

#[derive(Deserialize)]
pub struct SetReq {
    pub inst_id: String,
    pub object: serde_json::Value,
}

pub async fn set(State(st): State<AppState>, Json(req): Json<SetReq>) -> Response {
    let mut obj = req.object;
    if let Some(m) = obj.as_object_mut() {
        m.insert("inst_id".into(), req.inst_id.clone().into());
    }
    // M3 回写保护：回显是遮蔽值——用户复制整份配置回存时 password 仍是 `"***"`，
    // 用库中原值恢复（哨兵不得落库变成真实密码），恢复后才做整体校验与落库。
    let old_raw = crate::db::instances::get_raw(&st.lux, &req.inst_id)
        .await
        .unwrap_or(None);
    restore_masked_password(&mut obj, old_raw.as_deref());
    // 先反序列化校验整体合法性（host_kind/app_code/app_type 等），失败直接返回错误——
    // 避免"set 成功存入非法配置、startinst 反序列化才报错"的延迟失败让用户困惑。
    let inst: crate::types::InstConfig = match serde_json::from_value(obj.clone()) {
        Ok(i) => i,
        Err(e) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                format!("invalid instance config: {e}"),
                serde_json::json!({"inst_id": req.inst_id}),
            );
        }
    };
    // T1.1：采集组保留键（`bind.collect_group` / `bind.interval_ms`）在保存期无条件
    // 校验（启动期会再校验一次，避免存进去的非法值到 startinst 才暴露）。
    //
    // 曾按 `GROUPED_APP_CODES` 白名单只校验轮询插件——新增走 `GroupScheduler` 的插件
    // 漏登记该白名单会让校验静默失效（fail-open）。`validate_bindings` 只读这两个保留
    // 键、对无它们的实例直接空过（见 `collect_group::resolve_groups`），故对**所有**
    // app_code 校验是安全的：漏登记从"静默失效"变为"结构性不可能"（2026-12-27 审查）。
    if let Err(e) = crate::plugin::collect_group::validate_bindings(&inst.devices) {
        return error_json(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            e,
            serde_json::json!({"inst_id": req.inst_id}),
        );
    }
    let s = serde_json::to_string(&obj).unwrap_or_default();
    if let Err(e) = crate::db::instances::set_raw(&st.lux, &req.inst_id, &s).await {
        tracing::warn!("[routes_inst] HSET instances {} 失败: {e}", req.inst_id);
        return internal_error_json(format!("instance {} 落库失败", req.inst_id));
    }

    // 外部插件实例（host_kind=External）：签发 token，仅此次返回明文（管理员交付给外部进程）。
    // 注意：set 每次调 issue 会覆盖旧 token（旧 token 失效）；重复 set 即轮换。
    if inst.host_kind == crate::types::HostKind::External {
        match crate::db::ext_token::issue(&st.lux, &st.jwt_secret, &req.inst_id).await {
            Ok(token) => {
                return Json(serde_json::json!({"status": "ok", "plugin_token": token}))
                    .into_response()
            }
            Err(e) => tracing::warn!("[routes_inst] issue token for {} failed: {e}", req.inst_id),
        }
    }
    Json(serde_json::json!({"status": "ok"})).into_response()
}

#[derive(Deserialize)]
pub struct DelReq {
    pub inst_id: String,
}

/// 级联删除实例的全部痕迹：停运行 task → 清 rtdata（按归属表决策）→ 清 stat →
/// 清 trace → 删配置 → 清 token/luakv。
///
/// **顺序关键**：先 `HGET` 读配置拿 devid 列表，再 `HDEL` 删配置——否则配置删了
/// 就读不到关联设备，rtdata 会残留成孤儿（北向发布器仍发布）。各步骤容错（warn 不
/// 中断），尽力清完避免半残留，与原 `delete` 的语义一致。`pub(crate)` 供
/// `purge` 批量复用。
///
/// **rtdata 清理按归属表决策（D-OWN-2 闭环）**：处理对象 = `dev2inst` 反查该宿主
/// 的全部 devid（配置设备经启动预登记在册、运行时设备经 SampleSender 出口登记在
/// 册，两类统一经归属表）∪ 配置声明 devids（安全网：预登记失败/旧数据目录无
/// dev2inst 时兜底）。在册设备的 rtdata 仅当本实例是**最后宿主**才清——
/// `remove_owner` 返"列表空"信号；多宿主共写设备删一宿主不清数据（归属列表留
/// 其余宿主）。不在册的配置设备按原语义直删（安全网）。
pub(crate) async fn cascade_delete(st: &AppState, inst_id: &str) {
    // 1. 先读配置，收集该实例的配置声明 devid（rtdata key 依据 + 归属安全网）。
    //    优先 lux instances；配置不在 lux（config.toml/代码启动实例，如 sim1）时
    //    回退 mgr 运行态配置快照——否则 devids=[] → rtdata 不清 → 孤儿残留（前端"设备残留"bug）。
    let cfg_devids: Vec<String> = match crate::db::instances::get(&st.lux, inst_id)
        .await
        .unwrap_or(None)
    {
        Some(cfg) => cfg.devices.into_iter().map(|d| d.devid).collect(),
        None => st
            .mgr
            .config_snapshot(inst_id)
            .map(|cfg| cfg.devices.into_iter().map(|d| d.devid).collect())
            .unwrap_or_default(),
    };
    // 1b. 归属反查（闭环主路径）：dev2inst 中该宿主的全部 devid——含配置设备
    //     （启动预登记）与运行时设备（lua set_value/transform 派生，经
    //     SampleSender 登记）。与配置声明取并集（安全网路径不丢）。
    let owned: HashSet<String> = match crate::db::dev_registry::devices_of(&st.lux, inst_id).await {
        Ok(devs) => devs.into_iter().collect(),
        Err(e) => {
            tracing::warn!("[routes_inst] dev2inst 反查 {inst_id} 失败（退化为配置路径）: {e}");
            HashSet::new()
        }
    };
    let devids: Vec<String> = {
        let mut all = owned.clone();
        all.extend(cfg_devids);
        all.into_iter().collect()
    };
    // 2. 停运行中的实例 task（若在跑，否则 no-op）。
    if let Err(e) = st.mgr.stop(inst_id).await {
        tracing::warn!("[routes_inst] stop {inst_id} on delete failed: {e}");
    }
    // 2b. stop 仅置 Stopped（保留死活历史），删除需彻底移除运行态记录——
    //     否则 /inst/stats 持续返回已删除实例（残留 bug）。
    st.mgr.remove_state(inst_id);
    // 3. 清该实例所有设备的实时数据（防默认北向实例发孤儿）。
    //    归属在册：remove_owner 移除本宿主，列表空（最后宿主）才清 rtdata——
    //    多宿主共写设备删一宿主不清数据（D-OWN-2）；
    //    不在册（配置路径安全网）：按原语义直删。
    for dev_id in &devids {
        if owned.contains(dev_id) {
            match crate::db::dev_registry::remove_owner(&st.lux, dev_id, inst_id).await {
                Ok(true) => {}         // 最后宿主 → 继续清 rtdata
                Ok(false) => continue, // 仍有其它宿主共写 → 保留 rtdata 与归属列表
                Err(e) => {
                    // 归属移除失败 → 保守不删（防误清可能共写的数据）。
                    tracing::warn!("[routes_inst] remove owner {dev_id} <- {inst_id} failed: {e}");
                    continue;
                }
            }
        }
        if let Err(e) = crate::db::rtdata::delete_device(&st.rtdata_lux, dev_id).await {
            tracing::warn!("[routes_inst] delete rtdata:{dev_id} failed: {e}");
        }
    }
    // 4. 清实例指标快照。
    if let Err(e) = crate::db::stat::delete(&st.lux, inst_id).await {
        tracing::warn!("[routes_inst] delete stat:{inst_id} failed: {e}");
    }
    // 5. 清报文 trace 注册（内存态，deactivate 即从 DashMap 移除）。
    st.trace_registry.deactivate(inst_id);
    // 6. 删实例配置（HDEL）。审计 B1：对齐邻居步骤的 warn 模式（purge 级联
    //    清理语义：单步失败告警继续，不因一步中断整条清理链）。
    if let Err(e) = crate::db::instances::delete(&st.lux, inst_id).await {
        tracing::warn!("[routes_inst] HDEL instances {inst_id} failed: {e}");
    }
    // 7. 清外部插件 token（实例没了 token 必失效——安全底线）。
    if let Err(e) = crate::db::ext_token::remove(&st.lux, inst_id).await {
        tracing::warn!("[routes_inst] remove token for {inst_id} failed: {e}");
    }
    // 8. 清 Lua kv（脚本持久状态随实例失效）。
    if let Err(e) = crate::db::luakv::remove(&st.lux, inst_id).await {
        tracing::warn!("[routes_inst] remove luakv for {inst_id} failed: {e}");
    }
}

pub async fn delete(
    State(st): State<AppState>,
    Json(req): Json<DelReq>,
) -> Json<serde_json::Value> {
    cascade_delete(&st, &req.inst_id).await;
    Json(serde_json::json!({"status": "deleted"}))
}

#[derive(Deserialize)]
pub struct PurgeReq {
    /// 清空范围：`all`（删所有实例 + 级联，重置业务数据）/ `rtdata`（只清实时数据缓存）。
    pub scope: String,
}

/// `POST /api/v1/purge`：清空业务数据（重置）。
///
/// - `scope=all`：遍历所有实例逐个 `cascade_delete`（停 task + 清 rtdata/stat/trace/
///   配置/token/luakv），再兜底 `KEYS` 清残留孤儿，最后清归属表 `dev2inst`。
///   **绝不碰** `users`/`passwords`/`groups`/`accesskey`/`ext_tokens` Hash 整体——
///   只删已删实例的精确 field。
/// - `scope=rtdata`：只 `KEYS rtdata:*` + DEL（清实时数据缓存，保留实例配置），
///   并同步清归属表 `dev2inst`——rtdata 已清，保留归属无意义（D-OWN-2）。
///
/// 无 FLUSHDB（lux 未验证支持），全用 `KEYS` + `DEL`（对标 `routes_rtdata.rs:88` 遍历）。
pub async fn purge(State(st): State<AppState>, Json(req): Json<PurgeReq>) -> Response {
    match req.scope.as_str() {
        "all" => {
            let insts = crate::db::instances::list_raw(&st.lux)
                .await
                .unwrap_or_default();
            let n_inst = insts.len();
            for (inst_id, _raw) in &insts {
                cascade_delete(&st, inst_id).await;
            }
            // 兜底：清 cascade 可能遗漏的孤儿（配置已不在但数据残留的历史痕迹）。
            let n_rtdata = crate::db::rtdata::purge_all(&st.rtdata_lux)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!("[routes_inst] purge rtdata:* failed: {e}");
                    0
                });
            let _ = del_by_pattern(&st.lux, "stat:*").await;
            let _ = del_by_pattern(&st.lux, "luakv:*").await;
            // 归属表同步清空（D-OWN-2）：rtdata 已清，保留归属无意义——且覆盖
            // cascade 触不到的孤儿归属（宿主实例早已不在 instances 表的残条目）。
            if let Err(e) = crate::db::dev_registry::clear(&st.lux).await {
                tracing::warn!("[routes_inst] purge clear dev2inst failed: {e}");
            }
            Json(serde_json::json!({
                "status": "purged",
                "instances": n_inst,
                "rtdata_keys": n_rtdata,
            }))
            .into_response()
        }
        "rtdata" => {
            let n = crate::db::rtdata::purge_all(&st.rtdata_lux)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!("[routes_inst] purge rtdata:* failed: {e}");
                    0
                });
            // 归属表同步清空（D-OWN-2）：rtdata 已清，保留归属无意义。
            if let Err(e) = crate::db::dev_registry::clear(&st.lux).await {
                tracing::warn!("[routes_inst] purge clear dev2inst failed: {e}");
            }
            Json(serde_json::json!({"status": "purged", "rtdata_keys": n})).into_response()
        }
        other => error_json(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            format!("unknown scope: '{other}', expected 'all' or 'rtdata'"),
            serde_json::json!({"scope": other}),
        ),
    }
}

// ---- 实例回显脱敏（M3，与 routes_sys::redact_config 的 `"***"` 形态对齐）----

/// 回显遮蔽哨兵（与 `/config` 端点 `redact_config` 一致的三星形态）。
pub(crate) const MASK: &str = "***";

/// 实例配置回显脱敏（纯函数）：`app_config.password` 为**字面值**（非 `secret:`
/// 引用）时遮蔽为 `"***"`；引用形原样（本身非明文，遮了反而毁配置语义）；
/// username 等其余字段与其他键零改动（south/无密码实例不受影响）。
pub(crate) fn redact_inst(mut inst: serde_json::Value) -> serde_json::Value {
    if let Some(serde_json::Value::Object(app)) = inst.get_mut("app_config") {
        let literal = matches!(
            app.get("password"),
            Some(serde_json::Value::String(p)) if !p.starts_with(crate::db::secrets::REF_PREFIX)
        );
        if literal {
            app.insert("password".into(), serde_json::json!(MASK));
        }
    }
    inst
}

/// `list`/`roster` 的 map 形态（`{inst_id: <InstConfig>}`）逐实例脱敏。
pub(crate) fn redact_inst_map(mut v: serde_json::Value) -> serde_json::Value {
    if let Some(map) = v.as_object_mut() {
        for (_, inst) in map.iter_mut() {
            *inst = redact_inst(inst.take());
        }
    }
    v
}

/// set 保存前恢复遮蔽哨兵（纯函数）：回显给用户的是遮蔽值，用户从 UI/agent 复制
/// 整份配置回存时 `password` 仍是 `"***"`——用库中原配置的真值替换；库中无原值
/// （原本无密码）则移除该键（哨兵不得落库变成真实密码）。非哨兵值（新明文 /
/// `secret:` 引用）原样。
pub(crate) fn restore_masked_password(obj: &mut serde_json::Value, old_raw: Option<&str>) {
    let Some(serde_json::Value::Object(app)) = obj.get_mut("app_config") else {
        return;
    };
    let is_sentinel =
        matches!(app.get("password"), Some(serde_json::Value::String(s)) if s == MASK);
    if !is_sentinel {
        return;
    }
    // 库中原配置的 password（raw 解析失败 / 无该实例 / 无该键 → None → 移除哨兵）。
    let old_pw = old_raw
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|old| {
            old.get("app_config")
                .and_then(|a| a.get("password"))
                .and_then(|p| p.as_str())
                .map(String::from)
        });
    match old_pw {
        Some(p) => {
            app.insert("password".into(), serde_json::json!(p));
        }
        None => {
            app.remove("password");
        }
    }
}

/// `KEYS <pattern>` + 逐个 `DEL`，返回删除数量。
///
/// 仿 `routes_rtdata.rs:88` 的 KEYS 遍历模式。仅用于 purge 的兜底清理，
/// **不**对 `users`/`passwords`/`groups`/`accesskey`/`ext_tokens` 等系统 key 调用。
async fn del_by_pattern(c: &lux::EmbeddedClient, pattern: &str) -> usize {
    let keys = match c.execute_value("KEYS", &[pattern]).await {
        Ok(EmbeddedValue::Array(ks)) => ks,
        _ => return 0,
    };
    let mut n = 0;
    for k in keys {
        let key = match &k {
            EmbeddedValue::Bulk(b) => String::from_utf8_lossy(b).to_string(),
            EmbeddedValue::Simple(s) => s.clone(),
            _ => continue,
        };
        if crate::db::execute_write(c, "DEL", &[&key]).await.is_ok() {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 启动测试 lux（仿 `db/rtdata.rs` batch_tests harness，端口 0 + 唯一 data_dir）。
    async fn start_lux(name: &str) -> (lux::ServerHandle, lux::EmbeddedClient) {
        let dir = std::env::temp_dir().join(format!("purge-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::db::prepare_lux_data_dir(&dir).unwrap();
        let mut sc = lux::ServerConfig::default();
        sc.port = 0;
        sc.data_dir = dir.to_str().unwrap().to_string();
        sc.storage = lux::StorageConfig {
            mode: lux::StorageMode::Tiered,
            dir: sc.data_dir.clone(),
        };
        sc.save_interval = std::time::Duration::from_secs(60);
        let h = lux::run_with_config(sc).await.unwrap();
        let c = h.client();
        (h, c)
    }

    /// purge 兜底清理：只删匹配 pattern 的 key，其他前缀保留（绝不误伤 stat/users 等）。
    #[tokio::test]
    async fn del_by_pattern_clears_matching_keys_only() {
        let (_h, c) = start_lux("pattern").await;
        c.execute("SET", &["rtdata:a", "1"]).await.unwrap();
        c.execute("SET", &["rtdata:b", "1"]).await.unwrap();
        c.execute("SET", &["stat:x", "1"]).await.unwrap();
        c.execute("SET", &["users:keep", "1"]).await.unwrap();
        let n = del_by_pattern(&c, "rtdata:*").await;
        assert_eq!(n, 2, "两个 rtdata key 被删");
        let stat_exists = c.execute_value("EXISTS", &["stat:x"]).await.unwrap();
        assert_ne!(stat_exists, lux::EmbeddedValue::Int(0), "stat 保留");
        let users_exists = c.execute_value("EXISTS", &["users:keep"]).await.unwrap();
        assert_ne!(users_exists, lux::EmbeddedValue::Int(0), "users 保留");
    }

    /// roster = 配置全集 ∪ 运行态：未启动的配置实例也列出，标 state="stopped"。
    /// 这是 MCP `rsiot_list_instances` 的核心不变量——之前调 /inststatus（仅运行态）
    /// 会漏掉 auto_start=false 从未启动的实例（实测 bug：页面 3 个，MCP 只见 1 个）。
    #[test]
    fn merge_roster_includes_unstarted_instances_as_stopped() {
        let cfgs = serde_json::json!({
            "sim-01": {"inst_id": "sim-01", "app_code": "dataSim"},
            "sim-02": {"inst_id": "sim-02", "app_code": "dataSim"},
            "sim-03": {"inst_id": "sim-03", "app_code": "dataSim"}
        });
        let mut stats = HashMap::new();
        stats.insert("sim-01".to_string(), InstState::Running);
        let roster = merge_roster(cfgs, &stats);
        let arr = roster.as_array().expect("roster is array");
        assert_eq!(arr.len(), 3, "全部 3 个配置实例都列出");
        let state_of = |id: &str| {
            arr.iter()
                .find(|e| e.get("inst_id").and_then(|v| v.as_str()) == Some(id))
                .and_then(|e| e.get("state"))
                .and_then(|v| v.as_str())
        };
        assert_eq!(state_of("sim-01"), Some("running"), "运行中的标 running");
        assert_eq!(state_of("sim-02"), Some("stopped"), "未启动的标 stopped");
        assert_eq!(state_of("sim-03"), Some("stopped"), "未启动的标 stopped");
    }

    /// roster 必须收录运行态中配置没有的实例（config.toml 启动的，不在 lux instances）。
    /// 否则 MCP/AI 漏看这类实例，与前端 roster（合并运行态）不一致。
    #[test]
    fn merge_roster_includes_runtime_only_instances() {
        let cfgs = serde_json::json!({
            "sim-01": {"inst_id": "sim-01", "app_code": "dataSim"}
        });
        let mut stats = HashMap::new();
        stats.insert("sim-01".to_string(), InstState::Running);
        stats.insert("sim-cfgless".to_string(), InstState::Running); // 配置里没有
        let roster = merge_roster(cfgs, &stats);
        let arr = roster.as_array().expect("roster is array");
        assert_eq!(arr.len(), 2, "配置1个 + 运行态多余1个 = 2");
        let cfgless = arr
            .iter()
            .find(|e| e.get("inst_id").and_then(|v| v.as_str()) == Some("sim-cfgless"))
            .expect("运行态多余实例被收录");
        assert_eq!(
            cfgless.get("state").and_then(|v| v.as_str()),
            Some("running"),
            "运行态多余实例带 state"
        );
    }

    // ===== 报文诊断面（2026-12-27 审查修复：后端 SourceEntry.trace 驱动）=====

    fn trace_fields<'a>(
        roster: &'a serde_json::Value,
        id: &str,
    ) -> (Option<bool>, Option<&'a str>) {
        let arr = roster.as_array().expect("roster is array");
        let e = arr
            .iter()
            .find(|e| e.get("inst_id").and_then(|v| v.as_str()) == Some(id))
            .expect("条目存在");
        (
            e.get("trace_capable").and_then(|v| v.as_bool()),
            e.get("trace_kind").and_then(|v| v.as_str()),
        )
    }

    /// roster 给带 `app_code` 的条目附 `trace_capable` / `trace_kind`
    /// （未注册 / 无诊断面 → false / "none"）。
    #[test]
    fn merge_roster_attaches_trace_fields_from_registry() {
        let cfgs = serde_json::json!({
            "s-unknown": {"inst_id": "s-unknown", "app_code": "noSuchPlugin"},
            "s-datasim": {"inst_id": "s-datasim", "app_code": "dataSim"},
            // 北向 Sink 也走统一查询入口（plugin_trace_kind 双表）：luaNorth 是 D1
            // 推送型（§5.5 仅日志档）→ false / "none"。
            "n-mqtt": {"inst_id": "n-mqtt", "app_code": "luaNorth", "app_type": "North"}
        });
        let roster = merge_roster(cfgs, &HashMap::new());
        assert_eq!(
            trace_fields(&roster, "s-unknown"),
            (Some(false), Some("none"))
        );
        assert_eq!(
            trace_fields(&roster, "s-datasim"),
            (Some(false), Some("none"))
        );
        assert_eq!(trace_fields(&roster, "n-mqtt"), (Some(false), Some("none")));
    }

    /// 裸报文面：modbusClient（TraceIo）→ `trace_capable=true, trace_kind="raw"`。
    #[cfg(feature = "modbus")]
    #[test]
    fn merge_roster_marks_raw_trace_plugin() {
        let cfgs = serde_json::json!({
            "m-1": {"inst_id": "m-1", "app_code": "modbusClient"}
        });
        let roster = merge_roster(cfgs, &HashMap::new());
        assert_eq!(trace_fields(&roster, "m-1"), (Some(true), Some("raw")));
    }

    /// 语义日志面：库自管 socket、拿不到裸字节的插件（iec104 / melsec）→ 可激活，
    /// `trace_kind="semantic"`。
    #[cfg(feature = "iec104")]
    #[test]
    fn merge_roster_marks_semantic_trace_plugin() {
        let cfgs = serde_json::json!({
            "i-1": {"inst_id": "i-1", "app_code": "iec104Client"},
            "i-2": {"inst_id": "i-2", "app_code": "melsecClient"}
        });
        let roster = merge_roster(cfgs, &HashMap::new());
        assert_eq!(trace_fields(&roster, "i-1"), (Some(true), Some("semantic")));
        // melsecClient 只有在该 feature 编入时才注册
        if cfg!(feature = "melsec") {
            assert_eq!(trace_fields(&roster, "i-2"), (Some(true), Some("semantic")));
        }
    }

    // ===== M3：实例回显遮蔽字面 password（与 /config 双标消除）=====

    fn north_inst(password: &str) -> serde_json::Value {
        serde_json::json!({
            "inst_id": "n1", "app_code": "luaNorth", "app_type": "North",
            "app_config": {
                "script": "cloud1", "host": "b.example.com", "port": 1883,
                "username": "u", "password": password
            }
        })
    }

    /// 字面 password 必须遮蔽为 `"***"`（照 /config 端点形态）；username 等其余
    /// 字段原样——绝不经 /insts、/inst/get、/inst/roster 泄漏明文密码。
    #[test]
    fn redact_inst_masks_literal_password() {
        let v = redact_inst(north_inst("plain-secret"));
        assert_eq!(
            v["app_config"]["password"], "***",
            "字面 password 必须遮蔽（M3）"
        );
        assert_eq!(v["app_config"]["username"], "u", "username 原样");
        assert_eq!(v["app_config"]["script"], "cloud1", "script 原样");
        assert_eq!(v["app_config"]["host"], "b.example.com", "host 原样");
    }

    /// `secret:` 引用形不遮蔽（非明文；遮了会毁掉连接序列的引用解析）。
    #[test]
    fn redact_inst_keeps_secret_ref() {
        let v = redact_inst(north_inst("secret:broker_pw"));
        assert_eq!(
            v["app_config"]["password"], "secret:broker_pw",
            "secret 引用形原样"
        );
    }

    /// 无 password 键（south/普通实例）与 app_config 非对象（防御）零变化。
    #[test]
    fn redact_inst_noop_without_password() {
        let south = serde_json::json!({
            "inst_id": "s1", "app_config": {"script": "a", "endpoint": "x"}
        });
        assert_eq!(redact_inst(south.clone()), south, "无 password 键零变化");
        let weird = serde_json::json!({"app_config": 42, "inst_id": "w"});
        assert_eq!(
            redact_inst(weird.clone()),
            weird,
            "app_config 非对象防御零变化"
        );
    }

    /// list/roster 的 map 形态逐实例脱敏（两个路径都过这个函数）。
    #[test]
    fn redact_inst_map_masks_each_entry() {
        let m = serde_json::json!({
            "n1": north_inst("plain-secret"),
            "s1": {"inst_id": "s1", "app_config": {"script": "a"}}
        });
        let v = redact_inst_map(m);
        assert_eq!(v["n1"]["app_config"]["password"], "***");
        assert_eq!(v["n1"]["app_config"]["username"], "u", "其余字段保留");
        assert!(
            v["s1"]["app_config"].get("password").is_none(),
            "south 实例无 password 键不受影响"
        );
    }

    /// set 回写保护：回显的遮蔽哨兵回存时用库中原值恢复（用户没改密码，
    /// 只是复制整份配置回存——不恢复会把 "***" 变成真实密码，实例再也连不上）。
    #[test]
    fn restore_masked_password_recovers_from_store() {
        let mut obj = north_inst("***");
        let old = serde_json::to_string(&north_inst("plain-secret")).unwrap();
        restore_masked_password(&mut obj, Some(&old));
        assert_eq!(
            obj["app_config"]["password"], "plain-secret",
            "哨兵 → 恢复库中原值"
        );
        assert_eq!(obj["app_config"]["username"], "u", "其余字段不动");
    }

    /// 库中原配置本无 password（用户首次存的就是哨兵串）→ 移除键而非存哨兵。
    #[test]
    fn restore_masked_password_removes_when_no_original() {
        let mut obj = north_inst("***");
        let old = serde_json::to_string(&serde_json::json!({
            "inst_id": "n1", "app_config": {"script": "cloud1", "host": "h"}
        }))
        .unwrap();
        restore_masked_password(&mut obj, Some(&old));
        assert!(
            obj["app_config"].get("password").is_none(),
            "库中无原值 → 移除哨兵键（等价无密码声明）"
        );
        // 库中根本没这个实例（首次创建）→ 同样移除。
        let mut obj2 = north_inst("***");
        restore_masked_password(&mut obj2, None);
        assert!(obj2["app_config"].get("password").is_none());
    }

    /// 非哨兵值（用户新改的明文 / secret 引用 / 库中原配置解析失败）原样透传。
    #[test]
    fn restore_masked_password_passes_non_sentinel_through() {
        let old = serde_json::to_string(&north_inst("old-pw")).unwrap();
        for pw in ["brand-new-pw", "secret:broker_pw"] {
            let mut obj = north_inst(pw);
            restore_masked_password(&mut obj, Some(&old));
            assert_eq!(v_password(&obj), pw, "非哨兵原样");
        }
        // 库中 raw 非法 JSON → 无从恢复，非哨兵值仍原样。
        let mut obj = north_inst("keep-me");
        restore_masked_password(&mut obj, Some("not-json"));
        assert_eq!(v_password(&obj), "keep-me");
    }

    fn v_password(v: &serde_json::Value) -> &str {
        v["app_config"]["password"].as_str().expect("password str")
    }
}
