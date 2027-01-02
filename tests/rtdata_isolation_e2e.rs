//! rtdata 双 runtime 隔离 e2e：配置库（Tiered + EverySecond）与 rtdata 内存库
//! （Memory + Ephemeral）分离后的写入、读取、发现队列、删除级联、ksub 与重启语义。
//!
//! 覆盖：
//! 1. pipeline 写入只落 rtdata runtime，discovery 仍落配置 runtime，设备删除级联同时清两库；
//! 2. REST `/rtdatas` 只读 rtdata runtime；`/sysstatus.dbsize` 统计两库之和；
//!    `/purge scope=rtdata` 只清 rtdata runtime，保留配置；
//! 3. `RtdataWatchService` 的 ksubscribe 只消费 rtdata runtime 的 key 事件；
//! 4. rtdata runtime 不产生磁盘文件，重启后清空；配置库 SAVE 后重启仍保留。

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rs_iot::api::{build_router, AppState};
use rs_iot::event_bus::EventBus;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::log_ringbuffer::LogRingBuffer;
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::rtdata_watch::RtdataWatchService;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{ChildSpec, DeviceSpec, Hwid, Sample, SampleValue};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

fn mk_ctx(cfg: lux::EmbeddedClient, rt: lux::EmbeddedClient) -> HostContext {
    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    HostContext {
        lux: cfg,
        rtdata_lux: rt,
        hwid: Hwid::new("it-hwid"),
        shutdown: CancellationToken::new(),
        ctl_registry: CtlRegistry::new(metrics.clone()),
        bridge_registry: BridgeRegistry::new(),
        metrics,
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: EventBus::dummy(),
        history: None,
    }
}

fn mk_app_state(cfg: lux::EmbeddedClient, rt: lux::EmbeddedClient) -> axum::Router {
    let ctx = mk_ctx(cfg.clone(), rt.clone());
    let (hub_tx, _hub_rx) = tokio::sync::mpsc::channel::<Sample>(16);
    let mgr = Arc::new(InstanceManager::new(ctx, hub_tx));
    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    let state = AppState {
        lux: cfg,
        rtdata_lux: rt,
        mgr,
        hwid: Hwid::new("it-hwid"),
        jwt_secret: "test-secret-0123456789abcdef".into(),
        version: "itest",
        metrics,
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        log_ringbuffer: Arc::new(LogRingBuffer::new(2000)),
        event_bus: EventBus::dummy(),
        config: rs_iot::config::shared(rs_iot::config::AppConfig::default()),
        config_path: None,
        history_stats: None,
        history_engine_state: Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: Arc::new(RtdataWatchService::new()),
    };
    build_router(state)
}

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
        .expect("login call");
    assert_eq!(resp.status(), StatusCode::OK);
    body_json(resp).await["token"]
        .as_str()
        .expect("token")
        .to_string()
}

