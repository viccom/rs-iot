//! 系统/插件实例相关路由。

use crate::api::{history_telemetry_snapshot, AppState};
use crate::history::rows::WriteErrorKind;
use crate::types::{AppType, InstConfig};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;

pub async fn sysinfo(State(st): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({"hwid": st.hwid, "version": st.version}))
}

// ---- history.health 三档判档（Task 17，P6 告警面前置；Task B/#4 阈值配置化） ----

/// 历史链三档健康判定（纯函数，单测锁边界；阈值自 `[history]`
/// `health_degrading_ratio`/`health_dropping_ratio` 注入——sysstatus
/// handler 经 `st.config().history` 传参，默认 0.5% / 5%）。
///
/// 口径：**累计占比** dropped/(sent+dropped)——sysstatus 是无状态 handler，
/// 手头只有一次计数器快照，占比口径简单可解释（自进程启动以来的丢弃面）；
/// 速率口径需要快照两次求差，复杂度不匹配观测面。分母 0（未发送未丢弃）
/// 占比取 0——无数据不算异常。
///
/// 档位：ok（占比 ≤degrading 且 errors==0）/ degrading（占比 >degrading
/// **或** errors>0——写错误行存在即降档）/ dropping（占比 >dropping，最高
/// 档优先）。`errors` 只触发 degrading 下限不抬档：档位语义锚"丢弃面大小"，
/// 错误面另有 errors/errors_by_kind 字段呈现。
///
/// 与 `degraded`（closed_latched 引擎僵尸锁存位）**并存不 overload**：
/// 置位路径 `record_error_rows` 必然同时计入 errors → health 自然至少
/// degrading，无需特判；degraded 语义（引擎死亡）独立上行。
fn history_health(
    dropped: u64,
    sent: u64,
    errors: u64,
    degrading_ratio: f64,
    dropping_ratio: f64,
) -> &'static str {
    let denom = dropped + sent;
    let ratio = if denom > 0 {
        dropped as f64 / denom as f64
    } else {
        0.0
    };
    if ratio > dropping_ratio {
        "dropping"
    } else if ratio > degrading_ratio || errors > 0 {
        "degrading"
    } else {
        "ok"
    }
}

