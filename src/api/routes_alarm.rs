//! 活跃告警 REST 管理面（Q12 告警最小闭环，spec §4）。默认 JWT 保护。
//!
//! - `GET    /api/v1/alarms?level=&source=&ack=&q=&limit=` → `[AlarmItem]`（按 ts 倒序；
//!   无参 = 全量，向后兼容）
//! - `DELETE /api/v1/alarms?key=` → 手动清除（运维兜底）+ 发 Clear 事件（SSE 前端收敛）
//! - `POST   /api/v1/alarms/ack` → 确认（批量；幂等；ALM-T2/§3.3）
//!
//! 触发（fire）**无 REST 端点**——判定归脚本（T4 `ctx:fire_event`，spec §0）；
//! 审计 key 级不落 message 全文（防日志洪水，message 看 REST/SSE——spec §2）。

use crate::api::AppState;
use crate::db::alarms;
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;

/// `?key=<k>` 查询参数（DELETE）。
#[derive(Deserialize)]
pub struct KeyQuery {
    /// 告警键（脚本自定义，如 "dev1.temp_high"）。
    pub key: String,
}

/// `GET /api/v1/alarms` 过滤参数（ALM-T2，D4；全部可选 = 无参全量）。
#[derive(Deserialize)]
pub struct ListQuery {
    /// 级别多选（逗号分隔，取值 ∈ info|warn|error；非法值 → 400）。
    pub level: Option<String>,
    /// 来源实例 ID 精确匹配。
    pub source: Option<String>,
    /// 确认态过滤（"true"/"false"；缺省 = 全部）。
    pub ack: Option<String>,
    /// 关联设备过滤（精确匹配 `devid`；`none` = 只列无设备维度的告警）。
    #[serde(default)]
    pub devid: Option<String>,
    /// 对 key 与 message 做大小写不敏感子串匹配。
    pub q: Option<String>,
    /// 返回条数（默认 200，夹到 [1, 1000]；非数字 → 400）。
    pub limit: Option<String>,
}

