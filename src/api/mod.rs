//! REST 管理 API（axum）。
//!
//! 端口默认 :8790。JWT 中间件 + 白名单（login/register/静态资源）+ X-Access-Key 直通。
//! 路由对标 Lite_IOT（见各 routes_*.rs）。

// REST 管理层为 rs-iot 内部实现（非库公开 API）。
// DTO/handler 的 missing_docs / missing_debug_implementations 以 expect 放行
//（若未来补全 doc/Debug，编译器会提示移除），pub(crate) 收紧留后续治理。
#![expect(missing_docs, missing_debug_implementations)]

use crate::plugin::instance::InstanceManager;
use axum::response::IntoResponse;
use lux::EmbeddedClient;
use std::sync::Arc;

pub mod auth;
#[cfg(feature = "lua-http")]
pub(crate) mod catalog_policy;
/// 市场/catalog URL 形态校验：纯函数，裁剪档（`PUT /config`）也要用。
pub(crate) mod catalog_url;
pub mod routes_alarm;
pub mod routes_command;
pub mod routes_device;
pub mod routes_devreg;
pub mod routes_discovery;
pub mod routes_events;
pub mod routes_group;
pub mod routes_history;
pub mod routes_inst;
pub mod routes_integration;
pub mod routes_logs;
pub mod routes_lua;
#[cfg(feature = "lua")]
pub mod routes_lua_packages;
pub mod routes_meta;
pub mod routes_metrics;
pub mod routes_model;
pub mod routes_rtdata;
pub mod routes_rtdata_subscribe;
pub mod routes_secret;
pub mod routes_stat;
pub mod routes_sync;
pub mod routes_sys;
pub mod routes_tag;
pub mod routes_trace;
pub mod routes_user;

/// axum 共享状态。
///
/// 与 `HostContext` 有 5 个同源字段（`lux`/`rtdata_lux`/`hwid`/`metrics`/`trace_registry`）与同一个
/// `EventBus`（此处名 `event_bus`）——两处由 `lib.rs` 分别装配。合并/抽 `CoreServices`
/// 需先收窄 `HostContext`（107 处测试构造点），登记为技术债，见
/// `docs/designs/2026-11-01-layering-coupling-review.md` §5。
#[derive(Clone)]
pub struct AppState {
    pub lux: EmbeddedClient,
    /// rtdata 专用 lux 客户端（独立 Memory + Ephemeral runtime，不持久化）。
    pub rtdata_lux: EmbeddedClient,
    pub mgr: Arc<InstanceManager>,
    pub hwid: crate::types::Hwid,
    pub jwt_secret: String,
    pub version: &'static str,
    pub metrics: std::sync::Arc<crate::process_metrics::ProcessMetrics>,
    /// 报文 trace 开关注册表（REST 端点激活/查询/关闭）。
    pub trace_registry: crate::io_trace::TraceRegistry,
    /// 日志 ring buffer（GET /api/v1/logs/recent 读）。
    pub log_ringbuffer: std::sync::Arc<crate::log_ringbuffer::LogRingBuffer>,
    /// SSE 事件总线（GET /api/v1/events 订阅；与 HostContext/TraceRegistry 共享同一 bus）。
    pub event_bus: crate::event_bus::EventBus,
    /// 应用配置句柄（可热替换：`PUT /api/v1/config` 写回成功后 GET /config 立即可见）。
    pub config: crate::config::SharedConfig,
    /// 启动时 `--config` 指定的配置文件路径；`None` 表示无配置文件（写回不可用）。
    pub config_path: Option<std::path::PathBuf>,
    /// 历史引擎旁路计数（Phase 3 前置可见性）：None = 引擎未运行
    /// （disabled/init_failed），/metrics 据此省略 history family。
    /// `rows.rs` 无条件编译（P6），本字段随之一致无条件编译。
    pub history_stats: Option<Arc<crate::history::rows::HistoryStats>>,
    /// 历史引擎运行态（init 后不变）："ok" / "disabled" / "init_failed"；
    /// feature off 构建恒 "disabled"（feature 布尔在 handler 内 `cfg!` 求值，
    /// 不进 AppState）。
    pub history_engine_state: std::sync::Arc<str>,
    /// 历史读句柄（Phase 2 P1 无条件编译）：None = 读路径不可用，/api/v1/history
    /// 据 503 矩阵按 `history_engine_state` 映射 reason。`HistoryReader` trait
    /// 无条件编译（`history/mod.rs`），本字段零 cfg 散布；feature off 构建
    /// 恒 None。
    pub history_reader: Option<std::sync::Arc<dyn crate::history::HistoryReader>>,
    /// 历史治理观测句柄（Phase 3 P4 无条件编译）：None = 引擎未运行
    /// （disabled/init_failed/feature off），/metrics 与 /sysstatus 的治理
    /// family 据此省略。`HistoryTelemetry` trait 无条件编译
    /// （`history/mod.rs`），本字段零 cfg 散布；feature off 构建恒 None。
    pub history_telemetry: Option<std::sync::Arc<dyn crate::history::HistoryTelemetry>>,
    /// 实时数据订阅 watcher（订阅升级 Phase 2，P7/P9）：ksub 模式下消费
    /// `ksubscribe("rtdata:*")` 维护 per-devid 版本表；poll 模式常驻构造但不
    /// 启动消费循环（零开销承诺，P8）。无条件编译（T5 将接 subscribe producer
    /// 消费本服务做精准 HGETALL）。
    pub rtdata_watch: Arc<crate::rtdata_watch::RtdataWatchService>,
}