pub async fn sysstatus(State(st): State<AppState>) -> Json<serde_json::Value> {
    let dbsize = crate::db::dbsize_total(&st.lux, &st.rtdata_lux).await;
    let m = &st.metrics;
    // sysinfo 现采进程 CPU%/mem（process_metrics 公共函数，/metrics 复用）。
    let (cpu, mem) = crate::process_metrics::sample_process_resource();
    // 历史引擎可见性 + Phase 3 治理字段（P6）：stats 仅 engine=="ok"
    // （Some）时非 null；水位/series/archived_tags/deadbands 与 stats 的
    // deadband_evaluated/errors_by_kind 仅 ok 态输出——非 ok 整体省略
    // （省略语义而非 null，与 stats 的 null 语义区分）。ratio 口径与
    // /metrics 一致（P2：suppressed/evaluated，分母 0 时 0）。
    // P4 运行态上行：`degraded` = writer 错误路径锁存的 closed_latched
    // （Closed 桶首增——引擎僵尸/关停），与静态三态 `engine` 分离——旧字段
    // 语义不动（前端兼容），新增字段纯增量。
    let history = match &st.history_stats {
        Some(h) => {
            let snap = history_telemetry_snapshot(&st).await;
            let archived_tags = crate::model::cache::effective()
                .values()
                .filter(|p| p.history)
                .count();
            let evaluated = h
                .deadband_evaluated
                .load(std::sync::atomic::Ordering::Relaxed);
            let ratio = if evaluated > 0 {
                h.deadbanded.load(std::sync::atomic::Ordering::Relaxed) as f64 / evaluated as f64
            } else {
                0.0
            };
            let mut errors_by_kind = serde_json::Map::new();
            for kind in WriteErrorKind::ALL {
                errors_by_kind.insert(
                    kind.as_str().to_string(),
                    serde_json::json!(h.error_rows_of(kind)),
                );
            }
            // 三档判档入参与 stats 块同源同拍（一次快照，health 与 stats 口径一致）。
            let dropped = h.dropped.load(std::sync::atomic::Ordering::Relaxed);
            let sent = h.sent.load(std::sync::atomic::Ordering::Relaxed);
            let errors = h.errors.load(std::sync::atomic::Ordering::Relaxed);
            let mut history = serde_json::json!({
                "feature": cfg!(feature = "history"),
                "enabled": st.config().history.enabled,
                "engine": st.history_engine_state.as_ref(),
                // P4 僵尸上行：Closed 桶首增锁存（引擎僵尸/关停时 writer 置位，
                // 一次为真永不复位）——静态三态仍报 "ok"，运行态异常由此可见。
                "degraded": h.closed_latched.load(std::sync::atomic::Ordering::Relaxed),
                // Task 17 三档：累计占比口径（dropped/(sent+dropped)，见
                // history_health）；阈值 Task B/#4 配置化——handler 从
                // st.config().history 直读（AppState 已持有只读 Arc<AppConfig>，
                // 零新增传递面）；与 degraded 并存不 overload（引擎缺席的
                // None 分支整体省略 health，同 stats=null 省略语义）。
                "health": history_health(
                    dropped,
                    sent,
                    errors,
                    st.config().history.health_degrading_ratio,
                    st.config().history.health_dropping_ratio,
                ),
                "archived_tags": archived_tags,
                "deadbands": {
                    "evaluated": evaluated,
                    "ratio": ratio,
                },
                "stats": {
                    "sent": sent,
                    "written": h.written.load(std::sync::atomic::Ordering::Relaxed),
                    "dropped": dropped,
                    "deadbanded": h.deadbanded.load(std::sync::atomic::Ordering::Relaxed),
                    "deadband_evaluated": evaluated,
                    "skipped": h.skipped.load(std::sync::atomic::Ordering::Relaxed),
                    "lane_mismatch": h.lane_mismatch.load(std::sync::atomic::Ordering::Relaxed),
                    "nonfinite_skipped": h
                        .nonfinite_skipped
                        .load(std::sync::atomic::Ordering::Relaxed),
                    "dup_ts_skipped": h
                        .dup_ts_skipped
                        .load(std::sync::atomic::Ordering::Relaxed),
                    "stale_ts_dropped": h
                        .stale_ts_dropped
                        .load(std::sync::atomic::Ordering::Relaxed),
                    "ts_rejected": h
                        .ts_rejected
                        .load(std::sync::atomic::Ordering::Relaxed),
                    "len_rejected": h
                        .len_rejected
                        .load(std::sync::atomic::Ordering::Relaxed),
                    "errors": errors,
                    "errors_by_kind": serde_json::Value::Object(errors_by_kind),
                },
            });
            if let Some(es) = snap.engine_stats {
                history["series"] = serde_json::json!(es.series);
                history["engine_stats"] = serde_json::json!({
                    "segments": es.segments,
                    "measurements": es.measurements,
                    "disk_usage_bytes": es.disk_usage_bytes,
                    "wal_sequence": es.wal_sequence,
                    "tombstones": es.tombstones,
                    "leased_segments": es.leased_segments,
                    "memory": {
                        "memtable": es.memtable_bytes,
                        "interner": es.interner_bytes,
                        "wal_buffer": es.wal_buffer_bytes,
                        "catalog": es.catalog_bytes,
                        "tag_index": es.tag_index_bytes,
                        "blooms": es.blooms_bytes,
                        "known_series": es.known_series_bytes,
                        "frozen_memtable": es.frozen_memtable_bytes,
                    },
                    "max_segments_per_group": es.max_segments_per_group,
                    "active_queries": es.active_queries,
                    "inflight_bytes": {
                        "query": es.query_inflight_bytes,
                        "compaction": es.compaction_inflight_bytes,
                        "flush": es.flush_inflight_bytes,
                    },
                    "compaction": {
                        "running": es.compaction_running,
                        "pending_tasks": es.compaction_pending_tasks,
                        "deferred_tasks": es.compaction_deferred_tasks,
                        "last_duration_ms": es.compaction_last_duration_ms,
                        "tasks_completed_total": es.compaction_tasks_completed_total,
                        "task_failures_total": es.compaction_task_failures_total,
                    },
                });
            }
            history
        }
        None => serde_json::json!({
            "feature": cfg!(feature = "history"),
            "enabled": st.config().history.enabled,
            "engine": st.history_engine_state.as_ref(),
            "stats": serde_json::Value::Null,
        }),
    };
    Json(serde_json::json!({
        "status": "ok",
        "dbsize": dbsize,
        "instances": st.mgr.status(),
        // RPX R0.6：反代编排配置态摘要（**不做网络探测**——热路径不出网；
        // 实时探针见 GET /api/v1/integrations/mole-reverse-proxy）。
        "netop": crate::netop::config_summary(&st.config().networking, st.hwid.as_ref(), &st.lux).await,
        "metrics": {
            "ctl_send_count": m.ctl_send_count.load(std::sync::atomic::Ordering::Relaxed),
            "ctl_dropped_count": m.ctl_dropped_count.load(std::sync::atomic::Ordering::Relaxed),
            "ctl_not_found_count": m.ctl_not_found_count.load(std::sync::atomic::Ordering::Relaxed),
            "pipeline_processed_count": m.pipeline_processed_count.load(std::sync::atomic::Ordering::Relaxed),
            "pipeline_write_fail_count": m.pipeline_write_fail_count.load(std::sync::atomic::Ordering::Relaxed),
            "pipeline_batch_count": m.pipeline_batch_count.load(std::sync::atomic::Ordering::Relaxed),
            "pipeline_workers_active": m.pipeline_workers_active.load(std::sync::atomic::Ordering::Relaxed),
            "pipeline_worker_deaths": m.pipeline_worker_deaths_count.load(std::sync::atomic::Ordering::Relaxed),
            // 主链路守恒账(架构评估 §3.2):稳态 samples_out − pipeline_processed ==
            // samples_dropped_dead_worker + samples_dropped_closed。
            "samples_out_count": m.samples_out_count.load(std::sync::atomic::Ordering::Relaxed),
            "samples_dropped_dead_worker_count": m
                .samples_dropped_dead_worker_count
                .load(std::sync::atomic::Ordering::Relaxed),
            "samples_dropped_closed_count": m
                .samples_dropped_closed_count
                .load(std::sync::atomic::Ordering::Relaxed),
            "samples_dropped_source_exit_count": m
                .samples_dropped_source_exit_count
                .load(std::sync::atomic::Ordering::Relaxed),
            "hub": {
                "depth_last": m.hub_depth_last.load(std::sync::atomic::Ordering::Relaxed),
                "depth_max": m.hub_depth_max.load(std::sync::atomic::Ordering::Relaxed),
            },
        },
        "process": {
            "uptime_secs": m.started.elapsed().as_secs(),
            "cpu_pct": cpu,
            "mem_bytes": mem,
        },
        // 历史引擎可见性（Phase 3 前置 + P6 治理扩展，构建见上方 history）。
        "history": history,
    }))
}

