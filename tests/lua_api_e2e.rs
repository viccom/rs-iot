//! M7 Lua REST 端点集成测：stats 读 stat / reload 404 / scripts 列表形状 / JWT 保护；
//! V2B-7 脚本摘要（`?detail=1`）/ V2B-8 保存前校验（`/lua/script/validate`）。
//! spec §13 + §4。仿 api_flow.rs（router oneshot + JWT token）。

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::db::stat::InstanceStat;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::Hwid;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// 构造带（可选）预写 stat 的 app。
async fn app_with(
    stat_inst: &str,
    config: rs_iot::config::AppConfig,
) -> (axum::Router, lux::ServerHandle) {
    let data_dir = common::unique_test_data_dir("lua-api");
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    if !stat_inst.is_empty() {
        // vm_restart_count / script_version 走 extra（M4 InstanceStat flatten 透传）。
        let mut extra = serde_json::Map::new();
        extra.insert("vm_restart_count".into(), serde_json::json!(1));
        extra.insert("script_version".into(), serde_json::json!("deadbeef"));
        let stat = InstanceStat {
            status: "running".into(),
            tick_count: 3,
            fail_count: 0,
            last_activity_ts: 99,
            last_activity_duration_ms: 5,
            last_err: String::new(),
            extra,
        };
        rs_iot::db::stat::write(&client, stat_inst, &stat)
            .await
            .expect("write stat");
    }
    let shutdown = CancellationToken::new();
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown,
        ctl_registry: CtlRegistry::new(std::sync::Arc::new(
            rs_iot::process_metrics::ProcessMetrics::new(),
        )),
        bridge_registry: BridgeRegistry::new(),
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
        config: rs_iot::config::shared(config),
        config_path: None,
        history_stats: None,
        history_engine_state: std::sync::Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: std::sync::Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    (build_router(state), handle)
}

async fn app_with_stat(stat_inst: &str) -> (axum::Router, lux::ServerHandle) {
    app_with(stat_inst, rs_iot::config::AppConfig::default()).await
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
                .expect("req"),
        )
        .await
        .expect("call");
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    serde_json::from_slice::<serde_json::Value>(&bytes).expect("json")["token"]
        .as_str()
        .expect("token")
        .to_string()
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

#[tokio::test]
async fn stats_returns_written_stat() {
    let (app, handle) = app_with_stat("lua-api").await;
    let token = login_token(&app).await;
    // 实例指标已统一到 /api/v1/inst/stats（M4）；health 字段承载 InstanceStat。
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/inst/stats?inst_id=lua-api")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(json["health"]["status"], "running");
    assert_eq!(json["health"]["tick_count"], 3);
    assert_eq!(json["health"]["script_version"], "deadbeef");
    common::stop_lux(handle).await;
}

#[tokio::test]
async fn stats_missing_health_is_null() {
    let (app, handle) = app_with_stat("").await;
    let token = login_token(&app).await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/inst/stats?inst_id=nonexist")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    // 统一端点恒返 {inst_id, app_code, host_kind, state, health}；无 stat 时 health=null。
    assert!(
        json["health"].is_null(),
        "无 stat 时 health 应为 null，得到 {json}"
    );
    common::stop_lux(handle).await;
}

#[tokio::test]
async fn stats_requires_token() {
    let (app, handle) = app_with_stat("").await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/inst/stats?inst_id=x")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    common::stop_lux(handle).await;
}

#[tokio::test]
async fn reload_unknown_instance_404() {
    let (app, handle) = app_with_stat("").await;
    let token = login_token(&app).await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/lua/reload?inst_id=nonexist")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    common::stop_lux(handle).await;
}

#[tokio::test]
async fn scripts_returns_list_shape() {
    let (app, handle) = app_with_stat("").await;
    let token = login_token(&app).await;
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/lua/scripts")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert!(json["scripts"].is_array(), "返回 {{ scripts: [...] }}");
    common::stop_lux(handle).await;
}

/// 唯一临时脚本根（摘要/校验用例各自隔离；返回 (root, handle 保活标记)）。
fn temp_scripts(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rsiot-lua-api-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

async fn post_json(
    app: &axum::Router,
    token: &str,
    uri: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .expect("req"),
        )
        .await
        .expect("call");
    let status = resp.status();
    (status, body_json(resp).await)
}