impl AppState {
    /// 当前生效配置快照（读锁只取 Arc，零拷贝）。
    #[must_use]
    pub fn config(&self) -> std::sync::Arc<crate::config::AppConfig> {
        crate::config::load(&self.config)
    }

    /// 热替换生效配置（配置写回成功后调用）。
    pub fn replace_config(&self, cfg: crate::config::AppConfig) {
        crate::config::store(&self.config, cfg);
    }
}

/// 白名单路径（无需 JWT）。
pub const PUBLIC_PATHS: &[&str] = &["/api/v1/user/login", "/api/v1/user/register", "/metrics"];

pub fn is_public(path: &str) -> bool {
    PUBLIC_PATHS.contains(&path)
}

/// 统一 JSON 错误响应：`{"error":{"code","message",...extra}}`。
///
/// 同步端点与只读闸共用（契约见 `docs/decisions/2026-12-22-device-model-platform-sync.md`）。
pub(crate) fn error_json(
    status: axum::http::StatusCode,
    code: &str,
    message: impl Into<String>,
    extra: serde_json::Value,
) -> axum::response::Response {
    let mut error = serde_json::json!({
        "code": code,
        "message": message.into(),
    });
    if let (Some(dst), Some(src)) = (error.as_object_mut(), extra.as_object()) {
        for (key, value) in src {
            dst.insert(key.clone(), value.clone());
        }
    }
    (status, axum::Json(serde_json::json!({"error": error}))).into_response()
}

/// 通用 500 错误信封。
pub(crate) fn internal_error_json(message: impl Into<String>) -> axum::response::Response {
    error_json(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        message,
        serde_json::json!({}),
    )
}

/// 模型/设备校验错误 → 400 `validation_failed` 统一信封（字段明细平铺在 error 内）。
pub(crate) fn model_error_json(error: &crate::error::ModelError) -> axum::response::Response {
    use crate::error::ModelError;
    let details = match error {
        ModelError::InvalidId { what, value } => {
            serde_json::json!({"field": what, "value": value})
        }
        ModelError::DuplicateTag { model, tag } => {
            serde_json::json!({"model_id": model, "tag": tag})
        }
        ModelError::UndeclaredParam { model, tag, param } => {
            serde_json::json!({"model_id": model, "tag": tag, "param": param})
        }
        ModelError::BadAddr { model, tag, reason } => {
            serde_json::json!({"model_id": model, "tag": tag, "reason": reason})
        }
        ModelError::ModelNotFound { devid, model } => {
            serde_json::json!({"devid": devid, "model_id": model})
        }
        ModelError::MissingDeviceParam { devid, param } => {
            serde_json::json!({"devid": devid, "param": param})
        }
        ModelError::UnknownTagOverride { devid, tag } => {
            serde_json::json!({"devid": devid, "tag": tag})
        }
        ModelError::BadExtraKey { model, tag, key } => {
            serde_json::json!({"model_id": model, "tag": tag, "key": key})
        }
        ModelError::InvalidProvenance { model, reason } => {
            serde_json::json!({"model_id": model, "reason": reason})
        }
        ModelError::BadSemantic { model, tag, value } => {
            serde_json::json!({"model_id": model, "tag": tag, "value": value})
        }
        ModelError::InvalidPlatformField {
            model,
            field,
            reason,
        } => {
            serde_json::json!({"model_id": model, "field": field, "reason": reason})
        }
        ModelError::UndeclaredParamSpec { model, param } => {
            serde_json::json!({"model_id": model, "param": param})
        }
    };
    error_json(
        axum::http::StatusCode::BAD_REQUEST,
        "validation_failed",
        error.to_string(),
        details,
    )
}