/// `GET /api/v1/plugins`：插件清单 + **app_config 字段 schema**（V2G-G5）。
///
/// - `sources`/`sinks`：注册表（编入的插件名）。
/// - `schemas`：各插件 `app_config` 字段表（默认值引用各 config 常量，单一事实源）；
///   前端优先用本表渲染表单，未登记的 `app_code`（`schemas` 无条目）回退 JSON
///   文本框——与旧前端镜像行为一致（非回归）。
/// - `schema_version`：形状版本；前端遇不识别版本整体回退本地镜像/JSON 文本框。
pub async fn plugins(State(_st): State<AppState>) -> Json<serde_json::Value> {
    Json(plugins_payload())
}

/// `GET /api/v1/plugins` 响应体（纯函数，便于单测形状）。
#[must_use]
pub fn plugins_payload() -> serde_json::Value {
    serde_json::json!({
        "sources": crate::plugin::registry::source_names(),
        "sinks": crate::plugin::registry::sink_names(),
        "schema_version": crate::plugin::schema::SCHEMA_VERSION,
        "schemas": crate::plugin::schema::schemas(),
        // 能力位（V2B 裁剪构建 404 问题的最小改动解）：feature 缺席时市场类端点
        // `/devmodel/{catalog,pull}`、`/lua/packages/{catalog,sync}` 随编译缺席（404），
        // 前端按能力位显示「市场不可用」而不是把 404 当空目录。
        "capabilities": capabilities_payload(),
    })
}

/// 当前编译面能力位（feature 门控端点的稳定探针）。
///
/// 纯函数；`lua-http` 缺席时对应能力为 false——前端据此禁用市场/同步入口。
#[must_use]
pub fn capabilities_payload() -> serde_json::Value {
    serde_json::json!({
        "devmodel_market": cfg!(feature = "lua-http"),
        "lua_package_market": cfg!(feature = "lua-http"),
        "lua_stdlib_sync": cfg!(feature = "lua-http"),
        "history": cfg!(feature = "history"),
        "integrations_actions": cfg!(feature = "lua-http"),
    })
}

