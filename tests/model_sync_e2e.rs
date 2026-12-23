//! 设备模型平台同步端到端（P1；计划 T1.5）。
//!
//! 覆盖：五端点（apply/adopt/detach/retire/status）+ 只读闸 + 幂等 +
//! 409/400/404 矩阵 + 整批原子性 + retire 引用守卫 + 原始 JSON hash 复核。

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::event_bus::EventBus;
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::log_ringbuffer::LogRingBuffer;
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::{Hwid, Sample};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// 跨仓统一 fixture 的 content_hash（与平台 canonical_json 口径一致）。
const FIXTURE_HASH: &str =
    "sha256:c6285e661f6c3bc23e34344ed5f9d98130a84f822b2e149ff29eefa3214fc7c6";

async fn test_app(name: &str) -> (axum::Router, lux::ServerHandle) {
    let data_dir = common::test_data_dir(name);
    if data_dir.exists() {
        std::fs::remove_dir_all(&data_dir).expect("清空上轮测试 data_dir");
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
        shutdown: CancellationToken::new(),
        ctl_registry: CtlRegistry::new(metrics.clone()),
        bridge_registry: rs_iot::host::BridgeRegistry::new(),
        metrics: metrics.clone(),
        trace_registry: trace_registry.clone(),
        event_tx: event_bus.clone(),
        history: None,
    };
    let (hub_tx, _hub_rx) = tokio::sync::mpsc::channel::<Sample>(16);
    let mgr = Arc::new(InstanceManager::new(ctx.clone(), hub_tx));

    let state = AppState {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        mgr,
        hwid: Hwid::new("it-hwid"),
        jwt_secret: "test-secret-0123456789abcdef".into(),
        version: "itest",
        metrics: metrics.clone(),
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
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    v["token"].as_str().unwrap().to_string()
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
    let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, v)
}

async fn get_json(app: &axum::Router, token: &str, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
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
    let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, v)
}

/// 与平台 `compile_model_with_context` 输出一致的模型 JSON（不含 provenance）。
fn fixture_model() -> Value {
    json!({
        "model_id": "acme-dtz341@3",
        "vendor": "ACME",
        "model_no": "DTZ341",
        "category": "meter",
        "params": ["base"],
        "tags": [{
            "name": "ua",
            "semantic": "meter.voltage_a",
            "data_type": "f32",
            "unit": "V",
            "rw": "r",
            "addr": "holding:{base}:f32",
            "props": {"history": true, "deadband": 0.5}
        }],
        "comm_profiles": []
    })
}

fn with_provenance(mut model: Value, hash: &str) -> Value {
    let model_id = model["model_id"].as_str().unwrap().to_string();
    let (source_id, revision) = model_id.rsplit_once('@').unwrap();
    let revision: u64 = revision.parse().unwrap();
    model["provenance"] = json!({
        "source": "platform",
        "source_id": source_id,
        "source_version": "1.4.0",
        "source_revision": revision,
        "projection": "rs-iot-edge@3",
        "synced_at": 1_734_835_200,
        "content_hash": hash
    });
    model
}

fn platform_model() -> Value {
    with_provenance(fixture_model(), FIXTURE_HASH)
}

fn local_model_body(model_id: &str) -> Value {
    json!({
        "model_id": model_id,
        "vendor": "本地",
        "params": ["base"],
        "tags": [{
            "name": "ua",
            "data_type": "f32",
            "addr": "holding:{base}:f32"
        }]
    })
}

fn device_body(devid: &str, model: &str) -> Value {
    json!({
        "devid": devid,
        "model": model,
        "params": {"base": "100"}
    })
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or("")
}