async fn wait_until<F, Fut>(timeout: Duration, msg: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(timeout, async {
        while !cond().await {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("等待超时: {msg}"));
}

/// pipeline 写 rtdata 只落 rtdata runtime；discovery 仍落配置 runtime；
/// `model::store::delete_device` 级联同时清两库。rtdata runtime 不产生磁盘文件。
#[tokio::test]
async fn pipeline_routes_rtdata_to_memory_runtime_and_discovery_to_config() {
    let dir = common::test_data_dir("rtdata-iso-pipe");
    let dir_s = dir.to_str().expect("utf8");
    let (cfg_handle, cfg_client) = common::start_lux(dir_s).await;
    let (rt_handle, rt_client) = common::start_rtdata_lux(dir_s).await;
    rs_iot::db::identity::bootstrap(&cfg_client)
        .await
        .expect("bootstrap");

    // 只建模 temp；extra 为未建模 tag → 应进配置库 discoveries。
    common::register_devices_as_models(
        &cfg_client,
        "inst-iso",
        "dataSim",
        vec![DeviceSpec {
            label: "dev".into(),
            value: "dev_iso_pipe".into(),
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

    let shutdown = CancellationToken::new();
    let ctx = HostContext {
        shutdown: shutdown.clone(),
        ..mk_ctx(cfg_client.clone(), rt_client.clone())
    };
    let (hub_tx, hub_rx) = tokio::sync::mpsc::channel::<Sample>(16);
    let proc: Arc<dyn Processor> = Arc::new(Passthrough);
    let pipeline = tokio::spawn(rs_iot::pipeline::run(
        ctx,
        hub_rx,
        proc,
        1,
        shutdown.child_token(),
    ));

    let mut values = BTreeMap::new();
    values.insert("temp".to_string(), SampleValue::Float(42.5));
    values.insert("extra".to_string(), SampleValue::Int(7));
    hub_tx
        .send(Sample {
            hwid: Hwid::from("it-hwid"),
            devid: "dev_iso_pipe".into(),
            values,
            timestamp: 1_700_000_000,
            quality: BTreeMap::new(),
        })
        .await
        .expect("send sample");

    wait_until(
        Duration::from_secs(3),
        "rtdata runtime 收到 dev_iso_pipe",
        || async {
            rt_client
                .execute_value("EXISTS", &["rtdata:dev_iso_pipe"])
                .await
                .is_ok_and(|v| matches!(v, lux::EmbeddedValue::Int(n) if n > 0))
        },
    )
    .await;

    assert_eq!(
        cfg_client
            .execute_value("EXISTS", &["rtdata:dev_iso_pipe"])
            .await
            .unwrap(),
        lux::EmbeddedValue::Int(0),
        "rtdata 不得写入配置 runtime"
    );

    wait_until(Duration::from_secs(3), "discovery 落配置库", || async {
        rs_iot::model::discovery::list(&cfg_client)
            .await
            .is_ok_and(|m| m.keys().any(|k| k.ends_with("extra")))
    })
    .await;
    let discs = rs_iot::model::discovery::list(&cfg_client)
        .await
        .expect("discovery list");
    assert!(
        discs.keys().any(|k| k.ends_with("extra")),
        "未建模 tag 应进配置库发现队列: {:?}",
        discs.keys().collect::<Vec<_>>()
    );
    assert!(
        !discs.contains_key("dev_iso_pipe.temp"),
        "已建模 tag 不应进发现队列"
    );

    let removed = rs_iot::model::store::delete_device(&cfg_client, &rt_client, "dev_iso_pipe")
        .await
        .expect("delete device");
    assert!(removed.is_some());
    assert_eq!(
        rt_client
            .execute_value("EXISTS", &["rtdata:dev_iso_pipe"])
            .await
            .unwrap(),
        lux::EmbeddedValue::Int(0),
        "删除设备应清 rtdata runtime"
    );
    assert!(
        rs_iot::model::store::get_device(&cfg_client, "dev_iso_pipe")
            .await
            .unwrap()
            .is_none(),
        "删除设备应清配置库 devreg"
    );

    shutdown.cancel();
    let _ = pipeline.await;
    common::stop_rtdata_lux(rt_handle).await;
    common::stop_lux(cfg_handle).await;
    assert!(
        !dir.join(".rtdata-memory").exists(),
        "ephemeral rtdata runtime 不应产生磁盘文件"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// REST `/rtdatas` 读 rtdata runtime；`/sysstatus.dbsize` 汇总两库；
/// `/purge scope=rtdata` 只清 rtdata runtime 且保留配置。
#[tokio::test]
async fn rest_reads_rtdata_runtime_dbsize_sums_and_purge_clears_only_rtdata() {
    let dir = common::test_data_dir("rtdata-iso-rest");
    let dir_s = dir.to_str().expect("utf8");
    let (cfg_handle, cfg_client) = common::start_lux(dir_s).await;
    let (rt_handle, rt_client) = common::start_rtdata_lux(dir_s).await;
    rs_iot::db::identity::bootstrap(&cfg_client)
        .await
        .expect("bootstrap");

    // rtdata runtime 放真实值；配置 runtime 放同名设备诱饵，验证 REST 只读 rtdata。
    let mut values = BTreeMap::new();
    values.insert("temp".to_string(), SampleValue::Float(42.5));
    rs_iot::db::rtdata::write(&rt_client, "it-hwid", "devR", &values, 1_700_000_000)
        .await
        .expect("write rtdata");
    cfg_client
        .execute(
            "HSET",
            &[
                "rtdata:devDecoy",
                "devDecoy.temp",
                r#"[1700000000,"t","9"]"#,
            ],
        )
        .await
        .expect("decoy");

    let app = mk_app_state(cfg_client.clone(), rt_client.clone());
    let tok = login_token(&app).await;
    let auth = format!("Bearer {tok}");

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/rtdatas?dev_id=devR")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(
        json["devR.temp"][2], "42.5",
        "REST 应读 rtdata runtime: {json}"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/rtdatas?dev_id=devDecoy")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(
        json,
        serde_json::json!({}),
        "配置 runtime 的 rtdata 诱饵不应被 REST 读到: {json}"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/sysstatus")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    let expected = rs_iot::db::dbsize_total(&cfg_client, &rt_client).await;
    assert_eq!(
        json["dbsize"].as_i64(),
        Some(expected),
        "dbsize 应汇总配置库 + rtdata 库"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purge")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::from(r#"{"scope":"rtdata"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(
        json["rtdata_keys"], 1,
        "应清 rtdata runtime 的 1 个 key: {json}"
    );
    let keys = rt_client
        .execute_value("KEYS", &["rtdata:*"])
        .await
        .unwrap();
    assert!(
        matches!(&keys, lux::EmbeddedValue::Array(a) if a.is_empty()),
        "rtdata runtime 应清空: {keys:?}"
    );
    assert_eq!(
        cfg_client
            .execute_value("EXISTS", &["users"])
            .await
            .unwrap(),
        lux::EmbeddedValue::Int(1),
        "purge scope=rtdata 不得清配置库"
    );

    common::stop_rtdata_lux(rt_handle).await;
    common::stop_lux(cfg_handle).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// watcher 绑 rtdata runtime 时只消费 rtdata key 事件；配置 runtime 的 key 事件隔离。
#[tokio::test]
async fn rtdata_watch_ksub_is_isolated_to_rtdata_runtime() {
    let dir = common::test_data_dir("rtdata-iso-watch");
    let dir_s = dir.to_str().expect("utf8");
    let (cfg_handle, cfg_client) = common::start_lux(dir_s).await;
    let (rt_handle, rt_client) = common::start_rtdata_lux(dir_s).await;

    let svc = Arc::new(RtdataWatchService::new());
    let token = CancellationToken::new();
    let join = svc.spawn(rt_client.clone(), token.clone());

    rt_client
        .execute("HSET", &["rtdata:devWatch", "devWatch.t", "1"])
        .await
        .expect("rtdata HSET");
    wait_until(
        Duration::from_secs(2),
        "watcher 收到 rtdata HSET",
        || async { svc.version("devWatch").is_some() },
    )
    .await;

    cfg_client
        .execute("HSET", &["rtdata:devCfgOnly", "devCfgOnly.t", "1"])
        .await
        .expect("config HSET");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        svc.version("devCfgOnly").is_none(),
        "watcher 不应看到配置 runtime 的 rtdata key 事件"
    );

    token.cancel();
    let _ = join.await;
    common::stop_rtdata_lux(rt_handle).await;
    common::stop_lux(cfg_handle).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// rtdata runtime 重启后清空、且不落盘；配置 runtime SAVE 后重启保留配置。
#[tokio::test]
async fn rtdata_clears_on_restart_while_config_survives() {
    let dir = common::test_data_dir("rtdata-iso-restart");
    let dir_s = dir.to_str().expect("utf8");
    let (cfg_handle, cfg_client) = common::start_lux(dir_s).await;
    let (rt_handle, rt_client) = common::start_rtdata_lux(dir_s).await;
    rs_iot::db::identity::bootstrap(&cfg_client)
        .await
        .expect("bootstrap");
    cfg_client
        .execute("HSET", &["instances", "keep", "{}"])
        .await
        .expect("seed config");
    let mut values = BTreeMap::new();
    values.insert("t".to_string(), SampleValue::Int(1));
    rs_iot::db::rtdata::write(&rt_client, "it-hwid", "devRestart", &values, 1)
        .await
        .expect("seed rtdata");

    common::stop_rtdata_lux(rt_handle).await;
    common::stop_lux(cfg_handle).await;
    assert!(
        !dir.join(".rtdata-memory").exists(),
        "rtdata runtime 关闭后不得残留磁盘目录/文件"
    );

    let (cfg_handle2, cfg_client2) = common::start_lux(dir_s).await;
    let (rt_handle2, rt_client2) = common::start_rtdata_lux(dir_s).await;
    let keep = cfg_client2
        .execute_value("HGET", &["instances", "keep"])
        .await
        .unwrap();
    assert_eq!(
        rs_iot::db::str_from_value(&keep),
        "{}",
        "配置库重启后应保留: {keep:?}"
    );
    let keys = rt_client2
        .execute_value("KEYS", &["rtdata:*"])
        .await
        .unwrap();
    assert!(
        matches!(&keys, lux::EmbeddedValue::Array(a) if a.is_empty()),
        "rtdata 重启后应为空: {keys:?}"
    );

    common::stop_rtdata_lux(rt_handle2).await;
    common::stop_lux(cfg_handle2).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// V2B-10：`GET /rtdatas?inst_id=` 按归属实例过滤（dev2inst 归属表）。
/// transform 派生点与采集设备都经 SampleSender 登记 dev2inst——脚本编辑器
/// 「实时数据」按实例过滤派生点的轻量端点。覆盖：归属设备可见、
/// 非归属设备被滤掉、未知实例返回空对象、与 dev_id 交集为空返回空对象。
#[tokio::test]
async fn rtdatas_filter_by_inst_id_ownership() {
    let dir = common::test_data_dir("rtdata-iso-inst");
    let dir_s = dir.to_str().expect("utf8");
    let (cfg_handle, cfg_client) = common::start_lux(dir_s).await;
    let (rt_handle, rt_client) = common::start_rtdata_lux(dir_s).await;
    rs_iot::db::identity::bootstrap(&cfg_client)
        .await
        .expect("bootstrap");

    // 两台设备各写一个点。
    let mut values = BTreeMap::new();
    values.insert("temp".to_string(), SampleValue::Float(1.0));
    rs_iot::db::rtdata::write(&rt_client, "it-hwid", "devOwned", &values, 1_700_000_000)
        .await
        .expect("write owned");
    let mut values = BTreeMap::new();
    values.insert("temp".to_string(), SampleValue::Float(2.0));
    rs_iot::db::rtdata::write(&rt_client, "it-hwid", "devOther", &values, 1_700_000_000)
        .await
        .expect("write other");

    // dev2inst 登记：transform-t1 归属 devOwned（SampleSender 发送时登记的等价态）。
    rs_iot::db::dev_registry::note(&cfg_client, "devOwned", "transform-t1")
        .await
        .expect("note dev2inst");

    let app = mk_app_state(cfg_client, rt_client);
    let tok = login_token(&app).await;
    let auth = format!("Bearer {tok}");

    // 归属实例过滤：只见 devOwned。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/rtdatas?inst_id=transform-t1")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert!(json.get("devOwned").is_some(), "归属设备可见: {json}");
    assert!(json.get("devOther").is_none(), "非归属设备应被滤掉: {json}");

    // 未知实例 → 空对象（与 logs inst_id 口径一致）。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/rtdatas?inst_id=no-such")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let json = body_json(resp).await;
    assert!(json.as_object().is_some_and(|m| m.is_empty()), "{json}");

    // dev_id 与 inst_id 交集为空 → 空对象。
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/rtdatas?inst_id=transform-t1&dev_id=devOther")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let json = body_json(resp).await;
    assert_eq!(json, serde_json::json!({}), "交集为空返回空对象: {json}");

    // 不带 inst_id：行为不变（全量）。
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/rtdatas")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let json = body_json(resp).await;
    assert!(
        json.get("devOwned").is_some() && json.get("devOther").is_some(),
        "{json}"
    );

    common::stop_lux(cfg_handle).await;
    common::stop_rtdata_lux(rt_handle).await;
}