/// `GET /api/v1/config`：返回脱敏后的配置快照。
///
/// 供 AI agent（MCP `get_config` 工具）和运维读配置——**敏感字段遮蔽**
/// （`jwt_secret` / `mqtt.password` / `mqtt.username` / `lux.password`），
/// 结构保留便于 agent 理解配置形态。
/// 对标 v1 §六安全边界"遮 jwt_secret/password/mqtt.password"。
pub async fn config(State(st): State<AppState>) -> Json<serde_json::Value> {
    let mut v = redact_config(&st.config());
    // `/config` 反映**生效配置**：把 lux `integration_config` 覆盖层并入
    // `[networking]` / `[vnt2]`（否则只在覆盖层里配的 token 会显示成 null，
    // 与「GET /config 对 token 脱敏为 ***」的文档口径不符）。
    merge_integration_overlays(&st, &mut v).await;
    Json(v)
}

/// `rsiot.config` 写回白名单（v1）：只允许低风险、按请求生效的键。
///
/// 明确禁止：`jwt_secret`、`mqtt`、`lux`、`api_port`/`api_bind_host`、`bridge`、
/// `networking`、`vnt2`、各类 token、`lua_scripts_root` 等。未知/禁止键一律 400。
fn apply_config_patch(
    current: &crate::config::AppConfig,
    body: &serde_json::Value,
) -> Result<crate::config::AppConfig, String> {
    let Some(obj) = body.as_object() else {
        return Err("config patch must be a JSON object".to_owned());
    };
    if obj.is_empty() {
        return Err("config patch must not be empty".to_owned());
    }
    let mut next = current.clone();
    let mut applied: Vec<String> = Vec::new();
    for (key, value) in obj {
        match key.as_str() {
            "meta" => {
                let Some(meta) = value.as_object() else {
                    return Err("meta must be an object".to_owned());
                };
                if meta.is_empty() {
                    return Err("meta must not be empty".to_owned());
                }
                for (field, raw) in meta {
                    match field.as_str() {
                        "versions_ttl_secs" => {
                            let n = raw
                                .as_u64()
                                .ok_or("meta.versions_ttl_secs must be an unsigned integer")?;
                            if n == 0 || n > 315_360_000 {
                                return Err(
                                    "meta.versions_ttl_secs must be 1..=315360000".to_owned()
                                );
                            }
                            next.meta.versions_ttl_secs = n;
                            applied.push("meta.versions_ttl_secs".to_owned());
                        }
                        "versions_cap" => {
                            let n = raw
                                .as_u64()
                                .ok_or("meta.versions_cap must be an unsigned integer")?;
                            if !(1..=500).contains(&n) {
                                return Err("meta.versions_cap must be 1..=500".to_owned());
                            }
                            next.meta.versions_cap = n as usize;
                            applied.push("meta.versions_cap".to_owned());
                        }
                        other => {
                            return Err(format!("config key meta.{other} is not writable"));
                        }
                    }
                }
            }
            "devmodel_projection" => {
                let raw = value
                    .as_str()
                    .ok_or("devmodel_projection must be a string")?
                    .trim();
                if raw.is_empty() || raw.len() > 128 {
                    return Err("devmodel_projection must be 1..=128 chars".to_owned());
                }
                next.devmodel_projection = raw.to_owned();
                applied.push("devmodel_projection".to_owned());
            }
            "lua_package_catalog_url" | "devmodel_catalog_url" => {
                let raw = value.as_str().ok_or(format!(
                    "{key} must be a string (URL, or empty string to disable the market)"
                ))?;
                // 只有**严格空串** = 显式禁用；纯空白是打错值，必须拒绝而不是静默禁用。
                let next_url = if raw.is_empty() {
                    None
                } else {
                    crate::api::catalog_url::validate_catalog_url(raw)
                        .map_err(|message| format!("{key}: {message}"))?;
                    Some(raw.to_owned())
                };
                if key == "lua_package_catalog_url" {
                    next.lua_package_catalog_url = next_url;
                } else {
                    next.devmodel_catalog_url = next_url;
                }
                applied.push(key.clone());
            }
            "lua_package_cache_versions" => {
                let n = value
                    .as_u64()
                    .ok_or("lua_package_cache_versions must be an unsigned integer")?;
                if !(1..=100).contains(&n) {
                    return Err("lua_package_cache_versions must be 1..=100".to_owned());
                }
                next.lua_package_cache_versions = n as usize;
                applied.push("lua_package_cache_versions".to_owned());
            }
            other => return Err(format!("config key {other} is not writable")),
        }
    }
    next.meta.sanitize();
    Ok(next)
}

