//! /metrics 端到端:axum oneshot,验证免 JWT + 200 + text/plain + 进程级 metric。

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::{AppType, ChildSpec, DeviceSpec, HostKind, Hwid, InstConfig, PluginName};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

async fn test_app() -> (axum::Router, lux::ServerHandle) {
    let (app, handle, _client, _mgr) = test_app_full().await;
    (app, handle)
}

async fn test_app_full() -> (
    axum::Router,
    lux::ServerHandle,
    lux::EmbeddedClient,
    Arc<InstanceManager>,
) {
    let data_dir = common::unique_test_data_dir("metrics");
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
    let mgr_for_test = mgr.clone();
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
    (build_router(state), handle, client, mgr_for_test)
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("read body");
    String::from_utf8(bytes.to_vec()).expect("utf8 body")
}

#[tokio::test]
async fn metrics_is_public_returns_text() {
    let (app, handle) = test_app().await;

    // 不带 JWT(Prometheus scrape 场景)→ 应 200(非 401)
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/metrics")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK, "免 JWT 应放行");
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .expect("content-type")
        .to_str()
        .expect("utf8")
        .to_string();
    assert!(
        ct.contains("text/plain"),
        "content-type 应含 text/plain,实际 {ct}"
    );
    let body = body_text(resp).await;
    // 进程级 metric 齐全
    assert!(body.contains("rs_iot_info{hwid=\"it-hwid\""), "含进程标识");
    assert!(body.contains("# TYPE rs_iot_ctl_send_total counter"));
    assert!(body.contains("rs_iot_uptime_seconds"));
    assert!(body.contains("rs_iot_process_cpu_pct"));
    // 北向 mqtt 进程级指标已删（2026-12-19：mqttPub 删除后恒 0、无消费者）；
    // 负向守卫防死指标回归——北向计数在 luaNorth 实例 stat extra。
    assert!(
        !body.contains("rs_iot_mqtt_"),
        "mqtt 进程级指标不得回归 /metrics"
    );
    // per-instance family 头存在(无实例时只有头,无行)
    assert!(body.contains("# TYPE rs_iot_instance_info gauge"));

    common::stop_lux(handle).await;
}

/// T1.5：`/metrics` 经真实 HTTP 路由输出 per-group family（数据源 stat
/// `extra.collect_groups`，由 `GroupScheduler::sync_extra` 写入）。
#[tokio::test]
async fn metrics_exposes_per_group_families() {
    let (app, handle, client, mgr) = test_app_full().await;

    // 起 dataSim（启动即 flush 初始 stat）→ 注入 collect_groups 模拟组调度产出。
    let bindings = common::register_devices_as_models(
        &client,
        "sim-grp",
        "dataSim",
        vec![DeviceSpec {
            label: "demo".into(),
            value: "devA".into(),
            children: vec![ChildSpec {
                label: "temp".into(),
                value: "temp".into(),
                r#type: "float".into(),
                props: None,
            }],
            slave_id: None,
        }],
    )
    .await;
    mgr.start_source(InstConfig {
        inst_id: "sim-grp".into(),
        inst_name: "it metrics groups".into(),
        app_code: PluginName::new("dataSim"),
        app_type: AppType::South,
        auto_start: false,
        app_config: serde_json::json!({"period": 1}),
        devices: bindings,
        host_kind: HostKind::Builtin,
    })
    .await
    .expect("start dataSim");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut stat = None;
    while tokio::time::Instant::now() < deadline {
        stat = rs_iot::db::stat::read(&client, "sim-grp")
            .await
            .ok()
            .flatten();
        if stat.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut stat = stat.expect("dataSim 启动应已 flush 初始 stat");
    stat.extra.insert(
        "collect_groups".into(),
        serde_json::json!({
            "fast": {"interval_ms": 200, "tick_count": 3, "fail_count": 0, "last_duration_ms": 5},
            "slow": {"interval_ms": 1000, "tick_count": 1, "fail_count": 1, "last_duration_ms": 9}
        }),
    );
    rs_iot::db::stat::write(&client, "sim-grp", &stat)
        .await
        .expect("write stat");

    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/metrics")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_text(resp).await;

    assert!(
        body.contains(r#"rs_iot_instance_group_tick_total{inst_id="sim-grp",group="fast"} 3"#),
        "缺 fast tick 行: {body}"
    );
    assert!(
        body.contains(r#"rs_iot_instance_group_fail_total{inst_id="sim-grp",group="slow"} 1"#),
        "缺 slow fail 行: {body}"
    );
    assert!(
        body.contains(
            r#"rs_iot_instance_group_last_duration_ms{inst_id="sim-grp",group="fast"} 5"#
        ),
        "缺 fast 耗时行: {body}"
    );
    assert!(
        body.contains(r#"rs_iot_instance_group_interval_ms{inst_id="sim-grp",group="slow"} 1000"#),
        "缺 slow 周期行: {body}"
    );
    assert!(
        body.contains("# TYPE rs_iot_instance_group_tick_total counter"),
        "缺 per-group family 头: {body}"
    );

    mgr.stop("sim-grp").await.expect("stop dataSim");
    common::stop_lux(handle).await;
}

#[tokio::test]
async fn metrics_returns_ok_with_no_instances() {
    // 无实例注册时 /metrics 仍应 200 + 非空 body(进程级指标独立于实例存在)。
    // 注:真实 stat 读错误路径(实例启动但未 flush stat)未覆盖,留待 per-instance e2e。
    let (app, handle) = test_app().await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/metrics")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_text(resp).await;
    assert!(!body.is_empty(), "body 非空");

    common::stop_lux(handle).await;
}
