//! V2B-11/V2B-12 REST e2e：集成注册表 + mole 只读探针（mock mole client/server）。
//!
//! 覆盖：running（client/server 双探针 + 隧道投影 + 脱敏）、disabled（**零出网**：
//! mock 命中计数不变）、auth_failed（401）、offline（连接拒绝）、写路径委托（PUT 空补丁 /
//! 缺 token 409）、404（未知集成/动作/面板）、401（未鉴权）、`sysstatus.netop` 配置态摘要。
#![cfg(feature = "lua-http")]

mod common;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Json;
use rs_iot::api::{build_router, AppState};
use rs_iot::config::AppConfig;
use rs_iot::event_bus::EventBus;
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::log_ringbuffer::LogRingBuffer;
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::{Hwid, Sample};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// mock mole client（内置 REST，无鉴权）：记录命中次数以证明 disabled 零出网。
async fn spawn_mole_client(hits: Arc<AtomicUsize>) -> String {
    let app = axum::Router::new()
        .route(
            "/api/status",
            get(|State(hits): State<Arc<AtomicUsize>>| async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({"connected": true, "status": "running"}))
            }),
        )
        .route(
            "/api/version",
            get(|State(hits): State<Arc<AtomicUsize>>| async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({"version": "1.4.2"}))
            }),
        )
        .with_state(hits);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

/// mock mole server（Bearer 鉴权）：`test-token` 放行，其余 401；记录命中次数。
async fn spawn_mole_server(hits: Arc<AtomicUsize>) -> String {
    async fn guard(hits: Arc<AtomicUsize>, token: Option<String>) -> Result<Response, StatusCode> {
        if token.as_deref() != Some("Bearer test-token") {
            return Err(StatusCode::UNAUTHORIZED);
        }
        hits.fetch_add(1, Ordering::SeqCst);
        Ok(().into_response())
    }
    let app = axum::Router::new()
        .route(
            "/api/v1/nodes",
            get(
                |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap| async move {
                    guard(
                        hits,
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string),
                    )
                    .await?;
                    Ok::<_, StatusCode>(Json(json!({
                        "code": 0,
                        "msg": "success",
                        "data": {
                            "items": [
                                {"id": "node0001", "status": "online"},
                                {"id": "other001", "status": "online", "client_id": "other"}
                            ],
                            "total": 2
                        }
                    })))
                },
            ),
        )
        .route(
            "/api/v1/tunnels",
            get(
                |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap| async move {
                    guard(
                        hits,
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string),
                    )
                    .await?;
                    Ok::<_, StatusCode>(Json(json!({
                        "code": 0,
                        "msg": "success",
                        "data": {
                            "items": [
                                {"name": "rsiot", "domain": "rsiot-node0001.px.example", "status": "active",
                                 "enabled": true, "node_id": "node0001", "target": "127.0.0.1:20000"},
                                {"name": "foreign", "status": "stopped", "node_id": "other001"}
                            ],
                            "total": 2
                        }
                    })))
                },
            ),
        )
        .with_state(hits);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

async fn test_app(name: &str, config: AppConfig) -> (axum::Router, lux::ServerHandle) {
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
        shutdown: CancellationToken::new(),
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
        config: Arc::new(config),
        history_stats: None,
        history_engine_state: Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    (build_router(state), handle)
}

async fn body_json(resp: Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("json body: {e}; body={}", String::from_utf8_lossy(&bytes)))
}

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app
        .clone()
        .oneshot(builder.body(body).expect("request"))
        .await
        .expect("call app");
    let status = resp.status();
    (status, body_json(resp).await)
}