/// `PUT /api/v1/config`：白名单子集写回（持久化到 `--config` 文件 + 热替换）。
///
/// 请求体是配置子集覆盖（merge 语义），如 `{"meta":{"versions_cap":20}}`；
/// 只改列出的键，其余保持现状。持久化失败不改内存；成功返回
/// `{status:"ok", persisted:true, applied:[...], config:<脱敏快照>}`。
pub async fn put_config(
    State(st): State<AppState>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let current = st.config();
    let next = match apply_config_patch(&current, &body) {
        Ok(next) => next,
        Err(message) => return err(StatusCode::BAD_REQUEST, &message),
    };
    let Some(path) = st.config_path.clone() else {
        return err(
            StatusCode::CONFLICT,
            "rs-iot was started without --config; config write-back is unavailable",
        );
    };
    if let Err(error) = next.save_to_path(&path) {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("persist config failed: {error}"),
        );
    }
    let mut redacted = redact_config(&next);
    merge_integration_overlays(&st, &mut redacted).await;
    st.replace_config(next);
    Json(serde_json::json!({
        "status": "ok",
        "persisted": true,
        "applied": body.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
        "config": redacted,
    }))
    .into_response()
}

/// 把 `integration_config` 覆盖层并入 `/config` 快照并再次脱敏。
///
/// field=`mole-reverse-proxy` → `networking`，field=`vnt2` → `vnt2`；覆盖层里的
/// secret 是 `secret:<ref>` 字符串，合并后统一掩码为 `***`（未配置保持 null）。
async fn merge_integration_overlays(st: &AppState, v: &mut serde_json::Value) {
    let Ok(lux::EmbeddedValue::Array(arr)) = st
        .lux
        .execute_value("HGETALL", &[crate::netop::config::HASH])
        .await
    else {
        return;
    };
    let mut i = 0;
    while i + 1 < arr.len() {
        let field = crate::db::embedded_to_string(arr[i].clone()).unwrap_or_default();
        let raw = crate::db::embedded_to_string(arr[i + 1].clone()).unwrap_or_default();
        i += 2;
        let target = match field.as_str() {
            "mole-reverse-proxy" => "networking",
            "vnt2" => "vnt2",
            _ => continue,
        };
        let Ok(serde_json::Value::Object(over)) = serde_json::from_str::<serde_json::Value>(&raw)
        else {
            continue;
        };
        if let Some(serde_json::Value::Object(section)) = v.get_mut(target) {
            for (key, value) in over {
                section.insert(key, value);
            }
        }
    }
    if let Some(serde_json::Value::Object(networking)) = v.get_mut("networking") {
        mask_secret_if_set(networking, "server_token");
        mask_secret_if_set(networking, "node_token");
    }
    if let Some(serde_json::Value::Object(vnt2)) = v.get_mut("vnt2") {
        mask_secret_if_set(vnt2, "web_token");
    }
}

/// 配置脱敏：深拷贝后遮蔽敏感字段（保留键、替换值为 `"***"`）。
///
/// 纯函数便于单测。遮蔽点：`jwt_secret`（顶层）、`mqtt.password`、`mqtt.username`、
/// `lux.password`（D-LUX-1：RESP 密码同属凭据，绝不回显明文）、
/// `lua_package_catalog_token`（Lua 包目录 Bearer token）。
/// 其余字段原样（agent 需看 lux 端口/data_dir、bridge bind、log 级别等做诊断）。
pub fn redact_config(cfg: &crate::config::AppConfig) -> serde_json::Value {
    let mut v = serde_json::to_value(cfg).expect("AppConfig serializable");
    if let Some(obj) = v.as_object_mut() {
        if obj.contains_key("jwt_secret") {
            obj.insert("jwt_secret".into(), serde_json::json!("***"));
        }
        mask_secret_if_set(obj, "lua_package_catalog_token");
        mask_secret_if_set(obj, "devmodel_catalog_token");
        if let Some(serde_json::Value::Object(networking)) = obj.get_mut("networking") {
            mask_secret_if_set(networking, "server_token");
            mask_secret_if_set(networking, "node_token");
        }
        if let Some(serde_json::Value::Object(vnt2)) = obj.get_mut("vnt2") {
            mask_secret_if_set(vnt2, "web_token");
        }
        if let Some(serde_json::Value::Object(lux)) = obj.get_mut("lux") {
            if lux.contains_key("password") {
                lux.insert("password".into(), serde_json::json!("***"));
            }
        }
        if let Some(serde_json::Value::Object(mqtt)) = obj.get_mut("mqtt") {
            if mqtt.contains_key("username") {
                mqtt.insert("username".into(), serde_json::json!("***"));
            }
            if mqtt.contains_key("password") {
                mqtt.insert("password".into(), serde_json::json!("***"));
            }
        }
    }
    v
}

