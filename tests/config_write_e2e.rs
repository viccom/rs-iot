//! `PUT /api/v1/config`：白名单子集写回 + 持久化 + 热替换（rsiot.config 写回闭环）。

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::config::AppConfig;
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::Hwid;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

async fn test_app(config_path: Option<std::path::PathBuf>) -> (axum::Router, lux::ServerHandle) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let data_dir = common::test_data_dir(&format!("cfg-{}-{nanos}", std::process::id()));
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
    let cfg = AppConfig {
        jwt_secret: "it-secret-0123456789abcdef012345".to_owned(),
        ..AppConfig::default()
    };
    let state = AppState {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        mgr,
        hwid: Hwid::new("it-hwid"),
        jwt_secret: cfg.jwt_secret.clone(),
        version: "itest",
        metrics: std::sync::Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        log_ringbuffer: std::sync::Arc::new(rs_iot::log_ringbuffer::LogRingBuffer::new(2000)),
        event_bus: rs_iot::event_bus::EventBus::dummy(),
        config: rs_iot::config::shared(cfg),
        config_path,
        history_stats: None,
        history_engine_state: std::sync::Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: std::sync::Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    (build_router(state), handle)
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("read body");
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    serde_json::from_str(&body_text(resp).await).expect("json body")
}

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
        .expect("login");
    assert_eq!(resp.status(), StatusCode::OK);
    body_json(resp).await["token"]
        .as_str()
        .expect("token")
        .to_owned()
}

async fn put_config(
    app: &axum::Router,
    token: &str,
    body: serde_json::Value,
) -> (StatusCode, String) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/config")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
        .expect("put config");
    let status = resp.status();
    (status, body_text(resp).await)
}

async fn get_config(app: &axum::Router, token: &str) -> serde_json::Value {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/config")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("get config");
    assert_eq!(resp.status(), StatusCode::OK);
    body_json(resp).await
}

#[tokio::test]
async fn put_config_applies_whitelisted_subset_persists_and_is_hot_visible() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let config_path =
        std::env::temp_dir().join(format!("rsiot-cfg-{}-{nanos}.toml", std::process::id()));
    std::fs::write(&config_path, "").expect("touch config file");
    let (app, handle) = test_app(Some(config_path.clone())).await;
    let token = login_token(&app).await;

    // 初始：默认 meta.versions_cap=50，敏感字段脱敏。
    let before = get_config(&app, &token).await;
    assert_eq!(before["meta"]["versions_cap"], 50);
    assert_eq!(before["jwt_secret"], "***");

    // 白名单子集写回。
    let (status, raw) = put_config(
        &app,
        &token,
        serde_json::json!({
            "meta": {"versions_cap": 20, "versions_ttl_secs": 3600},
            "devmodel_projection": "rs-iot-edge@4",
            "lua_package_cache_versions": 2
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body: serde_json::Value = serde_json::from_str(&raw).expect("put json");
    assert_eq!(body["status"], "ok");
    assert_eq!(body["persisted"], true);
    assert_eq!(body["config"]["meta"]["versions_cap"], 20);
    assert_eq!(body["config"]["jwt_secret"], "***");
    assert_eq!(body["config"]["devmodel_projection"], "rs-iot-edge@4");

    // 热替换：GET /config 立即看到新值。
    let after = get_config(&app, &token).await;
    assert_eq!(after["meta"]["versions_cap"], 20);
    assert_eq!(after["meta"]["versions_ttl_secs"], 3600);
    assert_eq!(after["devmodel_projection"], "rs-iot-edge@4");
    assert_eq!(after["lua_package_cache_versions"], 2);

    // 持久化：文件可被 AppConfig 重新加载，且真实 jwt_secret 保留（不是 ***）。
    let text = std::fs::read_to_string(&config_path).expect("read persisted config");
    assert!(text.contains("versions_cap = 20"), "{text}");
    assert!(
        !text.contains("***"),
        "secrets must not be persisted redacted"
    );
    let reloaded = AppConfig::load_or_default(Some(&config_path)).expect("reload");
    assert_eq!(reloaded.meta.versions_cap, 20);
    assert_eq!(reloaded.meta.versions_ttl_secs, 3600);
    assert_eq!(reloaded.devmodel_projection, "rs-iot-edge@4");
    assert_eq!(reloaded.lua_package_cache_versions, 2);
    assert_eq!(reloaded.jwt_secret, "it-secret-0123456789abcdef012345");

    // 市场地址开箱默认 = 官方；可写回覆盖；空串 = 显式禁用（持久化后 reload 为 None）。
    assert_eq!(
        before["lua_package_catalog_url"],
        rs_iot::config::OFFICIAL_LUA_CATALOG_URL
    );
    assert_eq!(
        before["devmodel_catalog_url"],
        rs_iot::config::OFFICIAL_DEVMODEL_CATALOG_URL
    );
    let (status, raw) = put_config(
        &app,
        &token,
        serde_json::json!({
            "lua_package_catalog_url": "https://mirror.example/catalog",
            "devmodel_catalog_url": ""
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let after_markets = get_config(&app, &token).await;
    assert_eq!(
        after_markets["lua_package_catalog_url"],
        "https://mirror.example/catalog"
    );
    assert_eq!(
        after_markets["devmodel_catalog_url"], "",
        "empty string is the on-the-wire form of a disabled market"
    );
    let reloaded = AppConfig::load_or_default(Some(&config_path)).expect("reload markets");
    assert_eq!(
        reloaded.lua_package_catalog_url.as_deref(),
        Some("https://mirror.example/catalog")
    );
    assert_eq!(
        reloaded.devmodel_catalog_url, None,
        "disabled market stays disabled"
    );

    // 市场地址只接受 http(s)；畸形值 400 且不改内存。
    for bad in ["ftp://x/catalog", "not a url", "   ", " https://x/catalog "] {
        let (status, body) = put_config(
            &app,
            &token,
            serde_json::json!({"lua_package_catalog_url": bad}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}: {body}");
    }
    let unchanged_markets = get_config(&app, &token).await;
    assert_eq!(
        unchanged_markets["lua_package_catalog_url"],
        "https://mirror.example/catalog"
    );

    // 非白名单/越界 → 400，且内存配置不变。
    for (label, payload) in [
        ("jwt_secret", serde_json::json!({"jwt_secret": "hacked"})),
        ("api_port", serde_json::json!({"api_port": 1})),
        ("mqtt", serde_json::json!({"mqtt": {"host": "x"}})),
        ("log.level", serde_json::json!({"log": {"level": "debug"}})),
        (
            "cap range",
            serde_json::json!({"meta": {"versions_cap": 0}}),
        ),
        ("unknown meta", serde_json::json!({"meta": {"bogus": 1}})),
        ("empty", serde_json::json!({})),
    ] {
        let (status, body) = put_config(&app, &token, payload).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {body}");
    }
    let unchanged = get_config(&app, &token).await;
    assert_eq!(
        unchanged["meta"]["versions_cap"], 20,
        "rejected writes must not mutate config"
    );

    let _ = std::fs::remove_file(&config_path);
    common::stop_lux(handle).await;
}

#[tokio::test]
async fn put_config_without_config_file_is_rejected_with_conflict() {
    let (app, handle) = test_app(None).await;
    let token = login_token(&app).await;
    let (status, body) = put_config(
        &app,
        &token,
        serde_json::json!({"meta": {"versions_cap": 10}}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("without --config"), "{body}");
    common::stop_lux(handle).await;
}
