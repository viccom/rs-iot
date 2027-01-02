//! luaTransform 端到端（阶段 C T7：Source 订阅型薄壳，Q19 三薄插件之三）。
//!
//! - 正向生命周期：lux 写 transform 实例（`app_type=South`/`app_code=luaTransform`）
//!   → REST startinst（South→start_source 分发）→ Running → on_timer 真跑（kv
//!   计数 ≥1）→ `/inst/stats` 有 stat → stopinst → Stopped。
//! - 能力包断言（§5.2 矩阵 transform 列，T4 e2e 面）：脚本顶层 assert 探针——
//!   ctx 无 `request`/`transport`/`send_command`/`http_get`（C1/C3/C5 裁剪）、
//!   有 `set_value`/`kv_get`/`kv_set`/`secret_get`（C0/C2/C4）。探针失败 → 脚本
//!   加载失败 → 实例不进 Running（下方生命周期断言兜红；照 luaNorth e2e 探针模式）。
//! - 订阅路径：真实 EventBus 发布 Rtdata 事件 → 宿主模式过滤（"dev1.temp*"/"dev2"）
//!   → `on_rtdata(devid,tag,value)` 逐点回调（kv 落痕）+ 非命中点/非订阅 dev 不投递
//!   + 非 Rtdata 事件（startinst 的 State 事件同总线流经）被忽略。
//! - manifest 契约：`@role transform` 缺 `on_timer`/`on_rtdata` → 启动拒载（warn +
//!   不进 Running；run 提前返回 → supervisor 标 Failed，T5 契约的 e2e 面）。
//! - 自环防护（T8 硬性验收，Q6）：真实链路（hub → pipeline 50ms 攒批 → publish
//!   Rtdata 回 EventBus）——实例订阅自身会写的 tag，`set_value` 产出回流不触发自身
//!   `on_rtdata`（kv 计数稳定）；跨实例不误伤（A 写 → B 订阅收到，防护 per-instance）。
//! - agg-filter 示例实测（T9 硬性验收——「一个清洗/聚合脚本上线」）：读
//!   `examples/lua-scripts/agg-filter/main.lua` 文件本体（非内嵌副本，防示例与实现
//!   漂移），真实链路跑通野点剔除 + 滑动窗口均值（kv cfg_window 可配窗口大小）。

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::event_bus::{EventBus, EventPayload, RtdataSample};
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::{InstState, InstanceManager};
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{AppType, HostKind, Hwid, InstConfig, PluginName, Sample, SampleValue};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// 南向（Source）transform 实例配置。
async fn transform_inst(
    id: &str,
    app_code: &str,
    app_config: serde_json::Value,
    client: &lux::EmbeddedClient,
) -> InstConfig {
    // M-2：绑定设备注册隐式模型+devreg（luaTransform/luaClient 纯软，tag 由脚本产出）。
    let bindings = common::register_devices_as_models(
        client,
        id,
        app_code,
        vec![rs_iot::types::DeviceSpec {
            label: id.into(),
            value: id.into(),
            children: vec![],
            slave_id: None,
        }],
    )
    .await;
    InstConfig {
        inst_id: id.into(),
        inst_name: id.into(),
        app_code: PluginName::new(app_code),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    }
}

/// 构造测试 HostContext（照 `lua_north_e2e.rs` 模式；event_bus 参数化——订阅路径
/// 用真实总线，生命周期测试用 dummy）。
fn test_ctx(client: lux::EmbeddedClient, event_bus: EventBus) -> HostContext {
    HostContext {
        rtdata_lux: client.clone(),
        lux: client,
        hwid: Hwid::new("it-hwid"),
        shutdown: CancellationToken::new(),
        ctl_registry: CtlRegistry::new(Arc::new(rs_iot::process_metrics::ProcessMetrics::new())),
        bridge_registry: BridgeRegistry::new(),
        metrics: Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: event_bus,
        history: None,
    }
}

/// 真实 axum app（lux + bootstrap + mgr，照 `lua_north_e2e.rs` 模式），附 mgr 供
/// 运行态断言。event_bus 同时进 HostContext（transform 订阅面）与 AppState（SSE）。
async fn test_app(
    tag: &str,
    event_bus: EventBus,
) -> (
    axum::Router,
    Arc<InstanceManager>,
    lux::ServerHandle,
    lux::EmbeddedClient,
) {
    let data_dir = common::test_data_dir(tag);
    // 复审 P2-5：先清历史残留（同机重跑时 kv 残留会致精确断言假绿/假红——
    // real_chain 先例；tag 按测试隔离，并行安全）。
    let _ = std::fs::remove_dir_all(&data_dir);
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

    let (hub_tx, _hub_rx) = mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(
        test_ctx(client.clone(), event_bus.clone()),
        hub_tx,
    ));
    let state = AppState {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        mgr: mgr.clone(),
        hwid: Hwid::new("it-hwid"),
        jwt_secret: "test-secret-0123456789abcdef".into(),
        version: "itest",
        metrics: Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        log_ringbuffer: Arc::new(rs_iot::log_ringbuffer::LogRingBuffer::new(2000)),
        event_bus,
        config: rs_iot::config::shared(rs_iot::config::AppConfig::default()),
        config_path: None,
        history_stats: None,
        history_engine_state: Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: std::sync::Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    (build_router(state), mgr, handle, client)
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("read body");
    String::from_utf8_lossy(&bytes).to_string()
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).expect("json body")
}

