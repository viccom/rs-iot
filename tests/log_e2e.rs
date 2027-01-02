//! 日志 ring buffer REST 端到端 + 报文 trace 衔接。

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::log_ringbuffer::LogRingBuffer;
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::Hwid;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// 返回 (router, lux handle, 日志 ring buffer)——buffer 单独返回以便用例直接 push
/// 带不同 `inst_id` 的条目，验证 `?inst_id=` 过滤（tracing layer 在测试里不挂载）。
async fn test_app() -> (axum::Router, lux::ServerHandle, Arc<LogRingBuffer>) {
    let data_dir = common::unique_test_data_dir("logrb");
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

    let shutdown = CancellationToken::new();
    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown,
        ctl_registry: CtlRegistry::new(metrics.clone()),
        bridge_registry: rs_iot::host::BridgeRegistry::new(),
        metrics: metrics.clone(),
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
        metrics: metrics.clone(),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        log_ringbuffer: Arc::new(LogRingBuffer::new(2000)),
        event_bus: rs_iot::event_bus::EventBus::dummy(),
        config: rs_iot::config::shared(rs_iot::config::AppConfig::default()),
        config_path: None,
        history_stats: None,
        history_engine_state: std::sync::Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: std::sync::Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    let buffer = state.log_ringbuffer.clone();
    (build_router(state), handle, buffer)
}

/// 登录拿 JWT(admin/admin,bootstrap 默认)。对标 tests/trace_e2e.rs 同模式。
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
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn logs_recent_empty_returns_array() {
    let (app, handle, _buffer) = test_app().await;
    let tok = jwt(&app).await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/logs/recent")
                .header(header::AUTHORIZATION, tok)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(v.is_array(), "应返回数组");
    assert_eq!(v.as_array().unwrap().len(), 0, "空 buffer");
    common::stop_lux(handle).await;
}

#[tokio::test]
async fn logs_recent_without_jwt_401() {
    let (app, handle, _buffer) = test_app().await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/logs/recent")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    common::stop_lux(handle).await;
}

#[tokio::test]
async fn logs_recent_with_query_params_ok() {
    // 验 query 参数(level/target/limit)被接受(不 400)。test_app buffer 空,返回空数组。
    let (app, handle, _buffer) = test_app().await;
    let tok = jwt(&app).await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/logs/recent?level=warn&target=io_trace&limit=50")
                .header(header::AUTHORIZATION, tok)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    common::stop_lux(handle).await;
}

/// 构造带 `inst_id` 的日志条目（模拟 instance.rs 的 plugin_instance span 注入）。
fn inst_entry(inst: &str, message: &str) -> rs_iot::log_ringbuffer::LogEntry {
    let mut fields = std::collections::HashMap::new();
    fields.insert("inst_id".to_string(), inst.to_string());
    rs_iot::log_ringbuffer::LogEntry {
        ts: "2026-12-25T00:00:00Z".into(),
        level: "INFO".into(),
        target: "plugin_instance".into(),
        message: message.into(),
        fields,
    }
}

async fn get_logs(app: &axum::Router, tok: &str, uri: &str) -> Vec<serde_json::Value> {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header(header::AUTHORIZATION, tok)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// V2G-G2：`?inst_id=` 按实例过滤；未知实例返回空数组；不带参数仍返回全量（向后兼容）。
#[tokio::test]
async fn logs_recent_filters_by_inst_id() {
    let (app, handle, buffer) = test_app().await;
    let tok = jwt(&app).await;

    buffer.push(inst_entry("inst_a", "a1"));
    buffer.push(inst_entry("inst_b", "b1"));
    buffer.push(inst_entry("inst_a", "a2"));

    // 带参数：只留 inst_a
    let only_a = get_logs(&app, &tok, "/api/v1/logs/recent?inst_id=inst_a").await;
    assert_eq!(only_a.len(), 2, "只返回 inst_a 的两条");
    assert!(only_a.iter().all(|e| e["fields"]["inst_id"] == "inst_a"));

    // 未知实例：空数组而非 404（与 /alarms 的幂等语义一致）
    let none = get_logs(&app, &tok, "/api/v1/logs/recent?inst_id=nope").await;
    assert!(none.is_empty(), "未知 inst_id 应返回空数组");

    // 不带参数：全量（形状与行为不变）
    let all = get_logs(&app, &tok, "/api/v1/logs/recent").await;
    assert_eq!(all.len(), 3, "无参仍返回全量");

    // 与其它参数组合：level + inst_id
    let combo = get_logs(&app, &tok, "/api/v1/logs/recent?inst_id=inst_a&level=warn").await;
    assert!(combo.is_empty(), "INFO 低于 warn 门槛");

    common::stop_lux(handle).await;
}
