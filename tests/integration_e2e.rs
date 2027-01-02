//! V2B-11/V2B-12/V2B-13 REST e2e：集成注册表 + mole/vnt2 provider（mock 真实提取器）。
//!
//! 覆盖：running（client/server 双探针 + 隧道投影 + 脱敏）、disabled（**零出网**：
//! mock 命中计数不变）、auth_failed（401）、offline（连接拒绝）、写路径委托（PUT 空补丁 /
//! 缺 token 409）、404（未知集成/动作/面板）、401（未鉴权）、`sysstatus.netop` 配置态摘要；
//! vnt2 动作（start/stop/restart 用 JSON body、remove 用 query）与面板/日志（`file_name`
//! query）按 `vnt-web` 真实提取器 mock；另有 opt-in 真机契约冒烟
//! `RS_IOT_VNT2_WEB_ADDR=127.0.0.1:59880 cargo test -j 2 --test integration_e2e vnt2_real_web_contract_smoke`。
#![cfg(feature = "lua-http")]

mod common;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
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
    assert_eq!(items.len(), 2);
    let it = items
        .iter()
        .find(|i| i["id"] == "mole-reverse-proxy")
        .unwrap();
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
    let it = v["integrations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "mole-reverse-proxy")
        .unwrap();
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

    // 关闭态动作零出网：check-update/self-update/restart_tunnel/enable 全部 409，
    // 不得触发 client/server 探针或写请求（rest-api §4.22 默认关承诺）。
    for action in ["check-update", "self-update", "restart_tunnel", "enable"] {
        let (status, v) = call(
            &app,
            "POST",
            &format!("/api/v1/integrations/mole-reverse-proxy/actions/{action}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {v}");
        assert_eq!(v["error"]["code"], "action_rejected", "{action}: {v}");
    }
    assert_eq!(
        client_hits.load(Ordering::SeqCst),
        0,
        "关闭态动作不得访问 client"
    );
    assert_eq!(
        server_hits.load(Ordering::SeqCst),
        0,
        "关闭态动作不得访问 server"
    );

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
    // ref 未写入 → configured=false、enable 不可用、token 门禁未过（UI 不应
    // 误报可启用；此前仅配置面判定，点 enable 才 409）。
    assert_eq!(it["configured"], false, "{it}");
    let actions = it["actions"].as_array().unwrap();
    let enable = actions.iter().find(|a| a["id"] == "enable").unwrap();
    assert_eq!(enable["available"], false, "ref 未写入不得可启用：{enable}");
    assert!(
        enable["reason"].as_str().unwrap().contains("未写入"),
        "{enable}"
    );
    let token_gate = it["security"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "token")
        .unwrap();
    assert_eq!(token_gate["passed"], false, "{token_gate}");
    common::stop_lux(handle).await;

    // ③ 弱凭据（字面短串）→ enable 不可用 + weak_token 门禁未过（R2.1）。
    let (app, handle) = test_app(
        "integration-weak-token",
        networking(
            server_base.clone(),
            client_rest.clone(),
            Some("short".into()),
        ),
    )
    .await;
    let token = login(&app).await;
    let (status, v) = call(&app, "GET", "/api/v1/integrations", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    let it = &v["integrations"][0];
    let actions = it["actions"].as_array().unwrap();
    let enable = actions.iter().find(|a| a["id"] == "enable").unwrap();
    assert_eq!(enable["available"], false, "弱凭据不得可启用：{enable}");
    assert!(
        enable["reason"].as_str().unwrap().contains("过短"),
        "{enable}"
    );
    let weak_gate = it["security"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "weak_token")
        .unwrap();
    assert_eq!(weak_gate["passed"], false, "{weak_gate}");
    common::stop_lux(handle).await;

    // ④ 两端黑洞端口 → offline。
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

    // GET /config 反映覆盖层生效配置：PUT 写 token 后应显示 ***（不是 null）。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/mole-reverse-proxy/config",
        Some(&token),
        Some(json!({"server_token": "overlay-token-1234567890"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (status, v) = call(&app, "GET", "/api/v1/config", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["networking"]["server_token"], "***", "{v}");
    assert!(!v.to_string().contains("overlay-token"), "凭据泄漏：{v}");

    common::stop_lux(handle).await;
}

// ---------- V2B-13：vnt2 provider（mock vnt2_web） ----------

/// mock vnt2_web 的 `FileReq`——与真实 `vnt-web/src/service_http.rs` 同形：
/// start/stop/restart 用 `Json<FileReq>`（缺 body / Content-Type 即 415），
/// peers/routes/logs/config/remove 用 `Query<FileReq>`（缺 `file_name` 即 400）。
/// 提取器不匹配时的拒绝码正是本 e2e 要守卫的契约点（2026-12-26 真机实测）。
#[derive(serde::Deserialize)]
struct Vnt2FileReq {
    file_name: String,
}

/// mock vnt2_web（envelope `{code:0,msg,data}`；Bearer 鉴权 `vnt-token` 放行，
/// 其余 401；记录命中次数证明关闭态零出网）。**提取器与真实实现同形**——
/// 不能再用「query 可有可无 + POST 无 body 也放行」的宽松 mock，否则契约
/// 回归（start/stop/restart 传 query、面板缺 file_name）测不出来。
async fn spawn_vnt2_web(hits: Arc<AtomicUsize>, status: &'static str) -> String {
    async fn guard(hits: Arc<AtomicUsize>, auth: Option<String>) -> Result<Response, StatusCode> {
        match auth {
            // 无 token（loopback 免 token 部署）或正确 token 均放行。
            None => Ok(().into_response()),
            Some(a) if a == "Bearer vnt-token" => Ok(().into_response()),
            _ => Err(StatusCode::UNAUTHORIZED),
        }
        .inspect(|_| {
            hits.fetch_add(1, Ordering::SeqCst);
        })
    }
    let auth = |headers: axum::http::HeaderMap| {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let unauthorized = || {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"code":401,"msg":"Unauthorized"})),
        )
            .into_response()
    };
    let app = axum::Router::new()
        .route(
            "/api/version",
            get(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":"2.0.9"})).into_response()
            }),
        )
        .route(
            "/api/instances",
            get(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":[
                    {"file_name":"default.toml","config_name":"默认","status":status},
                    {"file_name":"office.toml","config_name":"办公室","status":"stopped"}
                ]})).into_response()
            }),
        )
        .route(
            "/api/start",
            post(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap, Json(req): Json<Vnt2FileReq>| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":{"file_name":req.file_name}})).into_response()
            }),
        )
        .route(
            "/api/stop",
            post(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap, Json(req): Json<Vnt2FileReq>| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":{"file_name":req.file_name}})).into_response()
            }),
        )
        .route(
            "/api/restart",
            post(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap, Json(req): Json<Vnt2FileReq>| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":{"file_name":req.file_name}})).into_response()
            }),
        )
        .route(
            "/api/peers",
            get(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap, Query(req): Query<Vnt2FileReq>| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":[
                    {"ip":"10.88.0.9","name":"mock-peer","online":true,"version":"2.0.9","file_name":req.file_name}
                ]})).into_response()
            }),
        )
        .route(
            "/api/routes",
            get(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap, Query(_req): Query<Vnt2FileReq>| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":[
                    {"ip":"10.88.0.9","routes":[{"addr":"udp://1.2.3.4:1","protocol":"udp","metric":1,"rtt":1,"loss_rate":0,"mode":"udp-v4"}]}
                ]})).into_response()
            }),
        )
        .route(
            "/api/instance/config",
            get(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap, Query(req): Query<Vnt2FileReq>| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                // 真实契约：data 是 envelope 内的 JSON 字符串（TOML 文本）。
                Json(json!({"code":0,"msg":"success","data":format!("# mock config for {}\n", req.file_name)})).into_response()
            }),
        )
        .route(
            "/api/instance",
            delete(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap, Query(req): Query<Vnt2FileReq>| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":{"file_name":req.file_name}})).into_response()
            }),
        )
        .route(
            "/api/instance/logs",
            get(move |State(hits): State<Arc<AtomicUsize>>, headers: axum::http::HeaderMap, Query(_req): Query<Vnt2FileReq>| async move {
                if guard(hits, auth(headers)).await.is_err() {
                    return unauthorized();
                }
                Json(json!({"code":0,"msg":"success","data":[
                    {"level":"info","message":"server connected","time":"10:00:01"},
                    {"level":"error","message":"peer timeout","time":"10:00:05"}
                ]})).into_response()
            }),
        );
    let app = app.with_state(hits.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("127.0.0.1:{}", addr.port())
}

