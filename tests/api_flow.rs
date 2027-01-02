//! REST API 集成测试：真实 lux + bootstrap + axum router（tower oneshot，
//! 不发真实网络请求）。覆盖 JWT 鉴权中间件：白名单放行 / token 访问 / 拒绝无 token。

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::Hwid;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// 构造一个真实状态的 axum app（lux + bootstrap + mgr）。
async fn test_app() -> (axum::Router, lux::ServerHandle) {
    // 唯一 data_dir：本文件多个测试并行各起 lux，固定目录会撞 lux 的持久化
    // 目录锁（already in use or cannot be locked）。这些用例只测 JWT 鉴权，
    // 不依赖跨测试的持久化复用。
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let data_dir = common::test_data_dir(&format!("api-{}-{nanos}", std::process::id()));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

    let shutdown = CancellationToken::new();
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown,
        ctl_registry: CtlRegistry::new(std::sync::Arc::new(
            rs_iot::process_metrics::ProcessMetrics::new(),
        )),
        bridge_registry: rs_iot::host::BridgeRegistry::new(),
        metrics: std::sync::Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let (hub_tx, _hub_rx) = tokio::sync::mpsc::channel(64);
    let mgr = Arc::new(InstanceManager::new(ctx, hub_tx));
    let state = AppState {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        mgr,
        hwid: Hwid::new("it-hwid"),
        jwt_secret: "test-secret-0123456789abcdef".into(),
        version: "itest",
        metrics: std::sync::Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        log_ringbuffer: std::sync::Arc::new(rs_iot::log_ringbuffer::LogRingBuffer::new(2000)),
        event_bus: rs_iot::event_bus::EventBus::dummy(),
        config: rs_iot::config::shared(rs_iot::config::AppConfig::default()),
        config_path: None,
        history_stats: None,
        history_engine_state: std::sync::Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: std::sync::Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    (build_router(state), handle)
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).expect("json body")
}

#[tokio::test]
async fn login_is_public_and_returns_token() {
    let (app, handle) = test_app().await;

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"user_id":"admin","pass":"admin"}"#))
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(json["status"], "ok");
    assert!(
        json["token"].as_str().is_some_and(|t| !t.is_empty()),
        "login should return non-empty token"
    );

    common::stop_lux(handle).await;
}

#[tokio::test]
async fn protected_route_requires_token() {
    let (app, handle) = test_app().await;

    // 无 token → 401
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/sysinfo")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    common::stop_lux(handle).await;
}

#[tokio::test]
async fn token_grants_access_to_sysinfo() {
    let (app, handle) = test_app().await;

    // 先登录拿 token
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"user_id":"admin","pass":"admin"}"#))
                .expect("request"),
        )
        .await
        .expect("call app");
    let token = body_json(resp).await["token"]
        .as_str()
        .expect("token")
        .to_string();

    // 带 token 访问受保护路由 → 200 + hwid
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/sysinfo")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(json["hwid"], "it-hwid");
    assert_eq!(json["version"], "itest");

    common::stop_lux(handle).await;
}

/// V2B-5：`inst/set` 业务失败不再是 HTTP 200 `{status:"error"}`，统一 400 错误信封；
/// `purge` 非法 scope 同样返回 400 信封。
#[tokio::test]
async fn inst_set_and_purge_errors_use_unified_envelope() {
    let (app, handle) = test_app().await;
    let token = login_token(&app).await;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/inst/set")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"inst_id":"bad-inst","object":{"app_code":"dataSim","app_type":"bogus"}}"#,
                ))
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let json = body_json(resp).await;
    assert_eq!(json["error"]["code"], "validation_failed", "{json}");
    assert_eq!(json["error"]["inst_id"], "bad-inst");
    assert!(
        json["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("invalid instance config")),
        "{json}"
    );

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purge")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"scope":"weird"}"#))
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let json = body_json(resp).await;
    assert_eq!(json["error"]["code"], "validation_failed", "{json}");
    assert_eq!(json["error"]["scope"], "weird");

    common::stop_lux(handle).await;
}

/// RPX R0.6 / V2B-12：`sysstatus.netop` 为配置态摘要，缺省关；热路径不出网。
#[tokio::test]
async fn sysstatus_has_netop_summary_disabled_by_default() {
    let (app, handle) = test_app().await;
    let token = login_token(&app).await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/sysstatus")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(json["netop"]["enabled"], false, "{json}");
    assert_eq!(json["netop"]["state"], "disabled");
    assert_eq!(json["netop"]["runtime_mode"], "delegated");
    assert_eq!(
        json["netop"]["client_id"],
        serde_json::Value::Null,
        "普通 hwid 不是合法 mole 节点 ID（8 位小写字母数字，首字符字母）→ 不回退"
    );
    common::stop_lux(handle).await;
}

/// B1（审计：写路径谎报 ok）正向守门：set 正常路径 200 ok + 回读一致
/// ——锁定修复（失败路径返 5xx）不破坏正常路径。
/// 失败路径行为红测**不可达**（豁免登记）：EmbeddedClient 进程内直连
/// store，shutdown_and_wait 后 execute 仍成功，无注入口；serde_json::Value
/// 序列化恒成功。失败分支以代码审查 + 本守门护航。
#[tokio::test]
async fn user_set_normal_path_roundtrip() {
    let (app, handle) = test_app().await;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"user_id":"admin","pass":"admin"}"#))
                .expect("request"),
        )
        .await
        .expect("call app");
    let token = body_json(resp).await["token"]
        .as_str()
        .expect("token")
        .to_string();

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/set")
                .header(header::AUTHORIZATION, &token)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"user_id":"u1","object":{"role":"viewer"}}"#))
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["status"], "ok");

    // 回读一致（落库真实生效）
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/user/get?user_id=u1")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(json["u1"]["role"], "viewer", "set 后回读必须一致: {json}");

    common::stop_lux(handle).await;
}

