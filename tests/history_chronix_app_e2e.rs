//! `history` 应用级 e2e：fan_out → Chronix writer → REST read/stats，
//! 以及 `/metrics` / `/sysstatus` 的 Chronix 过渡口径。
//!
//! 随 `history` feature 编译，覆盖 Chronix 过渡到默认引擎后的 REST/metrics 契约。

#![cfg(feature = "history")]

mod common;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::config::{AppConfig, HistoryConfig};
use rs_iot::history::chronix::ChronixEngine;
use rs_iot::history::fan_out;
use rs_iot::history::rows::HistoryStats;
use rs_iot::history::{HistoryReader, HistoryTelemetry};
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::{tag_key, Hwid, Sample, SampleValue, TagProps};
use tower::ServiceExt;

type HistoryParts = (
    Option<Arc<HistoryStats>>,
    Arc<str>,
    Option<Arc<dyn HistoryReader>>,
    Option<Arc<dyn HistoryTelemetry>>,
);

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).expect("json body")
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
        .to_string()
}

async fn get_with_token(app: &axum::Router, token: &str, uri: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header(header::AUTHORIZATION, token)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("GET")
}

async fn test_app(
    engine: &ChronixEngine,
    hwid: &str,
    history_data_dir: &str,
    history_enabled: bool,
) -> (axum::Router, lux::ServerHandle) {
    let lux_dir = common::unique_test_data_dir("hist_chronix_app");
    let (lux_handle, client) = common::start_lux(lux_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

    let shutdown = tokio_util::sync::CancellationToken::new();
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new(hwid),
        shutdown,
        ctl_registry: CtlRegistry::new(Arc::new(rs_iot::process_metrics::ProcessMetrics::new())),
        bridge_registry: rs_iot::host::BridgeRegistry::new(),
        metrics: Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let (hub_tx, _hub_rx) = tokio::sync::mpsc::channel(64);
    let mgr = Arc::new(InstanceManager::new(ctx, hub_tx));

    let cfg = AppConfig {
        history: HistoryConfig {
            enabled: history_enabled,
            data_dir: history_data_dir.to_string(),
            ..HistoryConfig::default()
        },
        ..AppConfig::default()
    };
    let (history_stats, history_engine_state, history_reader, history_telemetry): HistoryParts =
        if history_enabled {
            (
                Some(engine.stats().clone()),
                Arc::from("ok"),
                Some(engine.reader(hwid)),
                Some(engine.telemetry()),
            )
        } else {
            (None, Arc::from("disabled"), None, None)
        };
    let state = AppState {
        rtdata_lux: client.clone(),
        lux: client,
        mgr,
        hwid: Hwid::new(hwid),
        jwt_secret: "test-secret-0123456789abcdef".into(),
        version: "itest",
        metrics: Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        log_ringbuffer: Arc::new(rs_iot::log_ringbuffer::LogRingBuffer::new(2000)),
        event_bus: rs_iot::event_bus::EventBus::dummy(),
        config: rs_iot::config::shared(cfg),
        config_path: None,
        history_stats,
        history_engine_state,
        history_reader,
        history_telemetry,
        rtdata_watch: Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    (build_router(state), lux_handle)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chronix_fanout_to_rest_metrics_and_sysstatus() {
    let history_dir = common::unique_test_data_dir("hist_chronix_data");
    let cfg = HistoryConfig {
        enabled: true,
        data_dir: history_dir.to_string_lossy().into_owned(),
        memory_limit_mb: 64,
        batch_max_rows: 16,
        ..HistoryConfig::default()
    };
    let mut engine = ChronixEngine::open(&cfg).expect("Chronix open");
    let handle = engine.handle().expect("writer handle");
    let hwid = "it-hwid";
    let now = now_secs();

    let mut effective = HashMap::new();
    effective.insert(
        tag_key("dev1", "temp"),
        TagProps {
            history: true,
            ..TagProps::default()
        },
    );
    for i in 0..5 {
        let sample = Sample {
            hwid: Hwid::new(hwid),
            devid: "dev1".into(),
            values: BTreeMap::from([("temp".into(), SampleValue::Float(i as f64))]),
            timestamp: now - 5 + i,
            quality: BTreeMap::new(),
        };
        fan_out(&[sample], &effective, &handle);
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while engine
        .stats()
        .written
        .load(std::sync::atomic::Ordering::Relaxed)
        < 5
    {
        assert!(
            std::time::Instant::now() < deadline,
            "fan_out rows did not reach Chronix writer"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let history_dir_s = history_dir.to_string_lossy().into_owned();
    let (app, lux_handle) = test_app(&engine, hwid, &history_dir_s, true).await;
    let token = login_token(&app).await;

    let uri = format!(
        "/api/v1/history?dev_id=dev1&tag=temp&start={}&end={}",
        now - 10,
        now + 10
    );
    let resp = get_with_token(&app, &token, &uri).await;
    let status = resp.status();
    let json = body_json(resp).await;
    assert_eq!(status, StatusCode::OK, "history body={json}");
    assert_eq!(json["count"], 5);
    assert_eq!(json["points"][0]["value"], 0.0);
    assert_eq!(json["points"][4]["value"], 4.0);

    let uri = format!(
        "/api/v1/history?dev_id=dev1&tag=temp&start={}&end={}&agg=count&interval=60",
        now - 10,
        now + 10
    );
    let resp = get_with_token(&app, &token, &uri).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(json["count"], 1);
    assert_eq!(json["points"][0]["value"], 5);

    let uri = format!(
        "/api/v1/history/stats?dev_id=dev1&tag=temp&start={}&end={}",
        now - 10,
        now + 10
    );
    let resp = get_with_token(&app, &token, &uri).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(json["stats"]["count"], 5);
    assert_eq!(json["stats"]["last"], 4.0);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/metrics")
                .body(Body::empty())
                .expect("metrics request"),
        )
        .await
        .expect("metrics");
    assert_eq!(resp.status(), StatusCode::OK);
    let metrics = String::from_utf8(
        axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("metrics body")
            .to_vec(),
    )
    .expect("metrics utf8");
    let families = metrics
        .lines()
        .filter(|line| line.starts_with("# TYPE rs_iot_history_"))
        .count();
    // 42 = the 27 families present at HEAD (commit b0963cc) + the 14 added by
    // the DEV-4..DEV-9 soak gates (RSS / compaction / admission / in-flight)
    // + `engine_compaction_backpressure_active` (batch B).
    // Kept as an exact count on purpose: it is the guard that trips if a metric
    // family is added or dropped by accident. See plan doc 6 DEV-10.
    // `rs_iot_history_rss_bytes` renders only on Linux => one family fewer there.
    let expected_families = if cfg!(target_os = "linux") { 42 } else { 41 };
    assert_eq!(
        families, expected_families,
        "unexpected Chronix metric family count"
    );
    assert!(metrics.contains("rs_iot_history_engine_segment_count"));
    assert!(metrics.contains("rs_iot_history_series 1"));
    assert!(!metrics.contains("rs_iot_history_memory_used_bytes"));

    let resp = get_with_token(&app, &token, "/api/v1/sysstatus").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    let history = &json["history"];
    assert_eq!(history["feature"], true, "history feature must be compiled");
    assert_eq!(history["engine"], "ok");
    assert_eq!(history["series"], 1);
    let engine_stats = history["engine_stats"]
        .as_object()
        .expect("engine_stats object");
    for key in [
        "segments",
        "measurements",
        "disk_usage_bytes",
        "wal_sequence",
        "tombstones",
        "leased_segments",
        "memory",
    ] {
        assert!(engine_stats.contains_key(key), "missing engine_stats.{key}");
    }
    assert!(!history.get("memory_used_bytes").is_some());

    drop(app);
    common::stop_lux(lux_handle).await;
    engine.close().expect("close");
    drop(handle);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chronix_disabled_history_endpoint_reports_history_disabled() {
    let history_dir = common::unique_test_data_dir("hist_chronix_disabled");
    let cfg = HistoryConfig {
        enabled: false,
        data_dir: history_dir.to_string_lossy().into_owned(),
        ..HistoryConfig::default()
    };
    let mut engine = ChronixEngine::open(&cfg).expect("Chronix open");
    let history_dir_s = history_dir.to_string_lossy().into_owned();
    let (app, lux_handle) = test_app(&engine, "it-hwid", &history_dir_s, false).await;
    let token = login_token(&app).await;
    let resp = get_with_token(
        &app,
        &token,
        "/api/v1/history?dev_id=dev1&tag=temp&start=0&end=1",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let json = body_json(resp).await;
    assert_eq!(json["reason"], "history_disabled");

    drop(app);
    common::stop_lux(lux_handle).await;
    engine.close().expect("close");
}