/// 库错误 → 统一信封：模型/设备校验用 400，其余按 500 `internal_error`。
pub(crate) fn rsiot_error_json(error: crate::error::RsIotError) -> axum::response::Response {
    match error {
        crate::error::RsIotError::Model(model) => model_error_json(&model),
        other => internal_error_json(other.to_string()),
    }
}

// ---------- 历史治理快照 helper（供 routes_metrics/routes_sys 复用） ----------

/// 采集历史引擎统计快照（§9）；JoinErr（阻塞任务 panic/取消）→ `Default`
/// 防御降级。telemetry None 分支在调用方 `history_stats` Some 前置下理论
/// 不可达（lib.rs 与引擎 ok 成对注入）。
pub(crate) async fn history_telemetry_snapshot(
    st: &AppState,
) -> routes_metrics::render::TelemetrySnapshot {
    match st.history_telemetry.clone() {
        Some(t) => tokio::task::spawn_blocking(move || routes_metrics::render::TelemetrySnapshot {
            engine_stats: Some(t.stats()),
        })
        .await
        .unwrap_or_default(),
        None => routes_metrics::render::TelemetrySnapshot::default(),
    }
}

// ---------- lux Hash 读写 helper（审计 B4 下沉 db 层） ----------
// str_from_value/hgetall/hget 原定义于此——model::migrate 与 lua_north::compat
// 曾为此反向 use crate::api（全仓仅有的 2 个循环依赖环根因）。api/routes 内
// 继续经 re-export 使用 hgetall（pub(crate)：编译期阻止 api 之外新增消费点）；
// hget 的 api 侧消费点已随 db::users 收拢归零，不再 re-export。
pub(crate) use crate::db::hgetall;