/// login 拿 JWT（startinst/inst/stats 不在白名单）。
async fn login_token(app: axum::Router) -> String {
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"user_id":"admin","pass":"admin"}"#))
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    body_json(resp).await["token"]
        .as_str()
        .expect("token")
        .to_string()
}

/// 经 REST 写入实例配置（`inst/set`，startinst 从 lux HGET 读回——与生产同数据源）。
async fn inst_set(app: axum::Router, token: &str, inst: &InstConfig) {
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/inst/set")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_string(&serde_json::json!({
                        "inst_id": inst.inst_id.as_str(),
                        "object": serde_json::to_value(inst).expect("serialize"),
                    }))
                    .expect("json"),
                ))
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK, "CRUD set 应接受 South 配置");
    assert_eq!(body_json(resp).await["status"], "ok");
}

/// REST startinst / stopinst。
async fn start_inst(app: axum::Router, token: &str, inst_id: &str) -> axum::response::Response {
    app.oneshot(
        Request::builder()
            .method("POST")
            .uri("/api/v1/startinst")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!(r#"{{"inst_id":"{inst_id}"}}"#)))
            .expect("request"),
    )
    .await
    .expect("call app")
}

async fn stop_inst(app: axum::Router, token: &str, inst_id: &str) {
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/stopinst")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"inst_id":"{inst_id}"}}"#)))
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
}

/// 读脚本侧 kv（`ctx:kv_set` 落 lux `luakv:<inst>`；JSON 字符串带引号剥掉）。
async fn kv_str(client: &lux::EmbeddedClient, inst_id: &str, key: &str) -> Option<String> {
    rs_iot::db::luakv::get(client, inst_id, key)
        .await
        .expect("luakv get")
        .map(|s| s.trim_matches('"').to_string())
}

/// transform 最小脚本：manifest 头（on_timer/on_rtdata any-of 取 on_timer 满足）+
/// 顶层能力探针（§5.2 矩阵 transform 列：C1/C3/C5 ✗、C0/C2/C4 ✓）+ on_timer kv
/// 计数（生命周期测试断言 ≥1，证明 on_timer 真跑）。
const TIMER_SCRIPT: &str = r#"
-- @role transform
-- 能力包探针（§5.2 矩阵 transform 列）：C1/C3/C5 不注入；C0/C2/C4 在。
assert(ctx.request == nil, "transform ctx 应无 request（C1 裁剪）")
assert(ctx.transport == nil, "transform ctx 应无 transport（C1 裁剪）")
assert(ctx.send_command == nil, "transform ctx 应无 send_command（C3 裁剪）")
assert(ctx.http_get == nil, "transform ctx 应无 http_get（C5 裁剪）")
assert(type(ctx.set_value) == "function", "transform ctx 应有 set_value")
assert(type(ctx.kv_get) == "function", "transform ctx 应有 kv_get")
assert(type(ctx.kv_set) == "function", "transform ctx 应有 kv_set")
assert(type(ctx.secret_get) == "function", "transform ctx 应有 secret_get")
function on_timer()
  local n = (ctx:kv_get("ticks") or 0) + 1
  ctx:kv_set("ticks", n)
end
"#;

/// 正向生命周期（T7）：lux 写实例 → startinst（South→start_source 分发）→ Running
///（含能力探针全过）→ on_timer 周期回调真跑（kv ticks ≥1）→ `/inst/stats` 有
/// stat（script_version 已埋）→ stopinst → Stopped（退出 flush status=stopped）。
#[tokio::test]
async fn transform_lifecycle_running_stats_stop() {
    let (app, mgr, handle, client) = test_app("lua_transform_t7", EventBus::dummy()).await;
    let token = login_token(app.clone()).await;

    // 临时脚本目录（transform 最小契约 + 能力探针 + on_timer 计数）。
    let scripts = std::env::temp_dir().join(format!("lua-transform-{}", std::process::id()));
    let script_dir = scripts.join("t1");
    std::fs::create_dir_all(&script_dir).expect("mkdir");
    std::fs::write(script_dir.join("main.lua"), TIMER_SCRIPT).expect("write");

    let inst = transform_inst(
        "transform-1",
        "luaTransform",
        serde_json::json!({
            "script": "t1",
            "period": 1,
            "scripts_root": scripts.to_str().expect("utf8"),
        }),
        &client,
    )
    .await;
    inst_set(app.clone(), &token, &inst).await;

    // 启动（South→start_source 分发；脚本探针/dry-run 任一失败 → 不进 Running）。
    let resp = start_inst(app.clone(), &token, "transform-1").await;
    assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
    // 留 300ms 让潜在拒载（探针失败/dry-run 失败）先翻 Failed，再锁 Running。
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        mgr.status().get("transform-1"),
        Some(&InstState::Running),
        "luaTransform 实例应 Running（含能力探针 + manifest 契约全过）: {:?}",
        mgr.status()
    );

    // on_timer 真跑：period=1s（首 tick 带 jitter 相位 <1s），轮询 kv ticks ≥1。
    let mut ticks: i64 = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while std::time::Instant::now() < deadline {
        if let Some(s) = kv_str(&handle.client(), "transform-1", "ticks").await {
            if let Ok(n) = s.parse::<i64>() {
                ticks = n;
                if n >= 1 {
                    break;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    assert!(ticks >= 1, "on_timer 应周期执行（kv ticks 实测 {ticks}）");

    // /inst/stats：state=running + health（stat:<inst> 已写）+ script_version 已埋。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/inst/stats?inst_id=transform-1")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call app");
    assert_eq!(resp.status(), StatusCode::OK);
    let stats = body_json(resp).await;
    assert_eq!(stats["state"], "running", "/inst/stats state 应 running");
    let health = &stats["health"];
    assert!(health.is_object(), "/inst/stats 应有 health");
    assert_eq!(health["status"], "running");
    let sv = health["script_version"].as_str().unwrap_or("");
    assert!(
        !sv.is_empty() && sv != "unknown",
        "script_version 已埋：{sv}"
    );

    // 停止 → Stopped；退出路径 tracker flush → stat status=stopped。
    stop_inst(app.clone(), &token, "transform-1").await;
    assert_eq!(
        mgr.status().get("transform-1"),
        Some(&InstState::Stopped),
        "stopinst 后应 Stopped: {:?}",
        mgr.status()
    );
    let stat = rs_iot::db::stat::read(&handle.client(), "transform-1")
        .await
        .expect("read stat")
        .expect("stat 应在（退出 flush）");
    assert_eq!(stat.status, "stopped", "退出路径应 flush status=stopped");

    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}

/// V2B-9：手动 `POST /lua/reload` 覆盖 luaTransform（此前端点仅接受 luaClient）：
/// 运行中实例 reload → 200 且 stop+start 后仍 Running；非 Lua 实例 → 400 并点名 app_code。
#[tokio::test]
async fn manual_reload_covers_lua_transform_and_rejects_non_lua() {
    let (app, mgr, handle, client) = test_app("lua_transform_reload", EventBus::dummy()).await;
    let token = login_token(app.clone()).await;

    let scripts = std::env::temp_dir().join(format!("lua-transform-rd-{}", std::process::id()));
    std::fs::create_dir_all(scripts.join("t_reload")).expect("mkdir");
    std::fs::write(scripts.join("t_reload/main.lua"), TIMER_SCRIPT).expect("write");

    let inst = transform_inst(
        "transform-reload",
        "luaTransform",
        serde_json::json!({
            "script": "t_reload",
            "period": 1,
            "scripts_root": scripts.to_str().expect("utf8"),
        }),
        &client,
    )
    .await;
    inst_set(app.clone(), &token, &inst).await;
    let resp = start_inst(app.clone(), &token, "transform-reload").await;
    assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        mgr.status().get("transform-reload"),
        Some(&InstState::Running)
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/lua/reload?inst_id=transform-reload")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
    assert_eq!(body_json(resp).await["status"], "ok");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        mgr.status().get("transform-reload"),
        Some(&InstState::Running),
        "reload = stop+start，应重新进入 Running: {:?}",
        mgr.status()
    );

    // 非 Lua 实例（dataSim，未启动）→ 400，文案点名 app_code。
    let sim = transform_inst(
        "sim-reload",
        "dataSim",
        serde_json::json!({"period": 1}),
        &client,
    )
    .await;
    inst_set(app.clone(), &token, &sim).await;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/lua/reload?inst_id=sim-reload")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("call");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let text = body_text(resp).await;
    assert!(
        text.contains("not a lua instance") && text.contains("dataSim"),
        "{text}"
    );

    stop_inst(app.clone(), &token, "transform-reload").await;
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}

/// 组 Rtdata 事件样本（dev → [(tag, value)]）。
fn rtdata_sample(devid: &str, vals: &[(&str, SampleValue)]) -> RtdataSample {
    RtdataSample {
        devid: devid.into(),
        values: vals
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        quality: BTreeMap::new(),
        ts: 1_700_000_000,
    }
}

/// 订阅路径（Q6 宿主过滤 + on_rtdata 逐点回调）：真实 EventBus 发布 Rtdata →
/// `subscribe=["dev1.temp*","dev2"]` 命中点回调（kv 落痕）——dev1.temp ✓、dev2.p ✓；
/// dev1.hum（tag glob 不中）/ dev3.x（dev 不订阅）不投递。非 Rtdata 事件（startinst
/// 的 State 事件同总线流经）被忽略（实例存活即证明）。
#[tokio::test]
async fn transform_on_rtdata_matching_and_filtered() {
    let event_bus = EventBus::new(64);
    let (app, mgr, handle, client) = test_app("lua_transform_rtdata", event_bus.clone()).await;
    let token = login_token(app.clone()).await;

    let scripts = std::env::temp_dir().join(format!("lua-transform-rt-{}", std::process::id()));
    let script_dir = scripts.join("t2");
    std::fs::create_dir_all(&script_dir).expect("mkdir");
    std::fs::write(
        script_dir.join("main.lua"),
        r#"-- @role transform
function on_rtdata(devid, tag, value)
  ctx:kv_set("got_" .. devid .. "_" .. tag, tostring(value))
end
"#,
    )
    .expect("write");

    let inst = transform_inst(
        "transform-2",
        "luaTransform",
        serde_json::json!({
            "script": "t2",
            "period": 5,
            "subscribe": ["dev1.temp*", "dev2"],
            "scripts_root": scripts.to_str().expect("utf8"),
        }),
        &client,
    )
    .await;
    inst_set(app.clone(), &token, &inst).await;
    let resp = start_inst(app.clone(), &token, "transform-2").await;
    assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        mgr.status().get("transform-2"),
        Some(&InstState::Running),
        "实例应 Running: {:?}",
        mgr.status()
    );

    // 重发 + 轮询（订阅在 run() 内建立——与 startinst 返回有微小竞态，发布重试兜住；
    // broadcast 不回放，晚订阅的发布自然丢，重发无害）。
    let mut got_temp = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        event_bus.publish(EventPayload::Rtdata {
            dev_ids: vec!["dev1".into(), "dev2".into(), "dev3".into()],
            count: 4,
            samples: std::sync::Arc::new(vec![
                rtdata_sample(
                    "dev1",
                    &[
                        ("temp", SampleValue::Float(1.5)),
                        ("hum", SampleValue::Int(60)),
                    ],
                ),
                rtdata_sample("dev2", &[("p", SampleValue::Str("on".into()))]),
                rtdata_sample("dev3", &[("x", SampleValue::Int(9))]),
            ]),
            ts: "2026-08-20T00:00:00Z".into(),
        });
        if let Some(v) = kv_str(&handle.client(), "transform-2", "got_dev1_temp").await {
            got_temp = Some(v);
            if kv_str(&handle.client(), "transform-2", "got_dev2_p")
                .await
                .is_some()
            {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    assert_eq!(
        got_temp.as_deref(),
        Some("1.5"),
        "dev1.temp 应命中（tag glob temp*）：{got_temp:?}"
    );
    assert_eq!(
        kv_str(&handle.client(), "transform-2", "got_dev2_p")
            .await
            .as_deref(),
        Some("on"),
        "dev2 全 tag 订阅应命中 p（字符串值直传）"
    );
    // 宿主过滤：未命中点不投递（回调未写 kv）。
    assert!(
        kv_str(&handle.client(), "transform-2", "got_dev1_hum")
            .await
            .is_none(),
        "dev1.hum 不匹配 temp*，不应回调"
    );
    assert!(
        kv_str(&handle.client(), "transform-2", "got_dev3_x")
            .await
            .is_none(),
        "dev3 未订阅，不应回调"
    );

    stop_inst(app.clone(), &token, "transform-2").await;
    assert_eq!(mgr.status().get("transform-2"), Some(&InstState::Stopped));
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}

/// manifest any-of 契约拒载（T5 e2e 面）：`@role transform` 既无 on_timer 也无
/// on_rtdata（只有 on_init）→ warn + run 提前返回 → supervisor 标 Failed（不进
/// Running）、stat 不写（tracker 未构造）。
#[tokio::test]
async fn transform_manifest_missing_callbacks_rejected() {
    let data_dir = common::test_data_dir("lua_transform_reject");
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    let (hub_tx, _hub_rx) = mpsc::channel::<Sample>(16);
    let mgr = InstanceManager::new(test_ctx(client.clone(), EventBus::dummy()), hub_tx);

    let scripts = std::env::temp_dir().join(format!("lua-transform-rj-{}", std::process::id()));
    let script_dir = scripts.join("tbad");
    std::fs::create_dir_all(&script_dir).expect("mkdir");
    std::fs::write(
        script_dir.join("main.lua"),
        "-- @role transform\nfunction on_init() end\n",
    )
    .expect("write");

    let inst = transform_inst(
        "transform-bad",
        "luaTransform",
        serde_json::json!({
            "script": "tbad",
            "scripts_root": scripts.to_str().expect("utf8"),
        }),
        &client,
    )
    .await;
    mgr.start_source(inst)
        .await
        .expect("start_source 本身成功（拒载在 task 内）");

    // run() 内拒载 → task 退出 → supervisor 标 Failed（轮询到稳定态，≤5s）。
    let mut final_state = None;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if let Some(s) = mgr.status().get("transform-bad") {
            if *s == InstState::Failed {
                final_state = Some(*s);
                break;
            }
        }
    }
    assert_eq!(
        final_state,
        Some(InstState::Failed),
        "缺 on_timer/on_rtdata 应拒载（warn + task 退出 → Failed，不进 Running）: {:?}",
        mgr.status()
    );
    // 拒载发生在 tracker 构造前 → stat 不得写入。
    let stat = rs_iot::db::stat::read(&client, "transform-bad")
        .await
        .expect("read stat");
    assert!(stat.is_none(), "拒载实例不应写 stat: {stat:?}");

    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}

// ===== T8：自环防护（Q6 硬性验收）——真实链路 =====

/// HGET rtdata cell 原文（`[ts, localTime, value]` JSON 文本；空串 = 无此 field）。
async fn hget_cell(client: &lux::EmbeddedClient, key: &str, field: &str) -> String {
    use lux::EmbeddedValue;
    match client.execute_value("HGET", &[key, field]).await {
        Ok(EmbeddedValue::Bulk(b)) => String::from_utf8_lossy(&b).to_string(),
        Ok(EmbeddedValue::Simple(s)) => s,
        _ => String::new(),
    }
}

/// 真实链路测试底座（T8）：真实 EventBus + 真实 pipeline（hub → 50ms 攒批 → lux
/// 入库 + Rtdata publish 回 EventBus，`tests/lua_l2_e2e.rs` 的 `pipeline::run` 同款
/// 接线）——`set_value` 产出经生产路径回流订阅端，非手动等价 publish 模拟。
/// 返回 (mgr, event_bus, handle, shutdown)；`shutdown.cancel()` 停 pipeline。
#[allow(clippy::type_complexity)]
async fn real_chain(
    tag: &str,
) -> (
    Arc<InstanceManager>,
    EventBus,
    lux::ServerHandle,
    CancellationToken,
    lux::EmbeddedClient,
) {
    let data_dir = common::test_data_dir(tag);
    // 清历史残留（common::test_data_dir 不清理目录：上一轮运行留下的 luakv 会让
    // 精确断言（kv==1）读到脏值直接假红——先整删再重建，保证本轮从零开始）。
    let _ = std::fs::remove_dir_all(&data_dir);
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

    let event_bus = EventBus::new(64);
    let shutdown = CancellationToken::new();
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown: shutdown.clone(),
        ctl_registry: CtlRegistry::new(Arc::new(rs_iot::process_metrics::ProcessMetrics::new())),
        bridge_registry: BridgeRegistry::new(),
        metrics: Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: event_bus.clone(),
        history: None,
    };
    // hub → pipeline（1 worker + Passthrough：T8 只验回流链路，无数据加工）。
    let (hub_tx, hub_rx) = mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(ctx.clone(), hub_tx));
    let proc: Arc<dyn Processor> = Arc::new(Passthrough);
    let _pipeline = tokio::spawn(rs_iot::pipeline::run(
        ctx,
        hub_rx,
        proc,
        1,
        shutdown.child_token(),
    ));
    (mgr, event_bus, handle, shutdown, client)
}

/// 自环防护（T8 硬性验收，Q6 路线图 C 行）：实例订阅自身会写的 tag（`devX.*`），
/// `on_rtdata` 里 `set_value` 写 devX.derived → 外部经真实 EventBus publish devX
/// 事件 → on_rtdata 触发一次（kv=1）→ 产出样本经真实链路（hub → pipeline 50ms
/// 攒批 → publish Rtdata）回流自身订阅 → self-write tracker 窗口内命中 → 跳过
/// 不投——断言 kv 计数稳定不增长（2.5s 轮询五采样）。
#[tokio::test]
async fn transform_self_loop_guard_suppresses_own_output() {
    let (mgr, event_bus, handle, shutdown, client) = real_chain("lua_transform_selfloop").await;

    let scripts = std::env::temp_dir().join(format!("lua-transform-loop-{}", std::process::id()));
    let script_dir = scripts.join("loop");
    std::fs::create_dir_all(&script_dir).expect("mkdir");
    std::fs::write(
        script_dir.join("main.lua"),
        r#"-- @role transform
function on_rtdata(devid, tag, value)
  local n = (ctx:kv_get("loop") or 0) + 1
  ctx:kv_set("loop", n)
  ctx:set_value("devX", "derived", n)
end
"#,
    )
    .expect("write");

    // period=0 纯订阅（无 on_timer，计数只来自 on_rtdata）；订阅面覆盖自身写点。
    mgr.start_source(
        transform_inst(
            "transform-loop",
            "luaTransform",
            serde_json::json!({
                "script": "loop",
                "period": 0,
                "subscribe": ["devX.*"],
                "scripts_root": scripts.to_str().expect("utf8"),
            }),
            &client,
        )
        .await,
    )
    .await
    .expect("start_source");

    // 订阅建立竞态兜底（照上方 rtdata 测试模式）：重发 + 轮询直到 kv 可见（晚订阅
    // 前的发布自然丢，重发无害）；一旦可见即停发——后续计数增长只可能来自回流。
    let client = handle.client();
    let mut first: Option<i64> = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while first.is_none() && std::time::Instant::now() < deadline {
        event_bus.publish(EventPayload::Rtdata {
            dev_ids: vec!["devX".into()],
            count: 1,
            samples: std::sync::Arc::new(vec![rtdata_sample(
                "devX",
                &[("temp", SampleValue::Float(20.5))],
            )]),
            ts: "2026-08-20T00:00:00Z".into(),
        });
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        if let Some(s) = kv_str(&client, "transform-loop", "loop").await {
            if let Ok(n) = s.parse::<i64>() {
                first = Some(n);
            }
        }
    }
    let baseline = first.expect("on_rtdata 应至少触发一次（kv loop 可见）");
    assert_eq!(
        baseline, 1,
        "单次外部 publish 应只触发一次 on_rtdata（kv=1）"
    );

    // 防假绿：devX.derived 已落 lux——set_value → hub → pipeline 真实回流发生过
    //（publish 与入库同一 flush，field 在即回流事件已发出，防护缺失则二次触发
    // 已在路上，下方稳定性窗口会捕获）。
    let mut derived = String::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while derived.is_empty() && std::time::Instant::now() < deadline {
        derived = hget_cell(&client, "rtdata:devX", "devX.derived").await;
        if derived.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    assert!(
        !derived.is_empty(),
        "派生点应经真实链路落库（防回流未发生的假绿）"
    );

    // 稳定性窗口：2.5s 五次采样 kv 恒等于 baseline（自身回流被窗口过滤，不触发）。
    for _ in 0..5 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let n = kv_str(&client, "transform-loop", "loop")
            .await
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(-1);
        assert_eq!(n, baseline, "自环防护应跳过自身回流，kv 计数稳定不增长");
    }

    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}

// ===== T9：agg-filter 示例实测（真实链路，硬性验收「一个清洗/聚合脚本上线」）=====

/// examples 下的示例脚本文件本体（include_str 读仓库文件——非内嵌副本，
/// 示例与实现漂移时本测试直接红，防示例腐化）。
const AGG_FILTER_EXAMPLE: &str = include_str!("../examples/lua-scripts/agg-filter/main.lua");

/// agg-filter 示例端到端（T9）：真实链路（EventBus publish → subscribe 宿主过滤 →
/// on_rtdata → set_value → hub → pipeline → lux 落库）跑通示例文件本体：
/// - 窗口大小可配（C4 kv 持久配置）：预写 kv `cfg_window=3`，on_init 读 kv 覆盖脚本
///   默认 5——窗口大小不是编译期常量；
/// - 限幅清洗：999 探针（超上限 120 被剔——探测订阅就绪且不污染窗口）+ 200 野点
///   → `rejected` 计数增长、不进窗口不产出；
/// - 滑动窗口均值：喂 10 → 20 → 200(野点) → 30 → 窗 [10,20,30]（窗口 3 恰满，
///   脚本默认 5 若未被 kv 覆盖则窗为 [10,20,30] 之外形态——cfg_window 生效的旁证）
///   → 派生点 `dev.agg.temp_avg` 落库值 = 20（均值），窗口 kv = [10,20,30]。
#[tokio::test]
async fn agg_filter_example_end_to_end() {
    let (mgr, event_bus, handle, shutdown, client) = real_chain("lua_transform_aggfilter").await;

    let scripts = std::env::temp_dir().join(format!("lua-transform-agg-{}", std::process::id()));
    let script_dir = scripts.join("agg-filter");
    std::fs::create_dir_all(&script_dir).expect("mkdir");
    std::fs::write(script_dir.join("main.lua"), AGG_FILTER_EXAMPLE).expect("写示例文件本体");

    // C4 持久配置演示：预写 kv cfg_window=3（on_init 读取覆盖脚本默认 5）。
    rs_iot::db::luakv::set(&handle.client(), "agg-filter-1", "cfg_window", "3")
        .await
        .expect("预写 cfg_window");

    mgr.start_source(
        transform_inst(
            "agg-filter-1",
            "luaTransform",
            serde_json::json!({
                "script": "agg-filter",
                "period": 0,
                "subscribe": ["raw1.temp*"],
                "scripts_root": scripts.to_str().expect("utf8"),
            }),
            &client,
        )
        .await,
    )
    .await
    .expect("start agg-filter");

    let client = handle.client();
    // 单点发布 helper：raw1.temp = v（devid 不含 "."——subscribe 模式以 "." 分段）。
    let pub_temp = |v: SampleValue| {
        event_bus.publish(EventPayload::Rtdata {
            dev_ids: vec!["raw1".into()],
            count: 1,
            samples: std::sync::Arc::new(vec![rtdata_sample("raw1", &[("temp", v)])]),
            ts: "2026-08-21T00:00:00Z".into(),
        });
    };

    // 订阅就绪探测：野点 999（超 CLAMP_HI=120 被剔除——探测点不进窗口），
    // rejected 计数可见即订阅已通（重发无害：野点幂等剔除）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        pub_temp(SampleValue::Int(999));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let rejected = kv_str(&client, "agg-filter-1", "rejected")
            .await
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        if rejected >= 1 || std::time::Instant::now() > deadline {
            break;
        }
    }
    assert!(
        std::time::Instant::now() <= deadline,
        "订阅就绪探测超时（rejected 计数始终不可见）"
    );
    // 探针停发缓冲：最后一批在途回调落地，再进数据面（避免与数据点交错）。
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // 数据面：10 → 20 → 200(野点) → 30。窗口 3：[10,20,30] → 均值 20。
    for v in [10, 20, 200, 30] {
        pub_temp(SampleValue::Int(v));
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }

    // 派生点落库值 = 窗口均值 20（cell JSON [ts, localTime, value]——value 是字符串
    // 形态，write_batch 的 val_str 序列化语义，见 db::rtdata.rs）。
    let mut derived: f64 = f64::NAN;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let cell = hget_cell(&client, "rtdata:agg1", "agg1.temp_avg").await;
        if !cell.is_empty() {
            if let Some(v) = serde_json::from_str::<serde_json::Value>(&cell)
                .ok()
                .and_then(|arr| arr.get(2).and_then(|v| v.as_str()).map(str::to_string))
            {
                if let Ok(n) = v.parse::<f64>() {
                    derived = n;
                    break;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    assert_eq!(
        derived, 20.0,
        "派生点 agg1.temp_avg 应为窗口均值 20（实测 {derived}）"
    );

    // 窗口状态（kv 持久，C4）：恰 [10,20,30]——200 被剔除 + 窗口 3 生效（默认 5 会
    // 是 [10,20,30] 同形但语义靠 cfg_window 覆盖路径保证，见上方 cfg_window 预写）。
    assert_eq!(
        kv_str(&client, "agg-filter-1", "win").await.as_deref(),
        Some("[10,20,30]"),
        "滑动窗口应为 [10,20,30]（200 剔除 + 窗口大小 3）"
    );
    // 野点计数：探测期 ≥1 + 数据面 200 一笔 ≥2（探测重发次数不定，下界断言）。
    let rejected = kv_str(&client, "agg-filter-1", "rejected")
        .await
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    assert!(
        rejected >= 2,
        "野点剔除计数应 ≥2（探测 + 200，实测 {rejected}）"
    );
    // 自身输出不回流触发（订阅面 raw1.*，输出 agg1.* 不相交——无回调放大）：
    // rejected/win 在停发后稳定（500ms 双采样）。
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        kv_str(&client, "agg-filter-1", "win").await.as_deref(),
        Some("[10,20,30]"),
        "停发后窗口应稳定（无自环放大）"
    );

    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}

/// 跨实例不误伤（T8）：transform A（无订阅、period=1s，`on_timer` 里 `set_value`
/// 写 devB.derived）+ transform B（订阅 devB）→ A 的产出经真实链路（hub →
/// pipeline → publish Rtdata）到达 B 的 `on_rtdata`（kv 计数增长）——自环防护是
/// per-instance self-write 表（A 记 (devB,derived) 只挡 A 自己），不挡正常跨实例
/// 传播（单跳）。
#[tokio::test]
async fn transform_cross_instance_propagation_not_blocked() {
    let (mgr, _event_bus, handle, shutdown, client) = real_chain("lua_transform_cross").await;

    let scripts = std::env::temp_dir().join(format!("lua-transform-x-{}", std::process::id()));
    for (dir, src) in [
        (
            "a",
            r#"-- @role transform
function on_timer()
  local n = (ctx:kv_get("t") or 0) + 1
  ctx:kv_set("t", n)
  ctx:set_value("devB", "derived", n)
end
"#,
        ),
        (
            "b",
            r#"-- @role transform
function on_rtdata(devid, tag, value)
  local n = (ctx:kv_get("got") or 0) + 1
  ctx:kv_set("got", n)
  ctx:kv_set("last_tag", tag)
end
"#,
        ),
    ] {
        let script_dir = scripts.join(dir);
        std::fs::create_dir_all(&script_dir).expect("mkdir");
        std::fs::write(script_dir.join("main.lua"), src).expect("write");
    }

    mgr.start_source(
        transform_inst(
            "transform-a",
            "luaTransform",
            serde_json::json!({
                "script": "a",
                "period": 1,
                "scripts_root": scripts.to_str().expect("utf8"),
            }),
            &client,
        )
        .await,
    )
    .await
    .expect("start A");
    mgr.start_source(
        transform_inst(
            "transform-b",
            "luaTransform",
            serde_json::json!({
                "script": "b",
                "period": 0,
                "subscribe": ["devB"],
                "scripts_root": scripts.to_str().expect("utf8"),
            }),
            &client,
        )
        .await,
    )
    .await
    .expect("start B");

    // A 首 tick（jitter 相位 <1s，此后 1s 一拍）→ set_value → hub → pipeline
    // flush(50ms) → publish → B 订阅命中 → on_rtdata。轮询 B 的 kv got ≥1；
    // A 侧 kv t 可见佐证生产端真跑（非空即够）。
    let client = handle.client();
    let mut got: i64 = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(s) = kv_str(&client, "transform-b", "got").await {
            if let Ok(n) = s.parse::<i64>() {
                got = n;
                if n >= 1 {
                    break;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    assert!(
        got >= 1,
        "跨实例传播不误伤：B 的 on_rtdata 应收到 A 的产出（got 实测 {got}）"
    );
    assert_eq!(
        kv_str(&client, "transform-b", "last_tag").await.as_deref(),
        Some("derived"),
        "B 收到的应是 A 写的派生点 tag"
    );
    assert!(
        kv_str(&client, "transform-a", "t").await.is_some(),
        "A 的 on_timer 应真跑（生产端佐证）"
    );

    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}

/// 复审 P1-1 回归锁：on_rtdata 单点**超预算**（await 型挂起——满 hub 的 set_value）
/// → 弃批（跳过批内剩余点，计划取舍 3 原文语义），实例不死（后续事件正常处理）。
/// 修复前行为：超预算点跳过后继续处理剩余点（z_ok 会被回调）→ 断言 got_z_ok
/// 为 None 红。0_marker（BTreeMap 序在 a_hang 之前）作「事件确已送达」正向佐证，
/// 防订阅竞态下的假绿（broadcast 不回放，重发兜底）。
#[tokio::test]
async fn transform_on_rtdata_budget_exceeded_abandons_batch() {
    let event_bus = EventBus::new(64);
    let data_dir =
        std::env::temp_dir().join(format!("lua-transform-budget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data_dir);
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    let ctx = test_ctx(client.clone(), event_bus.clone());

    let scripts =
        std::env::temp_dir().join(format!("lua-transform-budget-src-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scripts);
    let script_dir = scripts.join("t9");
    std::fs::create_dir_all(&script_dir).expect("mkdir");
    std::fs::write(
        script_dir.join("main.lua"),
        r#"-- @role transform
-- a_hang：set_value 挂在满 hub 上（send_with_deadline 2s > 预算 200ms）
-- 0_marker / z_ok / b_ok2：快速 kv 落痕（BTreeMap 序：0_marker < a_hang < z_ok）
function on_rtdata(devid, tag, value)
  if string.sub(tag, 1, 2) == "a_" then
    ctx:set_value("devH", "x", 1)
  else
    ctx:kv_set("got_" .. tag, tostring(value))
  end
end
"#,
    )
    .expect("write");

    // 容量 1 且预填占满 + rx 保活：a_hang 分支的 set_value 挂起 → 200ms 预算切断
    //（lua_client on_init_budget_timeout 同款确定性手法，无时序竞态）。
    let (tx, mut rx) = mpsc::channel::<Sample>(1);
    tx.try_send(Sample {
        hwid: Hwid::new("it"),
        devid: "placeholder".into(),
        values: BTreeMap::new(),
        timestamp: 0,
        quality: BTreeMap::new(),
    })
    .unwrap();

    let inst = transform_inst(
        "transform-9",
        "luaTransform",
        serde_json::json!({
            "script": "t9", "period": 0, "subscribe": ["devH"],
            "scripts_root": scripts.to_str().expect("utf8"),
            "callback_timeout_ms": 200
        }),
        &client,
    )
    .await;
    let (_cmd_tx, cmd_rx) = mpsc::channel::<rs_iot::types::CtlMessage>(4);
    let token = CancellationToken::new();
    let run_token = token.child_token();
    tokio::spawn(async move {
        use rs_iot::plugin::traits::Source;
        rs_iot::plugin::builtin::lua_transform::LuaTransform
            .run(
                ctx,
                inst,
                rs_iot::plugin::sample_sender::SampleSender::untracked(tx),
                cmd_rx,
                run_token,
            )
            .await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // 重发 + 轮询正向佐证（0_marker 落痕 = 事件已送达且 0_marker 点已处理）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        event_bus.publish(EventPayload::Rtdata {
            dev_ids: vec!["devH".into()],
            count: 3,
            samples: std::sync::Arc::new(vec![rtdata_sample(
                "devH",
                &[
                    ("0_marker", SampleValue::Str("seen".into())),
                    ("a_hang", SampleValue::Int(1)),
                    ("z_ok", SampleValue::Str("after".into())),
                ],
            )]),
            ts: "2026-08-21T00:00:00Z".into(),
        });
        if kv_str(&client, "transform-9", "got_0_marker")
            .await
            .is_some()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    assert!(
        kv_str(&client, "transform-9", "got_0_marker")
            .await
            .is_some(),
        "正向佐证：0_marker 点应被处理（事件送达证明，防假绿）"
    );
    // 给「修复前继续行为」留出显形窗口：a_hang 200ms 切断后 z_ok 即时落痕。
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        kv_str(&client, "transform-9", "got_z_ok").await.is_none(),
        "超预算弃批：a_hang 之后的 z_ok 不应被处理（P1-1 修复前此处红——逐点继续会落痕）"
    );

    // 实例不死：后续事件（无挂起点）正常处理——VM 与订阅存活。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut recovered = false;
    while std::time::Instant::now() < deadline {
        event_bus.publish(EventPayload::Rtdata {
            dev_ids: vec!["devH".into()],
            count: 1,
            samples: std::sync::Arc::new(vec![rtdata_sample(
                "devH",
                &[("b_ok2", SampleValue::Int(2))],
            )]),
            ts: "2026-08-21T00:00:01Z".into(),
        });
        if kv_str(&client, "transform-9", "got_b_ok2").await.as_deref() == Some("2") {
            recovered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    assert!(recovered, "弃批后实例应存活并处理后续事件");

    token.cancel();
    let _ = rx.recv().await;
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// 复审 P2-2 回归锁：on_rtdata 持续失败（脚本即时 error）→ 批级 tick_fail +
/// consecutive_fail 达 `fail_threshold`（本测 2）→ `/inst/stats` health.status
/// = degraded——纯订阅实例的数据面故障从此状态可见（修复前恒 running，仅
/// rtdata_skipped extra 计数可查）。
#[tokio::test]
async fn transform_on_rtdata_failures_degrade_after_threshold() {
    let event_bus = EventBus::new(64);
    let (app, mgr, handle, client) = test_app("lua_transform_degrade", event_bus.clone()).await;
    let token = login_token(app.clone()).await;

    let scripts = std::env::temp_dir().join(format!("lua-transform-deg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scripts);
    let script_dir = scripts.join("t10");
    std::fs::create_dir_all(&script_dir).expect("mkdir");
    std::fs::write(
        script_dir.join("main.lua"),
        "-- @role transform\nfunction on_rtdata(devid, tag, value) error(\"boom\") end\n",
    )
    .expect("write");

    let inst = transform_inst(
        "transform-10",
        "luaTransform",
        serde_json::json!({
            "script": "t10", "period": 0, "subscribe": ["devD"],
            "scripts_root": scripts.to_str().expect("utf8"),
            "fail_threshold": 2
        }),
        &client,
    )
    .await;
    inst_set(app.clone(), &token, &inst).await;
    let resp = start_inst(app.clone(), &token, "transform-10").await;
    assert_eq!(resp.status(), StatusCode::OK, "{}", body_text(resp).await);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        mgr.status().get("transform-10"),
        Some(&InstState::Running),
        "实例应 Running: {:?}",
        mgr.status()
    );

    // 重发失败事件 + 轮询 health.status → degraded（批级 tick_fail 每 2s flush，
    // deadline 覆盖多个 flush 周期）。
    let mut degraded = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while std::time::Instant::now() < deadline {
        event_bus.publish(EventPayload::Rtdata {
            dev_ids: vec!["devD".into()],
            count: 1,
            samples: std::sync::Arc::new(vec![rtdata_sample(
                "devD",
                &[("x", SampleValue::Int(1))],
            )]),
            ts: "2026-08-21T00:00:02Z".into(),
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/inst/stats?inst_id=transform-10")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("call app");
        assert_eq!(resp.status(), StatusCode::OK);
        let stats = body_json(resp).await;
        if stats["health"]["status"] == "degraded" {
            degraded = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }
    assert!(
        degraded,
        "连续失败批达 fail_threshold=2 后 health.status 应 degraded（修复前恒 running）"
    );

    stop_inst(app.clone(), &token, "transform-10").await;
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}
