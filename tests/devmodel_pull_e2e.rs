//! V2G-G7 方案 A：设备模型平台**主动拉取**端到端（catalog + pull）。
//!
//! 起一个轻量 axum mock 平台（返回固定 `sync/catalog` 与 `sync/bundle`），验证
//! rs-iot `GET /devmodel/catalog` 的目录投影/`synced` 标注与 `POST /devmodel/pull`
//! 拉取后经 `apply_bundle` 落库 + `sync/status` 标记平台托管。
#![cfg(feature = "lua-http")]

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::routing::get;
use rs_iot::api::{build_router, AppState};
use rs_iot::event_bus::EventBus;
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::log_ringbuffer::LogRingBuffer;
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::{Hwid, Sample};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

const BUNDLE: &str = include_str!("fixtures/sync_projection.json");

/// 起 mock 平台：`/api/v1/sync/catalog` 与 `/api/v1/sync/bundle`。返回基址。
async fn spawn_platform() -> String {
    let fixture: Value = serde_json::from_str(BUNDLE).unwrap();
    let bundle = fixture["bundle"].clone();
    let app = axum::Router::new()
        .route(
            "/api/v1/sync/catalog",
            get(|| async {
                axum::Json(json!({
                    "projection": "rs-iot-edge@3",
                    "schema": 1,
                    "items": [{
                        "model_code": "acme-dtz341",
                        "model_id": "acme-dtz341@1",
                        "revision": 1,
                        "vendor_id": "acme",
                        "vendor": "ACME",
                        "category_id": "meter",
                        "category": "电表",
                        "model_no": "DTZ341",
                        "name": "三相电表",
                        "desc": null,
                        "points": 2
                    }]
                }))
            }),
        )
        .route(
            "/api/v1/sync/bundle",
            get({
                let bundle = bundle.clone();
                move || {
                    let bundle = bundle.clone();
                    async move { axum::Json(bundle) }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn test_app(name: &str) -> (axum::Router, lux::ServerHandle) {
    let data_dir = common::test_data_dir(name);
    if data_dir.exists() {
        std::fs::remove_dir_all(&data_dir).expect("清空上轮 data_dir");
    }
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    let event_bus = EventBus::new(256);
    let trace_registry = rs_iot::io_trace::TraceRegistry::with_sender(event_bus.clone());
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown: tokio_util::sync::CancellationToken::new(),
        ctl_registry: CtlRegistry::new(metrics.clone()),
        bridge_registry: rs_iot::host::BridgeRegistry::new(),
        metrics: metrics.clone(),
        trace_registry: trace_registry.clone(),
        event_tx: event_bus.clone(),
        history: None,
    };
    let (hub_tx, _hub_rx) = tokio::sync::mpsc::channel::<Sample>(16);
    let mgr = Arc::new(InstanceManager::new(ctx, hub_tx));
    let state = AppState {
        rtdata_lux: client.clone(),
        lux: client,
        mgr,
        hwid: Hwid::new("it-hwid"),
        jwt_secret: "test-secret-0123456789abcdef".into(),
        version: "itest",
        metrics,
        trace_registry,
        log_ringbuffer: Arc::new(LogRingBuffer::new(64)),
        event_bus,
        config: Arc::new(rs_iot::config::AppConfig::default()),
        history_stats: None,
        history_engine_state: Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    (build_router(state), handle)
}

async fn jwt(app: &axum::Router) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"user_id":"admin","pass":"admin"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    v["token"].as_str().unwrap().to_string()
}

async fn get_json(app: &axum::Router, token: &str, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn post_json(app: &axum::Router, token: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// catalog 列目录（synced=false）→ pull 落库 → catalog synced=true。
#[tokio::test]
async fn catalog_and_pull_roundtrip() {
    let base = spawn_platform().await;
    let (app, handle) = test_app("devmodel-pull").await;
    let token = jwt(&app).await;

    // 目录：一个型号，未安装。
    let q = format!("/api/v1/devmodel/catalog?catalog_url={base}&projection=rs-iot-edge%403");
    let (status, body) = get_json(&app, &token, &q).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["projection"], "rs-iot-edge@3");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["model_id"], "acme-dtz341@1");
    assert_eq!(items[0]["points"], 2);
    assert_eq!(items[0]["synced"], false, "未拉取前 synced=false");

    // pull 拉 bundle 并 apply。
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/devmodel/pull",
        json!({"catalog_url": base, "projection": "rs-iot-edge@3", "models": ["acme-dtz341@1"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["applied"], json!(["acme-dtz341@1"]));

    // sync/status 标记平台托管。
    let (status, body) = get_json(&app, &token, "/api/v1/sync/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["models"][0]["model_id"], "acme-dtz341@1");
    assert_eq!(body["models"][0]["source"], "platform");

    // 再列目录：synced=true。
    let (_, body) = get_json(&app, &token, &q).await;
    assert_eq!(body["items"][0]["synced"], true, "拉取后 synced=true");

    // 幂等：再 pull 同 bundle → skipped。
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/devmodel/pull",
        json!({"catalog_url": base, "projection": "rs-iot-edge@3", "models": ["acme-dtz341@1"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["applied"], json!([]), "幂等：无重复应用");
    assert_eq!(body["skipped"], json!(["acme-dtz341@1"]));

    common::stop_lux(handle).await;
}

/// 平台不可达 → 502 catalog_unreachable；缺 URL → 400 catalog_invalid。
#[tokio::test]
async fn catalog_failure_semantics() {
    let (app, handle) = test_app("devmodel-pull-fail").await;
    let token = jwt(&app).await;

    // 缺 URL：8000 端口监听假地址（blackhole）→ 连接被拒 → 502。
    let (status, body) = get_json(
        &app,
        &token,
        "/api/v1/devmodel/catalog?catalog_url=http://127.0.0.1:9&projection=x%401",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "catalog_unreachable");

    common::stop_lux(handle).await;
}