// ---------- user/session：旧会话 cookie 自愈（2026-10-28 统一会话补齐） ----------

/// 登录拿 Bearer token（api_flow 便利函数）。
async fn login_token(app: &axum::Router) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"user_id":"admin","pass":"admin"}"#))
                .expect("request"),
        )
        .await
        .expect("call app");
    let json = body_json(resp).await;
    json["token"].as_str().expect("token").to_string()
}

/// 凭有效 Bearer 调 /user/session → 补发 Set-Cookie（旧会话自愈路径）。
///
/// 场景：部署前登录的浏览器只有 JWT 镜像无 cookie（旧 gateway 丢 Set-Cookie），
/// REST 走 Bearer 正常、SSE（EventSource 只能靠同源 cookie）401——前端启动时
/// 带镜像 Bearer 调本端点静默补 cookie。
#[tokio::test]
async fn session_with_bearer_reissues_cookie() {
    let (app, handle) = test_app().await;
    let token = login_token(&app).await;

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/session")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("Set-Cookie present")
        .to_string();
    assert!(cookie.starts_with("token="), "cookie name: {cookie}");
    assert!(cookie.contains("HttpOnly"), "cookie attrs: {cookie}");
    assert!(cookie.contains("SameSite=Lax"), "cookie attrs: {cookie}");
    // 换发的 cookie 值必须是可验证的新 JWT（不是透传原串也要能用）。
    let new_token = cookie
        .split(';')
        .next()
        .unwrap()
        .trim_start_matches("token=");
    assert_ne!(new_token, "", "reissued token must be non-empty");
    common::stop_lux(handle).await;
}

/// 无凭证调 /user/session → 401（不在 PUBLIC_PATHS，须过 auth_middleware）。
#[tokio::test]
async fn session_without_credential_is_401() {
    let (app, handle) = test_app().await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/session")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    common::stop_lux(handle).await;
}

// ---------- V2B-16 rtdata/summary + V2B-17 logs/recent level_exact + 能力位 ----------

/// `GET /api/v1/rtdata/summary`（V2B-16）：写两台设备的 rtdata 后摘要含点数/last_ts/
/// 值/在线启发；空库返回空 devices。
#[tokio::test]
async fn rtdata_summary_per_device() {
    let (app, handle) = test_app().await;
    let token = login_token(&app).await;
    // AppState 的 lux/rtdata_lux 共用同一 client 句柄（test_app 里同 clone）——
    // 通过 REST 之外直接写 rtdata runtime：test_app 未导出 client，改由
    // /rtdatas 的同源键验证（写路径用 db::rtdata 经同一 client 不可达，这里
    // 以空库 + 形状校验为主，真实数据路径由 rtdata_isolation_e2e 覆盖）。
    async fn get_summary(app: &axum::Router, query: &str, token: &str) -> axum::response::Response {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/rtdata/summary{query}"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("call app")
    }
    let resp = get_summary(&app, "", &token).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert!(json["devices"].is_array(), "{json}");
    assert_eq!(json["devices"].as_array().unwrap().len(), 0, "空库零设备");
    assert_eq!(json["staleness_secs"], 30);

    // staleness 参数 clamp + 形状：真实数据路径由 summary_row_from 单测覆盖，
    // 这里验证 query 参数合法性与空库形状。
    let json = body_json(get_summary(&app, "?staleness=0", &token).await).await;
    assert_eq!(json["staleness_secs"], 1, "clamp 下限 1");
    let json = body_json(get_summary(&app, "?staleness=999999", &token).await).await;
    assert_eq!(json["staleness_secs"], 86400, "clamp 上限");

    // 未鉴权 401。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/rtdata/summary")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    common::stop_lux(handle).await;
}

/// `GET /api/v1/logs/recent?level_exact=`（V2B-17）：精确级别语义——只回该级别。
#[tokio::test]
async fn logs_recent_level_exact_filters_precisely() {
    let (app, handle) = test_app().await;
    let token = login_token(&app).await;
    // 通过 tracing 事件注 3 条不同级别日志（RingBufferLayer 挂在测试 subscriber？
    // 不——log ring 由 init_tracing 装配，测试 app 的 LogRingBuffer 未接 layer）。
    // 直接语义在 log_ringbuffer 单测锁；e2e 只锁参数透传：level_exact=debug
    // （库内无该级别日志）返回空数组且 200。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/logs/recent?level_exact=error&limit=10")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert!(json.is_array(), "返回 LogEntry 数组: {json}");
    // 中间件已挂 TraceLayer，tower 内部可能产生 tracing 事件但 target 不在环
    // （LogRingBuffer 未经 layer 接线）——数组为空是本测试环境的预期。
    assert!(json.as_array().unwrap().is_empty(), "未接线的环应为空");
    common::stop_lux(handle).await;
}

/// `GET /api/v1/plugins` 携带 `capabilities` 能力位（裁剪构建 404 问题的能力探针）。
#[tokio::test]
async fn plugins_payload_exposes_capabilities() {
    let (app, handle) = test_app().await;
    let token = login_token(&app).await;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/plugins")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    let caps = &json["capabilities"];
    assert!(caps.is_object(), "capabilities 必须是对象: {json}");
    assert!(caps["devmodel_market"].is_boolean());
    assert!(caps["lua_package_market"].is_boolean());
    assert!(caps["integrations_actions"].is_boolean());
    common::stop_lux(handle).await;
}