/// `GET /api/v1/alarms` → 活跃清单（过滤后按 ts 倒序，空表 → `[]`）。
///
/// lux 故障 → 500；清单形状即 `db::alarms::AlarmItem`（前端面板同构）。
/// 非法 `level`/`limit` → 400（显式报错优于静默忽略，D4）。
pub async fn list(State(st): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    // D4：level 逗号分隔多选，逐项校验 ∈ 三值集合。
    let levels: Option<Vec<String>> = match normalize_levels(q.level.as_deref()) {
        Ok(l) => l,
        Err(m) => return err(StatusCode::BAD_REQUEST, &m),
    };
    let ack_filter: Option<bool> = match q.ack.as_deref() {
        None | Some("") => None,
        Some("true") => Some(true),
        Some("false") => Some(false),
        Some(other) => return err(StatusCode::BAD_REQUEST, &format!("invalid ack: {other}")),
    };
    let limit: Option<usize> = match q.limit.as_deref() {
        None | Some("") => None,
        Some(s) => match s.parse::<usize>() {
            Ok(n) => Some(n.clamp(1, alarms::ALARM_MAX_KEYS)),
            Err(_) => return err(StatusCode::BAD_REQUEST, &format!("invalid limit: {s}")),
        },
    };
    let needle = q.q.as_deref().map(|s| s.to_lowercase());

    match alarms::list(&st.lux).await {
        Ok(items) => {
            let mut out: Vec<_> = items
                .into_iter()
                .filter(|it| levels.as_ref().is_none_or(|ls| ls.contains(&it.level)))
                .filter(|it| q.source.as_deref().is_none_or(|s| it.source == s))
                .filter(|it| {
                    q.devid.as_deref().is_none_or(|want| match want {
                        // `devid=none` = 只列无设备维度的告警（内建系统告警）。
                        "none" => it.devid.is_none(),
                        other => it.devid.as_deref() == Some(other),
                    })
                })
                .filter(|it| ack_filter.is_none_or(|want| want == it.ack_by.is_some()))
                .filter(|it| {
                    needle.as_ref().is_none_or(|n| {
                        it.key.to_lowercase().contains(n) || it.message.to_lowercase().contains(n)
                    })
                })
                .collect();
            if let Some(lim) = limit {
                out.truncate(lim);
            }
            Json(out).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// 解析 level 查询：`None`/空 → `None`（不过滤）；逗号分隔逐项校验；
/// 非法值返回 `Err("invalid level: xxx")`（D4：显式 400）。
fn normalize_levels(raw: Option<&str>) -> Result<Option<Vec<String>>, String> {
    let Some(raw) = raw else { return Ok(None) };
    let parts: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if parts.is_empty() {
        return Ok(None);
    }
    for p in &parts {
        if !matches!(p.as_str(), "info" | "warn" | "error") {
            return Err(format!("invalid level: {p}"));
        }
    }
    Ok(Some(parts))
}

/// `DELETE /api/v1/alarms?key=` → 手动清除（幂等：不存在仍 200 ok，spec §1.2）。
///
/// 条目存在才发 Clear 事件（level/message 沿用条目、source 原值、ts 取当下——
/// 前端收敛视图只需"该 key 已无告警"，不是历史细节）；清除恒执行（坏记录无条目
/// 信息可发事件，但仍要能 HDEL 掉）。lux 故障 → 500。
pub async fn delete(
    State(st): State<AppState>,
    auth: Option<axum::Extension<crate::api::auth::AuthedUser>>,
    Query(q): Query<KeyQuery>,
) -> Response {
    // 复审 P2-3：走宿主域服务（HDEL→publish 统一序；无条目幂等静默不发帧）。
    match alarms::clear_with_event(&st.lux, &st.event_bus, &q.key, false, "").await {
        Ok(_existed) => {
            // 审计（照 routes_secret 形态）：key 级不落 message 全文。
            tracing::info!(
                "[alarm] clear key={} by={}（via {}）",
                q.key,
                auth.as_ref()
                    .map(|a| a.user_id.as_str())
                    .unwrap_or("accesskey"),
                auth.as_ref().map(|a| a.via).unwrap_or("accesskey")
            );
            Json(serde_json::json!({"status": "ok", "key": q.key})).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// `POST /api/v1/alarms/ack` body：`{keys:[...]}`（ALM-T2/§3.3）。
#[derive(Deserialize)]
pub struct AckBody {
    /// 待确认的告警键列表（非空；单条确认用长度 1）。
    pub keys: Vec<String>,
}

/// `POST /api/v1/alarms/ack` → 批量确认（幂等，ALM-T2/T3）。
///
/// - `acknowledged`：本次首次确认数；`unchanged`：已确认过（幂等命中）；`missing`：key 不在活跃清单。
/// - **仅首次确认发 `Ack` SSE 帧**（D5：重复 ack 不发帧防闪屏）；`missing` 不发帧。
/// - 确认人取 `AuthedUser`（`user_id` 或 accesskey）；审计 key 级不落 message。
/// - `keys` 空数组 → 400。
pub async fn ack(
    State(st): State<AppState>,
    auth: Option<axum::Extension<crate::api::auth::AuthedUser>>,
    Json(body): Json<AckBody>,
) -> Response {
    if body.keys.is_empty() {
        return err(StatusCode::BAD_REQUEST, "keys required");
    }
    let by = auth
        .as_ref()
        .map(|a| a.user_id.clone())
        .unwrap_or_else(|| "accesskey".to_string());
    let mut acknowledged = 0usize;
    let mut unchanged = 0usize;
    let mut missing = 0usize;
    for key in &body.keys {
        // 不存在的 key：不计时也不写孤儿 ack（ack 无对应告警无意义）。
        let Some(item) = (match alarms::get(&st.lux, key).await {
            Ok(it) => it,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        }) else {
            missing += 1;
            continue;
        };
        let ts = crate::event_bus::now_iso8601();
        match alarms::ack(&st.lux, key, &by, &ts).await {
            Ok(true) => {
                acknowledged += 1;
                tracing::info!(
                    "[alarm] ack key={key} by={by}（via {}）",
                    auth.as_ref().map(|a| a.via).unwrap_or("accesskey")
                );
                // 仅首次确认发 Ack 帧（含再不变化的执行器回执所需字段）。
                st.event_bus.publish(crate::event_bus::EventPayload::Alarm {
                    action: crate::event_bus::AlarmAction::Ack,
                    key: key.clone(),
                    level: item.level,
                    source: item.source,
                    devid: item.devid,
                    message: item.message,
                    first_ts: item.first_ts,
                    ack_by: Some(by.clone()),
                    ack_ts: Some(ts),
                    ts: crate::event_bus::now_iso8601(),
                });
            }
            Ok(false) => unchanged += 1,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        }
    }
    Json(serde_json::json!({
        "status": "ok",
        "acknowledged": acknowledged,
        "unchanged": unchanged,
        "missing": missing,
    }))
    .into_response()
}

// ---- 局部类型/工具（对标 routes_secret.rs） ----
type StatusCode = axum::http::StatusCode;
type Response = axum::response::Response;

fn err(code: StatusCode, msg: &str) -> Response {
    (code, msg.to_string()).into_response()
}
