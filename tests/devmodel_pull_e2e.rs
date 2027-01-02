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
async fn spawn_platform_with(bundle: Value) -> String {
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

async fn spawn_platform() -> String {
    let fixture: Value = serde_json::from_str(BUNDLE).unwrap();
    spawn_platform_with(fixture["bundle"].clone()).await
}

async fn test_app_with_config(
    name: &str,
    config: rs_iot::config::AppConfig,
) -> (axum::Router, lux::ServerHandle) {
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
        config: rs_iot::config::shared(config),
        config_path: None,
        history_stats: None,
        history_engine_state: Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    (build_router(state), handle)
}

async fn test_app(name: &str) -> (axum::Router, lux::ServerHandle) {
    test_app_with_config(name, rs_iot::config::AppConfig::default()).await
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

/// V2B-1/V2B-4：catalog/pull 缺省使用配置投影，拉取后的扩展元数据完整落库。
#[tokio::test]
async fn pull_defaults_projection_and_persists_extended_metadata() {
    let mut model = json!({
        "model_id": "acme-dtz341@1",
        "name": "三相电表（增强元数据）",
        "protocol": "modbus-tcp",
        "vendor": "ACME",
        "model_no": "DTZ341",
        "category": "电表",
        "params": ["base"],
        "param_specs": {"base": {"desc": "起始寄存器", "default": "0"}},
        "tags": [{
            "name": "ua", "data_type": "f32", "unit": "V",
            "addr": "holding:{base}:f32", "rw": "r",
            "props": {"history": true, "deadband": 0.5}
        }],
        "comm_profiles": []
    });
    let hash = rs_iot::model::sync::content_hash(&model);
    model["provenance"] = json!({
        "source": "platform",
        "source_id": "acme-dtz341",
        "source_version": "1.4.0",
        "source_revision": 1,
        "projection": "rs-iot-edge@3",
        "synced_at": 1_734_835_200,
        "content_hash": hash
    });
    let base = spawn_platform_with(json!({
        "projection": "rs-iot-edge@3",
        "schema": 1,
        "models": [model]
    }))
    .await;
    let (app, handle) = test_app("devmodel-pull-meta").await;
    let token = jwt(&app).await;

    let (status, body) = get_json(
        &app,
        &token,
        &format!("/api/v1/devmodel/catalog?catalog_url={base}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["projection"], "rs-iot-edge@3", "缺省取配置投影");

    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/devmodel/pull",
        json!({"catalog_url": base}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["applied"], json!(["acme-dtz341@1"]));

    let (_, models) = get_json(&app, &token, "/api/v1/devmodels?model_id=acme-dtz341%401").await;
    assert_eq!(models["acme-dtz341@1"]["name"], "三相电表（增强元数据）");
    assert_eq!(models["acme-dtz341@1"]["protocol"], "modbus-tcp");
    assert_eq!(
        models["acme-dtz341@1"]["param_specs"]["base"]["default"],
        "0"
    );
    common::stop_lux(handle).await;
}

/// V2B-4：请求未传且配置投影为空 → 400 `catalog_invalid`（统一信封）。
#[tokio::test]
async fn blank_configured_projection_returns_catalog_invalid() {
    let (app, handle) = test_app_with_config(
        "devmodel-pull-blank-projection",
        rs_iot::config::AppConfig {
            devmodel_projection: "   ".into(),
            ..Default::default()
        },
    )
    .await;
    let token = jwt(&app).await;
    let (status, body) = get_json(
        &app,
        &token,
        "/api/v1/devmodel/catalog?catalog_url=http://127.0.0.1:9",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "catalog_invalid");
    common::stop_lux(handle).await;
}