pub fn build_router(state: AppState) -> axum::Router {
    use axum::routing::{delete, get, post, put};
    let app = axum::Router::new()
        // Prometheus 抓取端点（免 JWT，机器出口；spec §3）
        .route("/metrics", get(routes_metrics::metrics))
        // secret 管理（阶段 B Q4/D6：lux secrets 表写入/掩码读/删除；默认 JWT
        // 保护，list 绝不回显明文、审计 ref 级不落值；脚本侧读取是 T5）
        .route("/api/v1/secret/set", post(routes_secret::set))
        .route("/api/v1/secret/list", get(routes_secret::list))
        .route("/api/v1/secret", delete(routes_secret::delete))
        // 活跃告警查询/清除（Q12 告警最小闭环，spec §4：默认 JWT 保护；clear 发
        // Clear 事件让 SSE 前端收敛；触发面是脚本 ctx:fire_event——T4，无 REST 端点）
        .route(
            "/api/v1/alarms",
            get(routes_alarm::list).delete(routes_alarm::delete),
        )
        // 告警确认（ALM-T2/§3.3：批量、幂等、仅首次发 Ack 帧）
        .route("/api/v1/alarms/ack", post(routes_alarm::ack))
        // 系统信息与插件实例
        .route("/api/v1/sysinfo", get(routes_sys::sysinfo))
        .route("/api/v1/sysstatus", get(routes_sys::sysstatus))
        .route(
            "/api/v1/config",
            get(routes_sys::config).put(routes_sys::put_config),
        )
        .route("/api/v1/plugins", get(routes_sys::plugins))
        .route("/api/v1/inststatus", get(routes_sys::inststatus))
        .route("/api/v1/startinst", post(routes_sys::startinst))
        .route("/api/v1/stopinst", post(routes_sys::stopinst))
        // instance CRUD
        .route("/api/v1/insts", get(routes_inst::list))
        .route("/api/v1/inst/roster", get(routes_inst::roster))
        .route("/api/v1/inst/get", get(routes_inst::get))
        .route("/api/v1/inst/set", post(routes_inst::set))
        .route("/api/v1/inst/delete", post(routes_inst::delete))
        .route("/api/v1/purge", post(routes_inst::purge))
        .route("/api/v1/inst/stats", get(routes_stat::stats))
        // 外部集成注册表（V2B-11；控制面编排壳层，非数据面插件）
        .route("/api/v1/integrations", get(routes_integration::list))
        .route("/api/v1/integrations/{id}", get(routes_integration::detail))
        .route(
            "/api/v1/integrations/{id}/config",
            put(routes_integration::put_config),
        )
        .route(
            "/api/v1/integrations/{id}/actions/{action}",
            post(routes_integration::action),
        )
        .route(
            "/api/v1/integrations/{id}/logs",
            get(routes_integration::logs),
        )
        .route(
            "/api/v1/integrations/{id}/view/{panel}",
            get(routes_integration::view),
        )
        // device CRUD
        .route("/api/v1/tags", get(routes_tag::list))
        .route("/api/v1/tags/legacy-export", get(routes_tag::legacy_export))
        .route("/api/v1/tag/set", post(routes_tag::set))
        .route("/api/v1/tag/batch", post(routes_tag::batch))
        .route("/api/v1/tag/delete", post(routes_tag::delete))
        // 历史时序读（Phase 2：单 series raw/降采样查询；默认 JWT 保护，
        // 503/400 矩阵见 routes_history）
        .route("/api/v1/history", get(routes_history::history))
        // BI 大屏端点（P1）：整窗统计 + 多 series 批量（routes_history 尾段）。
        // hmi-studio 的 screens/symbols/versioning 由 routes_meta 系承载（P0/W2），
        // history/batch 亦由 routes_history 承载——勿再注册同名路径（axum 重复 panic）。
        .route("/api/v1/history/stats", get(routes_history::history_stats))
        .route("/api/v1/history/batch", post(routes_history::history_batch))
        // 设备模型注册表（M-1；devreg 为过渡路径，M-2 接管 /api/v1/devices 系）
        .route("/api/v1/devmodels", get(routes_model::list))
        .route("/api/v1/devmodel/set", post(routes_model::set))
        .route("/api/v1/devmodel/update", post(routes_model::update))
        .route("/api/v1/devmodel/clone", post(routes_model::clone))
        .route(
            "/api/v1/devmodel/{model_id}/export",
            get(routes_model::export),
        )
        .route("/api/v1/devmodel/delete", post(routes_model::delete))
        // 设备模型平台同步（P1；只增不改 + 只读闸；契约见 docs/decisions/2026-12-22-device-model-platform-sync.md）
        .route("/api/v1/sync/apply", post(routes_sync::apply))
        .route("/api/v1/sync/adopt", post(routes_sync::adopt))
        .route("/api/v1/sync/detach", post(routes_sync::detach))
        .route("/api/v1/sync/retire", post(routes_sync::retire))
        .route("/api/v1/sync/status", get(routes_sync::status))
        .route("/api/v1/devreg", get(routes_devreg::list))
        .route("/api/v1/devreg/set", post(routes_devreg::set))
        .route("/api/v1/devreg/batch", post(routes_devreg::batch))
        .route("/api/v1/devreg/delete", post(routes_devreg::delete))
        .route("/api/v1/devreg/retarget", post(routes_devreg::retarget))
        .route(
            "/api/v1/migrate/inline-devices",
            post(routes_devreg::migrate_inline),
        )
        // 发现队列（M-4 T2；发现是建模工作流的入口，D-M3）
        .route("/api/v1/discoveries", get(routes_discovery::list))
        .route("/api/v1/discovery/clear", post(routes_discovery::clear))
        .route("/api/v1/discovery/adopt", post(routes_discovery::adopt))
        .route("/api/v1/devices", get(routes_device::list))
        .route("/api/v1/device/get", get(routes_device::get))
        .route("/api/v1/device/set", post(routes_device::set))
        .route("/api/v1/device/delete", post(routes_device::delete))
        // user
        .route("/api/v1/users", get(routes_user::list))
        .route("/api/v1/user/get", get(routes_user::get))
        .route("/api/v1/user/set", post(routes_user::set))
        .route("/api/v1/user/delete", post(routes_user::delete))
        .route("/api/v1/user/verify", post(routes_user::verify))
        .route("/api/v1/user/changepass", post(routes_user::changepass))
        .route("/api/v1/user/checktoken", get(routes_user::checktoken))
        .route("/api/v1/user/login", post(routes_user::login))
        .route("/api/v1/user/session", post(routes_user::session))
        .route("/api/v1/user/logout", post(routes_user::logout))
        // group + accesskey
        .route("/api/v1/usergroups", get(routes_group::list))
        .route("/api/v1/usergroup/add", post(routes_group::add))
        .route("/api/v1/usergroup/remove", post(routes_group::remove))
        .route("/api/v1/accesskey/set", post(routes_group::set_accesskey))
        // Lua 实例重载/脚本（spec §13，默认 JWT 保护；实例指标走 /api/v1/inst/stats）
        // /lua/reload 的 handler 依赖 lua_core::reload（T10 移入）→ lua 门控，
        // 注册移下方 cfg 块；scripts/save 等纯 fs 端点不门控。
        // Lua 脚本列表/回读（脚本编辑器 + MCP；?kind=lib → 共享库视图，T10/Q13）
        .route("/api/v1/lua/scripts", get(routes_lua::list_scripts))
        // Lua 脚本写入（AI 写脚本入口：MCP save_script 工具 / 浮动面板；路径白名单
        // scripts/<name>；?kind=lib → scripts/_lib/<org>/<name>.lua，T10）
        .route("/api/v1/lua/script/save", post(routes_lua::save_script))
        // Lua 脚本回读 / 版本管理（前端脚本编辑器：读内容 / 列历史版本 / 回滚）
        .route("/api/v1/lua/script", get(routes_lua::get_script))
        .route(
            "/api/v1/lua/script/versions",
            get(routes_lua::list_versions),
        )
        .route(
            "/api/v1/lua/script/rollback",
            post(routes_lua::rollback_script),
        )
        // 命令下发（写命令经 CtlRegistry 路由到实例 cmd_rx；默认 JWT 保护）
        .route("/api/v1/command/send", post(routes_command::send))
        // 报文 trace 开关（per-instance 运行时激活/查询/关闭；默认 JWT 保护）
        .route(
            "/api/v1/inst/trace",
            get(routes_trace::list)
                .post(routes_trace::start)
                .delete(routes_trace::stop),
        )
        // agent-hmi 画面/主题文档存储（W2 集成：纯存储无 schema 校验，边界与
        // 契约见 routes_meta.rs / rest-api.md §4.19；默认 JWT 保护）+ 版本管理
        // 三端点（P0，design 2026-10-30-screen-versioning：versions 列表/单版
        // 取回/rollback；PUT 支持 ?if_version= 乐观锁）
        .route("/api/v1/screens", get(routes_meta::screens_list))
        .route(
            "/api/v1/screens/{id}",
            get(routes_meta::screens_get)
                .put(routes_meta::screens_put)
                .delete(routes_meta::screens_delete),
        )
        .route(
            "/api/v1/screens/{id}/versions",
            get(routes_meta::screens_versions),
        )
        .route(
            "/api/v1/screens/{id}/versions/{seq}",
            get(routes_meta::screens_version_get),
        )
        .route(
            "/api/v1/screens/{id}/rollback",
            post(routes_meta::screens_rollback),
        )
        .route("/api/v1/themes", get(routes_meta::themes_list))
        .route(
            "/api/v1/themes/{id}",
            get(routes_meta::themes_get)
                .put(routes_meta::themes_put)
                .delete(routes_meta::themes_delete),
        )
        .route(
            "/api/v1/themes/{id}/versions",
            get(routes_meta::themes_versions),
        )
        .route(
            "/api/v1/themes/{id}/versions/{seq}",
            get(routes_meta::themes_version_get),
        )
        .route(
            "/api/v1/themes/{id}/rollback",
            post(routes_meta::themes_rollback),
        )
        // 第三资源族 symbols（P3a reg-combin，2026-10-31：站点自建组合图元，
        // 四端点——versions 浏览/rollback v1 裁剪，PUT/DELETE 版本机制免费继承）
        .route("/api/v1/symbols", get(routes_meta::symbols_list))
        // 3D 场景（2026-11-26）：独立资源族，cap 1 MiB（见 routes_meta::MAX_SCENE_DOC_BYTES）
        .route("/api/v1/scenes", get(routes_meta::scenes_list))
        .route(
            "/api/v1/scenes/{id}",
            get(routes_meta::scenes_get)
                .put(routes_meta::scenes_put)
                .delete(routes_meta::scenes_delete),
        )
        .route(
            "/api/v1/scenes/{id}/versions",
            get(routes_meta::scenes_versions),
        )
        .route(
            "/api/v1/scenes/{id}/versions/{seq}",
            get(routes_meta::scenes_version_get),
        )
        .route(
            "/api/v1/scenes/{id}/rollback",
            post(routes_meta::scenes_rollback),
        )
        .route(
            "/api/v1/symbols/{id}",
            get(routes_meta::symbols_get)
                .put(routes_meta::symbols_put)
                .delete(routes_meta::symbols_delete),
        )
        // 实时数据查询
        .route("/api/v1/rtdatas", get(routes_rtdata::rtdatas))
        // 总览/设备宫格摘要（V2B-16：每设备点数/last_ts/在线启发/关键值）
        .route("/api/v1/rtdata/summary", get(routes_rtdata::summary))
        // 实时数据订阅（OPC UA 式：snapshot 全量 + 周期 datachange；
        // 设计 docs/designs/2026-08-23-rtdata-subscribe-plan.md）
        .route(
            "/api/v1/rtdatas/subscribe",
            get(routes_rtdata_subscribe::subscribe),
        )
        // 日志 ring buffer 快照(最近 N 条结构化日志;默认 JWT 保护)
        .route("/api/v1/logs/recent", get(routes_logs::recent))
        // 历史日志文件 tail（M3：远程 Agent 诊断早于 ring buffer 的问题；JWT 保护）
        .route("/api/v1/logs/file", get(routes_logs::file_tail))
        // SSE 实时推送(日志/报文/实例状态;默认 JWT 保护,走 cookie)
        .route("/api/v1/events", get(routes_events::events));

    // Lua stdlib 清单/同步（设计 §3.5/§3.6 D1）：handler 依赖 lua_core → lua 门控；
    // sync 另需 reqwest → lua-http 门控。裁剪 feature 时端点随编译缺席（handler 同名
    // cfg 门控，路由注册须对应缺席，否则链不到 handler）。/lua/reload 同理（T10：
    // 核心移 lua_core::reload 后 handler 依赖 lua_core）。
    #[cfg(feature = "lua")]
    let app = app
        .route("/api/v1/lua/reload", post(routes_lua::reload))
        .route("/api/v1/lua/stdlib", get(routes_lua::stdlib_list))
        .route(
            "/api/v1/lua/script/validate",
            // 放宽提取器 body 上限，让 handler 的 2 MiB 源码上限先给出统一
            // 413 `payload_too_large` 信封（默认 2 MiB 会在提取器层返回纯文本 413）。
            post(routes_lua::validate_script)
                .layer(axum::extract::DefaultBodyLimit::max(20 * 1024 * 1024)),
        )
        .route(
            "/api/v1/lua/capabilities",
            get(routes_lua_packages::capabilities),
        )
        .route("/api/v1/lua/packages", get(routes_lua_packages::list))
        .route(
            "/api/v1/lua/packages/import",
            post(routes_lua_packages::import)
                .layer(axum::extract::DefaultBodyLimit::max(20 * 1024 * 1024)),
        )
        .route("/api/v1/lua/packages/pack", post(routes_lua_packages::pack))
        .route(
            "/api/v1/lua/packages/{install_name}",
            get(routes_lua_packages::detail),
        )
        .route(
            "/api/v1/lua/packages/{install_name}/rollback",
            post(routes_lua_packages::rollback),
        )
        .route(
            "/api/v1/lua/packages/{install_name}/detach",
            post(routes_lua_packages::detach),
        )
        .route(
            "/api/v1/lua/packages/{install_name}/clone",
            post(routes_lua_packages::clone_package),
        )
        .route(
            "/api/v1/lua/packages/{install_name}/remove",
            post(routes_lua_packages::remove),
        );
    #[cfg(feature = "lua-http")]
    let app = app
        // 设备模型平台**主动拉取**（V2G-G7 方案 A；出站走 lua-http 的 reqwest）
        .route("/api/v1/devmodel/catalog", get(routes_sync::catalog))
        .route("/api/v1/devmodel/pull", post(routes_sync::pull))
        .route("/api/v1/lua/stdlib/sync", post(routes_lua::stdlib_sync))
        .route("/api/v1/lua/packages/sync", post(routes_lua_packages::sync))
        .route(
            "/api/v1/lua/packages/catalog",
            get(routes_lua_packages::catalog),
        );
    #[cfg(not(feature = "lua-http"))]
    let app = app;

    app.layer(axum::middleware::from_fn_with_state(
        state.clone(),
        auth::auth_middleware,
    ))
    .layer(tower_http::trace::TraceLayer::new_for_http())
    .with_state(state)
}