/// 遮蔽对象里的字符串型密钥；值为 `null`（未配置）时**保持 null**——`***` 只表示
/// "有值但不回显"，不能让未配置的 token 伪装成已配置。
fn mask_secret_if_set(obj: &mut serde_json::Map<String, serde_json::Value>, key: &str) {
    if obj.get(key).is_some_and(serde_json::Value::is_string) {
        obj.insert(key.into(), serde_json::json!("***"));
    }
}

pub async fn inststatus(State(st): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!(st.mgr.status()))
}

#[derive(Deserialize)]
pub struct IdReq {
    pub inst_id: crate::types::InstId,
}

pub async fn startinst(State(st): State<AppState>, Json(req): Json<IdReq>) -> Response {
    // 配置双源：lux instances（REST 建的实例）；miss 回退 mgr 运行态快照——
    // runtime-only 实例（selfMonitor、config.toml/代码启动）stop 后经此重启
    // （照 cascade_delete 回退先例；stop 保留快照，remove_state/删除才清）。
    let inst: InstConfig = match crate::db::instances::get_raw(&st.lux, req.inst_id.as_ref())
        .await
        .unwrap_or(None)
    {
        Some(raw) => match serde_json::from_str(&raw) {
            Ok(c) => c,
            Err(e) => return err(StatusCode::BAD_REQUEST, &format!("invalid config: {e}")),
        },
        None => match st.mgr.config_snapshot(req.inst_id.as_ref()) {
            Some(c) => c,
            None => return err(StatusCode::NOT_FOUND, "instance not found"),
        },
    };
    // M-2 绑定事实校验（南向 Source）：每条绑定的设备须在 devreg 且模型可展开
    // （params 齐/地址可解析）——fail-fast 拒启动带指引，不带病运行（插件侧
    // 装配期也会再展开一次，此处给 REST 调用方即时反馈）。
    if inst.app_type == AppType::South {
        for b in &inst.devices {
            if let Err(e) = crate::model::expand::expand_binding(&st.lux, b).await {
                return err(
                    StatusCode::NOT_FOUND,
                    &format!(
                        "绑定设备 {} 展开失败: {e}（先 POST /api/v1/devreg/set 建设备\
                         或 POST /api/v1/migrate/inline-devices 迁移旧配置）",
                        b.devid
                    ),
                );
            }
        }
    }
    // 按方向分发（R4）：South→Source、North→Sink（此前 North 被 400 拒绝）。
    let result = match inst.app_type {
        AppType::South => st.mgr.start_source(inst).await,
        AppType::North => st.mgr.start_sink(inst).await,
    };
    match result {
        // 唯一启动守卫：已运行实例二次 startinst → 409（幂等与否交调用方决定）
        Err(e @ crate::error::RsIotError::InstanceAlreadyRunning(_)) => {
            err(StatusCode::CONFLICT, &e.to_string())
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        Ok(()) => {
            // effective 物化缓存增量刷新（实例启动可能伴随模型/设备注册变更；
            // fail-soft：失败不影响启动结果——下个写路径兜底）。
            if let Err(e) = crate::model::cache::reload(&st.lux).await {
                tracing::warn!("[model] startinst 后 effective 缓存刷新失败: {e}");
            }
            Json(serde_json::json!({"status": "ok"})).into_response()
        }
    }
}

pub async fn stopinst(State(st): State<AppState>, Json(req): Json<IdReq>) -> Response {
    let _ = st.mgr.stop(req.inst_id.as_ref()).await;
    Json(serde_json::json!({"status": "ok"})).into_response()
}

// ---- 局部类型/工具 ----
type StatusCode = axum::http::StatusCode;
type Response = axum::response::Response;

fn err(code: StatusCode, msg: &str) -> Response {
    (code, msg.to_string()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    /// V2G-G5：`/plugins` 下发 schema（形状版本 + 各插件字段表）。
    #[test]
    fn plugins_payload_includes_schema_version_and_schemas() {
        let v = plugins_payload();
        assert_eq!(
            v["schema_version"],
            serde_json::json!(crate::plugin::schema::SCHEMA_VERSION)
        );
        assert!(v["sources"].is_array());
        assert!(v["schemas"].is_array(), "schemas 应为数组: {v}");
        // V2B 能力位：默认构建（lua + lua-http）下市场能力开启；history 出默认面。
        assert_eq!(
            v["capabilities"]["devmodel_market"],
            cfg!(feature = "lua-http")
        );
        assert_eq!(
            v["capabilities"]["lua_package_market"],
            cfg!(feature = "lua-http")
        );
        assert_eq!(v["capabilities"]["history"], cfg!(feature = "history"));
        // 每条 schema 有 app_code 与 fields 数组（前端按 app_code 选表单）。
        for s in v["schemas"].as_array().expect("schemas array") {
            assert!(s["app_code"].is_string(), "{s}");
            assert!(s["fields"].is_array(), "{s}");
        }
        // 已登记 schema 的 app_code 必在 sources 里（否则前端无法建该实例）。
        let sources: Vec<&str> = v["sources"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|x| x.as_str())
            .collect();
        for s in v["schemas"].as_array().unwrap() {
            let code = s["app_code"].as_str().unwrap();
            assert!(
                sources.contains(&code) || code == "dataSim",
                "schema app_code {code} 应在 sources 中（dataSim 特例：无链路 Source）"
            );
        }
    }

    /// 敏感字段遮蔽，非敏感保留（规则7：业务逻辑变化时测试要失败——这里锁"绝不泄露密钥"）。
    #[test]
    fn redact_masks_secrets_keeps_structure() {
        // 用 toml 构造带敏感值的配置（避免 field_reassign_with_default lint）。
        let toml_str = r#"
jwt_secret = "real-secret-32-bytes-aaaaaaaaaaaaa"
lua_package_catalog_token = "hub-catalog-tok"
devmodel_catalog_token = "dmp-catalog-tok"
[networking]
server_token = "secret:mole_tok"
[lux]
password = "resp-pass"
port = 6390
[mqtt]
username = "broker-user"
password = "broker-pass"
host = "broker.example.com"
port = 1883
"#;
        let cfg: AppConfig = toml::from_str(toml_str).expect("parse");

        let v = redact_config(&cfg);
        // 敏感字段必须遮蔽（绝不泄露）。
        assert_eq!(v["jwt_secret"], "***", "jwt_secret must be masked");
        assert_eq!(
            v["lua_package_catalog_token"], "***",
            "lua package catalog token must be masked"
        );
        assert_eq!(
            v["devmodel_catalog_token"], "***",
            "dmp token must be masked"
        );
        assert_eq!(
            v["networking"]["server_token"], "***",
            "mole token must be masked"
        );
        assert!(
            !v.to_string().contains("catalog-tok") && !v.to_string().contains("mole_tok"),
            "token 明文/ref 不得出现"
        );
        assert_eq!(v["mqtt"]["username"], "***", "mqtt username must be masked");
        assert_eq!(v["mqtt"]["password"], "***", "mqtt password must be masked");
        assert_eq!(
            v["lux"]["password"], "***",
            "lux RESP password must be masked"
        );
        // 非敏感字段保留（agent 诊断需看端口/周期）。
        assert_eq!(v["mqtt"]["port"], 1883, "mqtt port preserved");
        assert_eq!(
            v["mqtt"]["host"], "broker.example.com",
            "mqtt host preserved"
        );
        assert_eq!(v["lux"]["port"], 6390, "lux port preserved");
    }

    /// `[vnt2].web_token`（V2B-13/V2B-14）必须脱敏——ref 也不回显；未配置保持 null。
    #[test]
    fn redact_masks_vnt2_web_token() {
        let cfg = AppConfig {
            vnt2: crate::config::Vnt2Config {
                web_token: Some("secret:vnt2_web_token".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let v = redact_config(&cfg);
        assert_eq!(v["vnt2"]["web_token"], "***");
        assert!(!v.to_string().contains("vnt2_web_token"));
        assert_eq!(
            v["vnt2"]["web_addr"], "127.0.0.1:19099",
            "非 token 字段保留"
        );
        let v = redact_config(&AppConfig::default());
        assert!(v["vnt2"]["web_token"].is_null(), "未配置不得伪装成 ***");
    }

    /// 无密码的 broker（匿名）也不应泄露 username 结构。
    #[test]
    fn redact_handles_none_credentials() {
        let cfg = AppConfig::default(); // mqtt.username/password 默认 None
        let v = redact_config(&cfg);
        assert_eq!(v["jwt_secret"], "***");
    }

    /// `[networking].server_token` / `node_token`（`secret:<ref>` 或字面值）必须脱敏——ref 也不回显。
    #[test]
    fn redact_masks_networking_server_token() {
        let cfg = AppConfig {
            networking: crate::config::NetworkingConfig {
                server_token: Some("secret:mole_token".into()),
                node_token: Some("secret:mole_node_token".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let v = redact_config(&cfg);
        assert_eq!(v["networking"]["server_token"], "***");
        assert_eq!(v["networking"]["node_token"], "***");
        assert!(!v.to_string().contains("mole_token"));
        assert!(!v.to_string().contains("mole_node_token"));
        // 非 token 字段保留（前端只读配置页需要看形态）。
        assert_eq!(v["networking"]["client_rest"], "127.0.0.1:59870");
        // 未配置（null）不得伪装成 "***"。
        let cfg = AppConfig::default();
        let v = redact_config(&cfg);
        assert!(v["networking"]["server_token"].is_null(), "{v}");
        assert!(v["networking"]["node_token"].is_null(), "{v}");
        assert!(v["devmodel_catalog_token"].is_null(), "{v}");
    }

    // ---- Task 17：history.health 三档判档（累计占比口径，纯函数；
    //     Task B/#4 起阈值参数化，既有断言以默认阈值为基线不变） ----

    /// 三档语义：ok（占比 ≤0.5% 且 errors==0）/ degrading（占比 >0.5% 或
    /// errors>0）/ dropping（占比 >5%）。占比 = dropped/(sent+dropped) 累计值
    /// ——无状态 handler 只有一次计数器快照，累计口径简单可解释。
    #[test]
    fn history_health_three_tiers() {
        let d = crate::config::HistoryConfig::default();
        let hh = |dropped, sent, errors| {
            history_health(
                dropped,
                sent,
                errors,
                d.health_degrading_ratio,
                d.health_dropping_ratio,
            )
        };
        // ok：0% 丢弃且无错误
        assert_eq!(hh(0, 1000, 0), "ok");
        // degrading：1%（10/1000）落在 (0.5%, 5%]
        assert_eq!(hh(10, 990, 0), "degrading");
        // dropping：10%（100/1000）> 5%
        assert_eq!(hh(100, 900, 0), "dropping");
        // errors>0 即至少 degrading（零丢弃也降档）
        assert_eq!(hh(0, 1000, 1), "degrading");
        // errors 只触发 degrading 下限，不抬档到 dropping（档位由占比决定）
        assert_eq!(hh(0, 1000, 999), "degrading");
        // 分母 0（未发送未丢弃）：占比 0 → ok；有 errors 仍 degrading
        assert_eq!(hh(0, 0, 0), "ok");
        assert_eq!(hh(0, 0, 7), "degrading");
        // 全丢（sent=0）：占比 100% → dropping
        assert_eq!(hh(50, 0, 0), "dropping");
    }

    /// 阈值边界（严格 >）：恰 0.5% 不算 degrading、恰 5% 不算 dropping
    ///（5/1000 与 50/1000 的 f64 商与字面常量同为最近舍入双精度，判定确定）。
    #[test]
    fn history_health_boundaries_strict_gt() {
        let d = crate::config::HistoryConfig::default();
        let hh = |dropped, sent, errors| {
            history_health(
                dropped,
                sent,
                errors,
                d.health_degrading_ratio,
                d.health_dropping_ratio,
            )
        };
        assert_eq!(hh(5, 995, 0), "ok", "恰 0.5%：不 > 阈 → ok");
        assert_eq!(hh(6, 994, 0), "degrading", "0.6% > 0.5%");
        assert_eq!(
            hh(50, 950, 0),
            "degrading",
            "恰 5%：不 > 阈 → 停在 degrading"
        );
        assert_eq!(hh(51, 949, 0), "dropping", "5.1% > 5%");
    }

    /// Task B/#4：自定义阈值判档——阈值从 HistoryConfig 传入（sysstatus
    /// handler 同源接线 `st.config().history`）。degrading 收紧到 0.001 时
    /// 0.5% 占比（默认阈下恰不越界为 ok）转 degrading；dropping 收紧到
    /// 0.02 时 5% 占比直接 dropping。
    #[test]
    fn history_health_custom_thresholds() {
        let d = crate::config::HistoryConfig::default();
        // 默认阈：50/(50+9950)=0.5% 恰不 > 0.005 → ok（基线对照）
        assert_eq!(
            history_health(
                50,
                9_950,
                0,
                d.health_degrading_ratio,
                d.health_dropping_ratio
            ),
            "ok",
            "默认阈下恰 0.5% → ok"
        );
        // degrading=0.001：0.5% > 0.1% → degrading
        assert_eq!(
            history_health(50, 9_950, 0, 0.001, d.health_dropping_ratio),
            "degrading",
            "degrading=0.001 时 0.5% 占比转 degrading"
        );
        // dropping=0.02：5% 占比（50/1000）> 2% → dropping
        assert_eq!(
            history_health(50, 950, 0, d.health_degrading_ratio, 0.02),
            "dropping",
            "dropping=0.02 时 5% 占比直接 dropping"
        );
    }
}