/// V2B-7：`?detail=1` 一次返回角色 / 版本数 / 最新版本 ts / 引用实例 / 托管标记；
/// 非 detail 列表形状不变（向后兼容）。
#[tokio::test]
async fn scripts_detail_summary_without_n_plus_1() {
    let scripts = temp_scripts("detail");
    std::fs::create_dir_all(scripts.join("tA/versions")).unwrap();
    std::fs::write(
        scripts.join("tA/main.lua"),
        "-- @role collector\nfunction collect() return {} end",
    )
    .unwrap();
    std::fs::write(scripts.join("tA/versions/1700000001.lua"), "old").unwrap();
    std::fs::write(scripts.join("tA/versions/1700000000.lua"), "older").unwrap();
    std::fs::create_dir_all(scripts.join("tB")).unwrap();
    std::fs::write(scripts.join("tB/main.lua"), "function collect() end").unwrap();

    let config = rs_iot::config::AppConfig {
        lua_scripts_root: scripts.to_string_lossy().to_string(),
        ..Default::default()
    };
    let (app, handle) = app_with("", config).await;
    // 引用 tA 的 luaClient 实例 + 一个无关实例（不计入 tA 的 referenced_by）。
    for (inst_id, script) in [("inst_summary", "tA"), ("inst_other", "zzz")] {
        let cfg = serde_json::json!({
            "inst_id": inst_id,
            "inst_name": inst_id,
            "app_code": "luaClient",
            "app_type": "south",
            "app_config": {"script": script, "scripts_root": scripts.to_string_lossy()},
            "devices": []
        });
        rs_iot::db::instances::set_raw(&handle.client(), inst_id, &cfg.to_string())
            .await
            .unwrap();
    }
    let token = login_token(&app).await;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/lua/scripts?detail=1")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    let items = json["scripts"].as_array().expect("scripts array");
    let a = items.iter().find(|s| s["name"] == "tA").expect("tA");
    assert_eq!(a["role"], "collector");
    assert_eq!(a["version_count"], 2);
    assert_eq!(a["latest_ts"], 1_700_000_001u64, "最新版本 ts");
    assert_eq!(a["referenced_by"], serde_json::json!(["inst_summary"]));
    assert_eq!(a["managed"], false);
    let b = items.iter().find(|s| s["name"] == "tB").expect("tB");
    assert!(b["role"].is_null(), "未声明 @role → null");
    assert_eq!(b["version_count"], 0);
    assert!(b["latest_ts"].is_null());
    assert_eq!(b["referenced_by"], serde_json::json!([]));

    // 非 detail 形状零变化：字符串数组。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/lua/scripts")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("call");
    let json = body_json(resp).await;
    assert!(json["scripts"][0].is_string(), "{json}");

    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}

/// V2B-8：validate 仅编译不执行——顶层死循环不影响返回；语法错误带行号；
/// 契约缺失只是 warning；请求非法走统一错误信封。
#[tokio::test]
async fn validate_script_compiles_without_executing_and_maps_errors() {
    let scripts = temp_scripts("validate");
    std::fs::create_dir_all(scripts.join("saved")).unwrap();
    std::fs::write(
        scripts.join("saved/main.lua"),
        "-- @role collector\nfunction collect() return {} end",
    )
    .unwrap();
    let config = rs_iot::config::AppConfig {
        lua_scripts_root: scripts.to_string_lossy().to_string(),
        ..Default::default()
    };
    let (app, handle) = app_with("", config).await;
    let token = login_token(&app).await;

    // 顶层 while true：若误执行会挂死；只编译则 200 + ok。
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({
            "content": "-- @role collector\nwhile true do end\nfunction collect() end"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["role"], "collector");
    assert_eq!(body["errors"], serde_json::json!([]));

    // 语法错误 → ok=false + 行号。
    let (_, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({"content": "-- @role collector\nfunction collect( end"}),
    )
    .await;
    assert_eq!(body["ok"], false, "{body}");
    assert_eq!(body["errors"][0]["line"], 2, "{body}");

    // 契约缺失 → warning 不阻断。
    let (_, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({"content": "-- @role transform\nreturn {}"}),
    )
    .await;
    assert_eq!(body["ok"], true, "{body}");
    assert!(
        body["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().is_some_and(|s| s.contains("on_timer"))),
        "{body}"
    );

    // name-only：校验磁盘上已保存的脚本。
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({"name": "saved"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["role"], "collector");

    // 400：kind 非法 / content 与 name 均缺 / 路径非法；404：文件不存在。
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({"content": "x", "kind": "bogus"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "validation_failed");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "validation_failed");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({"name": "../escape"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "validation_failed");
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({"name": "missing"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");

    // 413：name 读取磁盘源码超 2 MiB → handler 先看元数据拒绝（不读入内存）。
    std::fs::create_dir_all(scripts.join("oversized")).unwrap();
    std::fs::write(
        scripts.join("oversized/main.lua"),
        "x".repeat(2 * 1024 * 1024 + 1),
    )
    .unwrap();
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({"name": "oversized"}),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(body["error"]["code"], "payload_too_large");

    // content 超 2 MiB（路由 body 上限放宽到 20 MiB，让 handler 给统一信封）。
    let (status, body) = post_json(
        &app,
        &token,
        "/api/v1/lua/script/validate",
        serde_json::json!({"content": "x".repeat(2 * 1024 * 1024 + 1)}),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(body["error"]["code"], "payload_too_large");

    // 无 JWT → 401。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/lua/script/validate")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"content":"x"}"#))
                .expect("req"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}