fn vnt2_config(web_addr: String, enabled: bool) -> AppConfig {
    AppConfig {
        vnt2: rs_iot::config::Vnt2Config {
            enabled,
            web_addr,
            web_token: None,
            instance: "default.toml".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// vnt2 全链路：running 状态 + manifest 形状 + 动作透传 + secret 脱敏。
#[tokio::test]
async fn vnt2_running_state_actions_and_redaction() {
    let hits = Arc::new(AtomicUsize::new(0));
    let web_addr = spawn_vnt2_web(hits.clone(), "running").await;
    let (app, handle) = test_app("vnt2-running", vnt2_config(web_addr.clone(), true)).await;
    let token = login(&app).await;

    // 列表：两个 provider（mole disabled + vnt2 running）。
    let (status, v) = call(&app, "GET", "/api/v1/integrations", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let items = v["integrations"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let it = items.iter().find(|i| i["id"] == "vnt2").unwrap();
    assert_eq!(it["state"], "running", "{it}");
    assert_eq!(it["version"], "2.0.9");
    assert_eq!(it["runtime_mode"], "remote");
    assert!(
        it["security"]["items"][0]["passed"].as_bool().unwrap(),
        "loopback 门禁过"
    );

    // 详情：无 check-update 动作（D4）；config 脱敏。
    let (status, v) = call(&app, "GET", "/api/v1/integrations/vnt2", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    let actions = v["manifest"]["actions"].as_array().unwrap();
    assert!(actions
        .iter()
        .all(|a| !a["id"].as_str().unwrap().contains("update")));
    assert_eq!(v["config"]["web_token_configured"], false);
    assert_eq!(v["config"]["instance"], "default.toml");

    // 动作透传（start → envelope 解包后成功）。
    let (status, v) = call(
        &app,
        "POST",
        "/api/v1/integrations/vnt2/actions/start",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["action"], "start");
    assert!(v["summary"].as_str().unwrap().contains("start 完成"));
    // start 必须以 JSON body 传 file_name（真实 vnt2_web 用 `Json<FileReq>`；
    // query-only 会被 415 拒）——mock 原样回显，据此锁定请求形态。
    assert_eq!(
        v["result"]["file_name"], "default.toml",
        "start 动作应以 JSON body 携带 file_name：{v}"
    );

    // 面板：peers/routes/config 必须带 `?file_name=`（真实 vnt2_web 用
    // `Query<FileReq>`，缺参即 400）；config 面板须解 envelope 取 data 字符串。
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/vnt2/view/peers",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["peers"][0]["name"], "mock-peer");
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/vnt2/view/routes",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(v["routes"].is_array(), "{v}");
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/vnt2/view/config",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["config_toml"], "# mock config for default.toml\n");

    // 日志归一化（V2B-14）：探针按 file_name 拉 `/api/instance/logs` 入日志环。
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/vnt2/logs?limit=50",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let logs = v["logs"].as_array().expect("logs array");
    // 列表 + 详情两次 status 都会拉同一批日志；去重后日志环应恰好 2 条
    // （修复前每次轮询都会重复灌入，很快挤掉真实日志）。
    assert_eq!(logs.len(), 2, "探针日志须按 (time,level,message) 去重：{v}");
    assert!(
        logs.iter().all(|l| l["target"] == "integration:vnt2"),
        "{v}"
    );

    // 未鉴权（401 → auth_failed）。
    let mut cfg = vnt2_config(web_addr.clone(), true);
    cfg.vnt2.web_token = Some("wrong-token".into());
    drop(app);
    common::stop_lux(handle).await;
    let (app, handle) = test_app("vnt2-auth", cfg).await;
    let token = login(&app).await;
    let (status, v) = call(&app, "GET", "/api/v1/integrations/vnt2", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["status"]["state"], "auth_failed", "{v}");
    common::stop_lux(handle).await;
}

/// vnt2 关闭态零出网 + 未鉴权 REST 401。
#[tokio::test]
async fn vnt2_disabled_zero_outbound() {
    let hits = Arc::new(AtomicUsize::new(0));
    let web_addr = spawn_vnt2_web(hits.clone(), "running").await;
    let cfg = vnt2_config(web_addr.clone(), false);
    let (app, handle) = test_app("vnt2-disabled", cfg).await;
    let token = login(&app).await;

    let (status, v) = call(&app, "GET", "/api/v1/integrations", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    let it = v["integrations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "vnt2")
        .unwrap();
    assert_eq!(it["state"], "disabled", "{it}");
    // configured = 必填配置齐套（loopback web_addr + 合法 instance），与 enabled 无关。
    assert_eq!(
        it["configured"], true,
        "关闭态但配置齐套应为 configured=true：{it}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0, "关闭态零出网");

    // 关闭态零出网（ADR §3）：面板回空态、动作 409，mock 命中数必须仍为 0。
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/vnt2/view/peers",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(v["unavailable"].is_string(), "关闭态面板应为空态：{v}");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "关闭态面板不得出网");

    let (status, v) = call(
        &app,
        "POST",
        "/api/v1/integrations/vnt2/actions/start",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "关闭态动作应 409：{v}");
    assert_eq!(v["error"]["code"], "action_rejected", "{v}");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "关闭态动作不得出网");

    // 未鉴权 401（纯文本 body，直接断言状态码）。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/integrations/vnt2")
                .header(header::AUTHORIZATION, "Bearer bad")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    common::stop_lux(handle).await;
}

/// vnt2 PUT config：写 secret ref + 覆盖层生效 + 未知键拒绝 + web_token 不回显；
/// **校验先于写盘**——非法 PUT（非 loopback / `clear_enabled`）必须 400 且
/// overlay 与 secret 均零副作用。
#[tokio::test]
async fn vnt2_config_write_and_redaction() {
    let (app, handle) = test_app("vnt2-config", vnt2_config("127.0.0.1:9".into(), false)).await;
    let token = login(&app).await;

    // ① 先写合法基础配置（无 token）。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/vnt2/config",
        Some(&token),
        Some(json!({"enabled": true, "web_addr": "127.0.0.1:19199"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["config"]["enabled"], true);
    assert_eq!(v["config"]["web_addr"], "127.0.0.1:19199");
    assert_eq!(v["config"]["web_token_configured"], false);

    // ② 非法 PUT（非 loopback + 带明文 token）→ 400，且**零副作用**：
    //    overlay 未被污染、secret 未写入（此前先写后校验会两处都落盘）。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/vnt2/config",
        Some(&token),
        Some(json!({"web_addr": "10.1.2.3:19099", "web_token": "should-not-persist"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"]["code"], "validation_failed");
    let (status, v) = call(&app, "GET", "/api/v1/integrations/vnt2", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        v["config"]["web_addr"], "127.0.0.1:19199",
        "非法 PUT 不得覆盖 web_addr：{v}"
    );
    assert_eq!(
        v["config"]["web_token_configured"], false,
        "非法 PUT 不得写入 secret：{v}"
    );
    assert!(
        !v.to_string().contains("should-not-persist"),
        "凭据泄漏：{v}"
    );

    // ③ `clear_enabled`（不存在的清空形态）→ 400，不得静默写入覆盖层。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/vnt2/config",
        Some(&token),
        Some(json!({"clear_enabled": true})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    let (status, v) = call(&app, "GET", "/api/v1/integrations/vnt2", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["config"]["enabled"], true, "clear_enabled 不得生效：{v}");

    // ④ 合法 PUT（带 token）→ 200，明文不回显。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/vnt2/config",
        Some(&token),
        Some(json!({"web_token": "plain-vnt-secret"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["config"]["web_token_configured"], true);
    assert!(v["config"].get("web_token").is_none(), "明文不回显");
    assert!(!v.to_string().contains("plain-vnt-secret"), "凭据泄漏：{v}");

    // ⑤ 未知键 400。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/vnt2/config",
        Some(&token),
        Some(json!({"bogus_key": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"]["code"], "validation_failed");

    // ⑥ 非 loopback 400（单独，仍须零副作用）。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/vnt2/config",
        Some(&token),
        Some(json!({"web_addr": "10.1.2.3:19099"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");

    // ⑦ 读回：web_token_configured=true、明文/ref 不出现、web_addr 未被改写。
    let (status, v) = call(&app, "GET", "/api/v1/integrations/vnt2", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["config"]["web_token_configured"], true);
    assert_eq!(v["config"]["web_addr"], "127.0.0.1:19199");
    assert!(!v.to_string().contains("plain-vnt-secret"));

    // ⑧ GET /config 反映生效配置（覆盖层）且 secret 掩码为 ***（非 null）。
    let (status, v) = call(&app, "GET", "/api/v1/config", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["vnt2"]["web_addr"], "127.0.0.1:19199");
    assert_eq!(v["vnt2"]["web_token"], "***", "{v}");
    assert!(!v.to_string().contains("plain-vnt-secret"));

    // ⑨ clear_web_token=true 清除 secret（显式白名单形态），configured 回 false。
    let (status, v) = call(
        &app,
        "PUT",
        "/api/v1/integrations/vnt2/config",
        Some(&token),
        Some(json!({"clear_web_token": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["config"]["web_token_configured"], false, "{v}");
    let (status, v) = call(&app, "GET", "/api/v1/config", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(v["vnt2"]["web_token"].is_null(), "{v}");

    common::stop_lux(handle).await;
}

/// 真实 vnt2_web 契约冒烟（opt-in：`RS_IOT_VNT2_WEB_ADDR=127.0.0.1:59880`）。
///
/// 只读探针 + 对**不存在**的实例名做 start/stop/restart（真实 handler 在文件
/// 存在性校验阶段返回 code=-1，无状态变更），验证 rs-iot 的 HTTP 形态与真实
/// 提取器一致：start/stop/restart 必须 JSON body，面板/日志必须 query
/// `file_name`。未设环境变量时直接跳过（不依赖本机服务）。
#[tokio::test]
async fn vnt2_real_web_contract_smoke() {
    let Ok(web_addr) = std::env::var("RS_IOT_VNT2_WEB_ADDR") else {
        eprintln!("skip: RS_IOT_VNT2_WEB_ADDR 未设置（真实 vnt2_web 契约冒烟为 opt-in）");
        return;
    };
    let cfg = AppConfig {
        vnt2: rs_iot::config::Vnt2Config {
            enabled: true,
            web_addr,
            web_token: None,
            instance: format!("contract-nonexistent-{}.toml", std::process::id()),
            ..Default::default()
        },
        ..Default::default()
    };
    let (app, handle) = test_app("vnt2-real-contract", cfg).await;
    let token = login(&app).await;

    // 探针：version/instances 可达；目标实例不在列表 → degraded（不是 unavailable）。
    let (status, v) = call(&app, "GET", "/api/v1/integrations/vnt2", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let state = v["status"]["state"].as_str().unwrap_or("");
    if state == "auth_failed" {
        eprintln!("skip: vnt2_web 开启了 --auth-strict，需配置 web_token 后重试");
        common::stop_lux(handle).await;
        return;
    }
    assert_ne!(state, "unavailable", "loopback 配置应通过校验：{v}");

    // 面板：真实 vnt2_web 对不存在实例返回 code=-1「VNT not running」→ 空态 200。
    for panel in ["peers", "routes"] {
        let (status, v) = call(
            &app,
            "GET",
            &format!("/api/v1/integrations/vnt2/view/{panel}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{panel}: {v}");
        assert!(
            v[panel].is_array() || v["unavailable"].is_string(),
            "{panel}: {v}"
        );
    }
    let (status, v) = call(
        &app,
        "GET",
        "/api/v1/integrations/vnt2/view/config",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(
        v["config_toml"].is_string() || v["unavailable"].is_string(),
        "{v}"
    );

    // 动作：JSON body 应到达真实 handler（文件存在性校验 → code=-1 业务错误），
    // 而不是提取器层的 415；对不存在实例操作无副作用。
    for action in ["start", "stop", "restart"] {
        let (status, v) = call(
            &app,
            "POST",
            &format!("/api/v1/integrations/vnt2/actions/{action}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{action}: {v}");
        assert_eq!(v["error"]["code"], "upstream_error", "{action}: {v}");
        let message = v["error"]["message"].as_str().unwrap_or("");
        assert!(
            !message.contains("415") && !message.contains("400"),
            "{action} 请求形态仍未被真实 vnt2_web 接受：{message}"
        );
    }

    common::stop_lux(handle).await;
}