/// 401：同步端点默认 JWT 保护。
#[tokio::test]
async fn sync_endpoints_require_jwt() {
    let (app, _handle) = test_app("sync-jwt").await;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sync/apply")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"models":[]}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/sync/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

/// apply → GET 带 provenance → 重复 apply 幂等 → status 摘要。
#[tokio::test]
async fn apply_get_idempotent_and_status() {
    let (app, _handle) = test_app("sync-apply").await;
    let token = jwt(&app).await;
    let bundle = json!({"projection": "rs-iot-edge@3", "models": [platform_model()]});
    let (status, body) = post_json(&app, &token, "/api/v1/sync/apply", bundle.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["applied"], json!(["acme-dtz341@3"]));
    assert_eq!(body["skipped"], json!([]));
    assert_eq!(body["conflicts"], json!([]));

    let (status, body) = get_json(&app, &token, "/api/v1/devmodels?model_id=acme-dtz341%403").await;
    assert_eq!(status, StatusCode::OK);
    let model = &body["acme-dtz341@3"];
    assert_eq!(model["provenance"]["source_id"], "acme-dtz341");
    assert_eq!(model["provenance"]["content_hash"], FIXTURE_HASH);
    assert_eq!(model["tags"][0]["semantic"], "meter.voltage_a");
    assert_eq!(model["comm_profiles"], json!([]));

    let (status, body) = post_json(&app, &token, "/api/v1/sync/apply", bundle).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["applied"], json!([]));
    assert_eq!(body["skipped"], json!(["acme-dtz341@3"]));

    let (status, body) = get_json(&app, &token, "/api/v1/sync/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["models"].as_array().unwrap().len(), 1);
    assert_eq!(body["models"][0]["model_id"], "acme-dtz341@3");
    assert_eq!(body["models"][0]["source_revision"], 3);
    assert_eq!(body["models"][0]["content_hash"], FIXTURE_HASH);
}

/// 400/409 矩阵：hash 不符 / model_id 不符 / 本地冲突 / 同 id 不同 hash / 整批原子性。
#[tokio::test]
async fn apply_conflict_matrix() {
    let (app, _handle) = test_app("sync-apply-matrix").await;
    let token = jwt(&app).await;

    // hash 不符 → 400 validation_failed（不落盘）
    let mut tampered = platform_model();
    tampered["vendor"] = json!("TAMPERED");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/apply",
        json!({"models": [tampered]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_code(&body), "validation_failed");
    let (_, models) = get_json(&app, &token, "/api/v1/devmodels").await;
    assert_eq!(models, json!({}));

    // model_id 与 source_id@revision 不符（hash 复核先通过）→ 400
    let mut mismatch = fixture_model();
    mismatch["model_id"] = json!("acme-dtz341@9");
    let hash = rs_iot::model::sync::content_hash(&mismatch);
    let mut mismatch = with_provenance(mismatch, &hash);
    mismatch["provenance"]["source_revision"] = json!(3);
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/apply",
        json!({"models": [mismatch]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_code(&body), "validation_failed");

    // 本地记录冲突 → 409 local_collision
    let (status, _) = post_json(
        &app,
        &token,
        "/api/v1/devmodel/set",
        local_model_body("acme-dtz341@3"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/apply",
        json!({"models": [platform_model()]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "local_collision");

    // 换一个干净库测同 id 不同 hash → 409 immutability_violation + 整批原子性
    let (app2, _handle2) = test_app("sync-apply-immutable").await;
    let token2 = jwt(&app2).await;
    let (status, _) = post_json(
        &app2,
        &token2,
        "/api/v1/sync/apply",
        json!({"models": [platform_model()]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let mut changed = fixture_model();
    changed["vendor"] = json!("OTHER");
    let hash = rs_iot::model::sync::content_hash(&changed);
    let changed = with_provenance(changed, &hash);
    let mut new_model = fixture_model();
    new_model["model_id"] = json!("acme-dtz342@1");
    let new_hash = rs_iot::model::sync::content_hash(&new_model);
    let new_model = with_provenance(new_model, &new_hash);
    let (status, body) = post_json(
        &app2,
        &token2,
        "/api/v1/sync/apply",
        json!({"models": [new_model, changed]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "immutability_violation");
    let (_, models) = get_json(&app2, &token2, "/api/v1/devmodels").await;
    assert!(
        models.get("acme-dtz342@1").is_none(),
        "整批拒绝：合法新模型也不落盘"
    );
}

/// adopt 替换式收编：本地同 id → 平台模型替换；后续 apply skipped；已托管/不存在 409/404。
#[tokio::test]
async fn adopt_replaces_local_then_apply_skips() {
    let (app, _handle) = test_app("sync-adopt").await;
    let token = jwt(&app).await;
    let (status, _) = post_json(
        &app,
        &token,
        "/api/v1/devmodel/set",
        local_model_body("acme-dtz341@3"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = post_json(&app, &token, "/api/v1/sync/adopt", platform_model()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["model_id"], "acme-dtz341@3");

    let (_, models) = get_json(&app, &token, "/api/v1/devmodels?model_id=acme-dtz341%403").await;
    assert_eq!(models["acme-dtz341@3"]["vendor"], "ACME");
    assert_eq!(
        models["acme-dtz341@3"]["provenance"]["content_hash"],
        FIXTURE_HASH
    );

    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/apply",
        json!({"models": [platform_model()]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["skipped"], json!(["acme-dtz341@3"]));

    let (status, body) = post_json(&app, &token, "/api/v1/sync/adopt", platform_model()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "platform_managed");

    let mut missing = fixture_model();
    missing["model_id"] = json!("acme-dtz342@1");
    let hash = rs_iot::model::sync::content_hash(&missing);
    let missing = with_provenance(missing, &hash);
    let (status, body) = post_json(&app, &token, "/api/v1/sync/adopt", missing).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), "not_found");
}

/// adopt 引用设备预检：替换后 overrides 不在新 tags → 409 reference_conflict，不改写本地模型。
#[tokio::test]
async fn adopt_prechecks_referencing_devices() {
    let (app, _handle) = test_app("sync-adopt-refs").await;
    let token = jwt(&app).await;
    let mut local = local_model_body("acme-dtz341@3");
    local["tags"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "ghost", "data_type": "f32"}));
    let (status, _) = post_json(&app, &token, "/api/v1/devmodel/set", local).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_json(
        &app,
        &token,
        "/api/v1/devreg/set",
        json!({
            "devid": "d1",
            "model": "acme-dtz341@3",
            "params": {"base": "100"},
            "overrides": {"ghost": {"deadband": 0.5}}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = post_json(&app, &token, "/api/v1/sync/adopt", platform_model()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "reference_conflict");
    let (_, models) = get_json(&app, &token, "/api/v1/devmodels?model_id=acme-dtz341%403").await;
    assert!(models["acme-dtz341@3"].get("provenance").is_none());
}

/// 只读闸 + detach 转本地 + retire 引用守卫。
#[tokio::test]
async fn readonly_gates_detach_and_retire() {
    let (app, _handle) = test_app("sync-gates").await;
    let token = jwt(&app).await;
    let (status, _) = post_json(
        &app,
        &token,
        "/api/v1/devmodel/set",
        local_model_body("acme-dtz341@3"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_json(&app, &token, "/api/v1/sync/adopt", platform_model()).await;
    assert_eq!(status, StatusCode::OK);

    // devmodel/set 带 provenance → 400
    let (status, body) = post_json(&app, &token, "/api/v1/devmodel/set", platform_model()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_code(&body), "validation_failed");

    // update / delete / discovery-adopt 对托管记录 → 409 platform_managed
    let (status, body) = post_json(&app, &token, "/api/v1/devmodel/update", platform_model()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "platform_managed");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/devmodel/delete",
        json!({"model_id": "acme-dtz341@3"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "platform_managed");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/discovery/adopt",
        json!({
            "model_id": "acme-dtz341@3",
            "tags": [{"name": "ghost", "data_type": "f32"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "platform_managed");

    // detach：摘掉 provenance，转本地可编辑
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/detach",
        json!({"model_id": "acme-dtz341@3"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, models) = get_json(&app, &token, "/api/v1/devmodels?model_id=acme-dtz341%403").await;
    assert!(models["acme-dtz341@3"].get("provenance").is_none());
    let mut edited = models["acme-dtz341@3"].clone();
    edited["desc"] = json!("本地修改");
    let (status, body) = post_json(&app, &token, "/api/v1/devmodel/update", edited).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // detach 非托管 / 不存在
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/detach",
        json!({"model_id": "acme-dtz341@3"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "not_platform_managed");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/detach",
        json!({"model_id": "nope"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), "not_found");

    // retire：先建一个托管版本 + 引用设备 → 409 referenced；解引用后可删
    let local2 = local_model_body("acme-dtz342@1");
    let (status, _) = post_json(&app, &token, "/api/v1/devmodel/set", local2).await;
    assert_eq!(status, StatusCode::OK);
    let mut model2 = fixture_model();
    model2["model_id"] = json!("acme-dtz342@1");
    let hash2 = rs_iot::model::sync::content_hash(&model2);
    let model2 = with_provenance(model2, &hash2);
    let (status, _) = post_json(&app, &token, "/api/v1/sync/adopt", model2).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_json(
        &app,
        &token,
        "/api/v1/devreg/set",
        device_body("d2", "acme-dtz342@1"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/retire",
        json!({"model_id": "acme-dtz342@1"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "referenced");
    assert_eq!(body["error"]["referenced_by"], json!(["d2"]));

    let (status, _) = post_json(
        &app,
        &token,
        "/api/v1/devreg/delete",
        json!({"devid": "d2"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/retire",
        json!({"model_id": "acme-dtz342@1"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, models) = get_json(&app, &token, "/api/v1/devmodels").await;
    assert!(models.get("acme-dtz342@1").is_none());

    // retire 非托管 / 不存在
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/retire",
        json!({"model_id": "acme-dtz341@3"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), "not_platform_managed");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/retire",
        json!({"model_id": "nope"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), "not_found");
}

/// 请求体校验：缺 models / 重复 model_id → 400 validation_failed。
#[tokio::test]
async fn apply_rejects_malformed_bundle() {
    let (app, _handle) = test_app("sync-malformed").await;
    let token = jwt(&app).await;
    let (status, body) = post_json(&app, &token, "/api/v1/sync/apply", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_code(&body), "validation_failed");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/sync/apply",
        json!({"models": [platform_model(), platform_model()]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_code(&body), "validation_failed");
}