async fn login(app: &axum::Router) -> String {
    let (status, v) = call(
        app,
        "POST",
        "/api/v1/user/login",
        None,
        Some(json!({"user_id":"admin","pass":"admin"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    v["token"].as_str().expect("token").to_string()
}

fn networking(server_url: String, client_rest: String, token: Option<String>) -> AppConfig {
    AppConfig {
        networking: rs_iot::config::NetworkingConfig {
            enabled: true,
            server_url: Some(server_url),
            client_id: Some("node0001".into()),
            server_token: token,
            client_rest,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// 全链路：secret 写入 → 双探针 running → 隧道投影 → 配置脱敏 → 日志形状。
#[tokio::test]
async fn registry_running_state_probes_tunnels_and_redaction() {
    let client_hits = Arc::new(AtomicUsize::new(0));
    let server_hits = Arc::new(AtomicUsize::new(0));
    let client_base = spawn_mole_client(client_hits.clone()).await;
    let server_base = spawn_mole_server(server_hits.clone()).await;
    let client_rest = client_base.trim_start_matches("http://").to_string();
    let server_url = server_base.clone();
    let (app, handle) = test_app(
        "integration-running",
        networking(server_url, client_rest, Some("secret:mole_token".into())),
    )
    .await;
    let token = login(&app).await;

    // secret 写入（P0：配置面只读，但 secret 走既有 /secret/set）。
    let (status, v) = call(
        &app,
        "POST",
        "/api/v1/secret/set",
        Some(&token),
        Some(json!({"ref":"secret:mole_token","value":"test-token"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");

    // 列表：running + 版本 + 双探针。
    let (status, v) = call(&app, "GET", "/api/v1/integrations", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let items = v["integrations"].as_array().expect("integrations array");
    assert_eq!(items.len(), 1);
    let it = &items[0];
    assert_eq!(it["id"], "mole-reverse-proxy");
    assert_eq!(it["state"], "running", "{it}");
    assert_eq!(it["version"], "1.4.2");
    assert_eq!(it["configured"], true);
    let probes = it["probes"].as_array().unwrap();
    assert_eq!(probes.len(), 2);
    assert!(probes.iter().all(|p| p["state"] == "ok"), "{probes:?}");
    assert_eq!(
        it["security"]["blocking"], true,
        "enable 动作强制 tls/token 门禁"
    );
    assert_eq!(it["security"]["items"][0]["id"], "tls");
    assert_eq!(
        it["security"]["items"][0]["passed"], true,
        "loopback http 为开发例外，不算 TLS 缺失"
    );
    let actions = it["actions"].as_array().unwrap();
    let avail = |id: &str| {
        actions
            .iter()
            .find(|a| a["id"] == id)
            .unwrap_or_else(|| panic!("{id}"))["available"]
            .as_bool()
            .unwrap()
    };
    assert!(avail("enable"), "已配置 + 双探针 ok → enable 可用");
    assert!(avail("check-update"));
    assert!(
        avail("disable"),
        "mock 已有本机隧道 rsiot（node0001）→ disable 可用"
    );
    assert!(!avail("restart"), "delegated 模式不重启 client 进程");
    assert_eq!(it["logs_target"], "integration:mole-reverse-proxy");
    assert!(
        server_hits.load(Ordering::SeqCst) >= 2,
        "server 探针应命中 nodes+tunnels"
    );

    // 详情：manifest 形状 + 配置脱敏（绝不出现 token 明文 / ref）。
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/mole-reverse-proxy",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["manifest"]["schema_version"], 1);
    assert_eq!(v["manifest"]["runtime"]["mode"], "delegated");
    assert_eq!(v["config"]["server_token_configured"], true);
    assert!(
        v["config"].get("server_token").is_none(),
        "token 字段不得回显"
    );
    let raw = v.to_string();
    assert!(
        !raw.contains("test-token") && !raw.contains("mole_token"),
        "凭据泄漏：{raw}"
    );
    assert_eq!(v["status"]["state"], "running");

    // 面板：隧道只读投影（本机节点 node0001 → 本机隧道 mine=true，foreign.mine=false）。
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/mole-reverse-proxy/view/tunnels",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let tunnels = v["tunnels"].as_array().unwrap();
    assert_eq!(tunnels.len(), 2);
    let own = tunnels.iter().find(|t| t["name"] == "rsiot").unwrap();
    assert_eq!(own["mine"], true);
    assert_eq!(own["domain"], "rsiot-node0001.px.example");
    let foreign = tunnels.iter().find(|t| t["name"] == "foreign").unwrap();
    assert_eq!(foreign["mine"], false);
    assert_eq!(v["client_id"], "node0001");
    assert_eq!(v["tunnel_name"], "rsiot");
    assert_eq!(v["expected_host_prefix"], "rsiot-node0001");

    // 日志：按 integration:<id> 过滤，形状 {logs:[...]}（内容可为空）。
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/mole-reverse-proxy/logs?limit=50",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(v["logs"].is_array());
    assert!(v["logs"]
        .as_array()
        .unwrap()
        .iter()
        .all(|l| l["target"] == "integration:mole-reverse-proxy"));

    common::stop_lux(handle).await;
}

/// 关闭态：列表报 disabled，且 **mock client/server 零命中**（默认关零出网）。
#[tokio::test]
async fn disabled_state_makes_zero_outbound_requests() {
    let client_hits = Arc::new(AtomicUsize::new(0));
    let server_hits = Arc::new(AtomicUsize::new(0));
    let client_base = spawn_mole_client(client_hits.clone()).await;
    let server_base = spawn_mole_server(server_hits.clone()).await;
    let mut cfg = networking(
        server_base,
        client_base.trim_start_matches("http://").to_string(),
        Some("secret:mole_token".into()),
    );
    cfg.networking.enabled = false;
    let (app, handle) = test_app("integration-disabled", cfg).await;
    let token = login(&app).await;

    let (status, v) = call(&app, "GET", "/api/v1/integrations", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let it = &v["integrations"][0];
    assert_eq!(it["state"], "disabled");
    assert_eq!(it["probes"][0]["state"], "disabled");
    assert!(it["probes"][0]["summary"]
        .as_str()
        .unwrap()
        .contains("未启用"));
    assert_eq!(
        client_hits.load(Ordering::SeqCst),
        0,
        "关闭态不得探测 client"
    );
    assert_eq!(
        server_hits.load(Ordering::SeqCst),
        0,
        "关闭态不得探测 server"
    );

    // sysstatus.netop：配置态摘要（同样零出网）。
    let (status, v) = call(&app, "GET", "/api/v1/sysstatus", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["netop"]["enabled"], false);
    assert_eq!(v["netop"]["state"], "disabled");
    assert_eq!(v["netop"]["client_id"], "node0001");
    assert_eq!(client_hits.load(Ordering::SeqCst), 0);
    assert_eq!(server_hits.load(Ordering::SeqCst), 0);

    common::stop_lux(handle).await;
}

/// 401 → auth_failed；连接拒绝 → offline；secret 未写入 → not_configured 探针。
#[tokio::test]
async fn probe_failure_states_auth_offline_and_missing_secret() {
    let client_hits = Arc::new(AtomicUsize::new(0));
    let server_hits = Arc::new(AtomicUsize::new(0));
    let client_base = spawn_mole_client(client_hits.clone()).await;
    let server_base = spawn_mole_server(server_hits.clone()).await;
    let client_rest = client_base.trim_start_matches("http://").to_string();

    // ① 错误 token（字面值）→ server 401 → auth_failed。
    let (app, handle) = test_app(
        "integration-auth",
        networking(
            server_base.clone(),
            client_rest.clone(),
            Some("wrong-token".into()),
        ),
    )
    .await;
    let token = login(&app).await;
    let (status, v) = call(&app, "GET", "/api/v1/integrations", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let it = &v["integrations"][0];
    assert_eq!(it["state"], "auth_failed", "{it}");
    let server = it["probes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "server")
        .unwrap();
    assert_eq!(server["state"], "auth_failed");
    assert!(server["summary"].as_str().unwrap().contains("401"));
    common::stop_lux(handle).await;

    // ② secret 未写入 → not_configured（不泄露是否存在于 lux）。
    let (app, handle) = test_app(
        "integration-nosecret",
        networking(
            server_base.clone(),
            client_rest.clone(),
            Some("secret:missing_ref".into()),
        ),
    )
    .await;
    let token = login(&app).await;
    let (status, v) = call(&app, "GET", "/api/v1/integrations", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    let it = &v["integrations"][0];
    assert_eq!(
        it["state"], "degraded",
        "client ok + server not_configured → degraded: {it}"
    );
    let server = it["probes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "server")
        .unwrap();
    assert_eq!(server["state"], "not_configured");
    common::stop_lux(handle).await;

    // ③ 两端黑洞端口 → offline。
    let (app, handle) = test_app(
        "integration-offline",
        networking(
            "http://127.0.0.1:9".into(),
            "127.0.0.1:9".into(),
            Some("secret:none".into()),
        ),
    )
    .await;
    let token = login(&app).await;
    let (status, v) = call(&app, "GET", "/api/v1/integrations", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    let it = &v["integrations"][0];
    assert_eq!(it["state"], "offline", "{it}");
    common::stop_lux(handle).await;
}

/// 写端点委托 provider（PUT 空补丁 200；enable 缺 token → 409）；未知 id / 动作 / 面板 → 404；未鉴权 → 401。
#[tokio::test]
async fn write_endpoints_dispatch_unknown_404_and_auth_401() {
    let client_hits = Arc::new(AtomicUsize::new(0));
    let server_hits = Arc::new(AtomicUsize::new(0));
    let client_base = spawn_mole_client(client_hits).await;
    let server_base = spawn_mole_server(server_hits).await;
    let (app, handle) = test_app(
        "integration-errors",
        networking(
            server_base,
            client_base.trim_start_matches("http://").to_string(),
            None,
        ),
    )
    .await;
    let token = login(&app).await;

    // PUT 空补丁：200 + 脱敏配置回告（server_token 只出 *_configured）。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/mole-reverse-proxy/config",
        Some(&token),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "ok");
    assert!(v["config"].get("server_token").is_none(), "{v}");
    assert_eq!(v["config"]["server_token_configured"], false);

    // enable 缺 server_token → 409 action_rejected（门禁在连接上游之前）。
    let (status, v) = call(
        &app,
        "POST",
        "/api/v1/integrations/mole-reverse-proxy/actions/enable",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["code"], "action_rejected");
    assert_eq!(v["error"]["action"], "enable");

    // 未知动作 id → 404（manifest 校验先于 provider）。
    let (status, v) = call(
        &app,
        "POST",
        "/api/v1/integrations/mole-reverse-proxy/actions/bogus",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["error"]["code"], "not_found");

    for uri in [
        "/api/v1/integrations/nope",
        "/api/v1/integrations/nope/config",
        "/api/v1/integrations/nope/actions/enable",
        "/api/v1/integrations/nope/logs",
        "/api/v1/integrations/mole-reverse-proxy/view/nope",
    ] {
        let method = if uri.ends_with("/config") {
            "PUT"
        } else if uri.contains("/actions/") {
            "POST"
        } else {
            "GET"
        };
        let (status, v) = call(&app, method, uri, Some(&token), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {v}");
        assert_eq!(v["error"]["code"], "not_found", "{uri}");
    }

    for (method, uri) in [
        ("GET", "/api/v1/integrations"),
        (
            "POST",
            "/api/v1/integrations/mole-reverse-proxy/actions/enable",
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("call");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{method} {uri}");
    }

    common::stop_lux(handle).await;
}
