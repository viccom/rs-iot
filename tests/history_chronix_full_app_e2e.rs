//! 全量 app 级 Chronix 历史 e2e：预持久化 dataSim 实例 → 真
//! `run_app_with_shutdown` 自动采集 → pipeline → Chronix → REST 读取。

#![cfg(feature = "history")]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use rs_iot::config::{AppConfig, HistoryConfig, LogConfig, LuxConfig, MqttConfig};
use rs_iot::run_app_with_shutdown;
use rs_iot::types::{AppType, ChildSpec, DeviceSpec, HostKind, InstConfig, PluginName, TagProps};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind :0")
        .local_addr()
        .expect("local_addr")
        .port()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_app_pipeline_to_rest_history() {
    let lux_dir = common::unique_test_data_dir("chronix_full_lux");
    let hist_dir = common::unique_test_data_dir("chronix_full_hist");
    let api_port = free_port();

    // 1. 预置真实 dataSim 实例与 history=true 模型；落 lux 后停掉，交全量 app 自动启动。
    let (pre_lux, client) = common::start_lux(lux_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings = common::register_devices_as_models(
        &client,
        "sim_hist",
        "dataSim",
        vec![DeviceSpec {
            label: "hist device".into(),
            value: "devH".into(),
            children: vec![ChildSpec {
                label: "temp".into(),
                value: "temp".into(),
                r#type: "float".into(),
                props: Some(TagProps {
                    history: true,
                    ..TagProps::default()
                }),
            }],
            slave_id: None,
        }],
    )
    .await;
    let inst = InstConfig {
        inst_id: "sim_hist".into(),
        inst_name: "history full app".into(),
        app_code: PluginName::new("dataSim"),
        app_type: AppType::South,
        auto_start: true,
        app_config: json!({"period": 1}),
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    let inst_raw = serde_json::to_string(&inst).expect("serialize instance");
    client
        .execute("HSET", &["instances", "sim_hist", &inst_raw])
        .await
        .expect("persist instance");
    common::stop_lux(pre_lux).await;

    // 2. 真全量 app：自动拉起 lux/identity/Chronix/dataSim/pipeline/REST。
    let cfg = AppConfig {
        lux: LuxConfig {
            port: 0,
            data_dir: lux_dir.to_string_lossy().into_owned(),
            ..LuxConfig::default()
        },
        api_port,
        mqtt: MqttConfig {
            host: String::new(),
            ..MqttConfig::default()
        },
        log: LogConfig {
            dir: String::new(),
            ..LogConfig::default()
        },
        hwid: "chronix-full-app".into(),
        history: HistoryConfig {
            enabled: true,
            data_dir: hist_dir.to_string_lossy().into_owned(),
            memory_limit_mb: 64,
            ..HistoryConfig::default()
        },
        ..AppConfig::default()
    };
    let shutdown = CancellationToken::new();
    let app_token = shutdown.clone();
    let ring = Arc::new(rs_iot::log_ringbuffer::LogRingBuffer::new(200));
    let bus = rs_iot::event_bus::EventBus::dummy();
    let app =
        tokio::spawn(async move { run_app_with_shutdown(cfg, None, app_token, ring, bus).await });

    let base = format!("http://127.0.0.1:{api_port}");
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if http.get(format!("{base}/metrics")).send().await.is_ok() {
            break;
        }
        assert!(Instant::now() < deadline, "full app did not listen");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let login: serde_json::Value = http
        .post(format!("{base}/api/v1/user/login"))
        .json(&json!({"user_id": "admin", "pass": "admin"}))
        .send()
        .await
        .expect("login")
        .json()
        .await
        .expect("login json");
    let auth = format!("Bearer {}", login["token"].as_str().expect("token"));

    // 3. 轮询 REST 历史：dataSim 每秒采集，pipeline 50ms 攒批，最多等 15s。
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let uri = format!(
        "{base}/api/v1/history?dev_id=devH&tag=temp&start={}&end={}&limit=100",
        now - 60,
        now + 30
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let body = loop {
        let resp = http
            .get(&uri)
            .header("Authorization", auth.as_str())
            .send()
            .await
            .expect("history request");
        if resp.status() == 200 {
            let body: serde_json::Value = resp.json().await.expect("history json");
            if body["count"].as_u64().unwrap_or(0) > 0 {
                break body;
            }
        }
        assert!(
            Instant::now() < deadline,
            "history rows did not arrive via pipeline"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(body["count"].as_u64().unwrap_or(0) >= 1);

    // 4. metrics/sysstatus：确认走的是 Chronix 新口径。
    let metrics = http
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("metrics")
        .text()
        .await
        .expect("metrics text");
    assert_eq!(
        metrics
            .lines()
            .filter(|line| line.starts_with("# TYPE rs_iot_history_"))
            .count(),
        // 27 at HEAD + 14 from the DEV-4..DEV-9 gates (see DEV-10)
        // + `engine_compaction_backpressure_active` (batch B).
        // `rs_iot_history_rss_bytes` only renders on Linux, so the non-Linux
        // surface is one family smaller (same cfg! idiom as
        // `src/api/routes_metrics/render.rs`'s own family-count test).
        if cfg!(target_os = "linux") { 42 } else { 41 }
    );
    assert!(metrics.contains("rs_iot_history_engine_segment_count"));

    let sys: serde_json::Value = http
        .get(format!("{base}/api/v1/sysstatus"))
        .header("Authorization", auth.as_str())
        .send()
        .await
        .expect("sysstatus")
        .json()
        .await
        .expect("sysstatus json");
    assert_eq!(sys["history"]["engine"], "ok");
    assert_eq!(sys["history"]["feature"], true);
    assert!(sys["history"]["engine_stats"].is_object());
    assert!(
        sys["history"]["engine_stats"]["measurements"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );

    // 5. §1 的读并发要求：50 个并发**HTTP 客户端连接**必须被正确服务。
    //
    // 这一条此前**完全没有覆盖**：profile A 浸泡用的是进程内
    // `reader.select`（`soak.rs`），从未建立过一条 HTTP 连接；
    // 见计划 DEV-7。这里用真 server + 真连接把它钉住。
    //
    // 准入上限是 8（`HistoryConfig::default().max_active_queries`），
    // 所以 50 个并发连接**本来就应该排队**而不是全部同时在扫描——
    // 契约是「连接数可以高于 cap，超出的在 query_timeout_secs 内等准入」
    // （`src/config.rs:305` 文档）。因此断言两件事：
    //   a) 50 条连接全部拿到**确定**响应（无挂死、无 panic、无 5xx 之外的意外）；
    //   b) 每条要么 200 带数据，要么**文档化的可重试** 503 准入超时。
    // cap 与超时都从同一个配置来源取值，不写死数字。
    const HTTP_READERS: usize = 50;
    let admission_cap = HistoryConfig::default().max_active_queries;
    assert_eq!(
        admission_cap, 8,
        "this test's expectations are written against the shipped default cap"
    );

    // Burst client with its own timeout: the shared `http` client is capped at
    // 10s, and 50 connections queued behind an 8-slot admission gate can
    // legitimately wait longer than that. A client-side timeout firing first
    // would turn a slow-but-correct queue into a test flake.
    let burst = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .expect("burst http client");

    let mut handles = Vec::with_capacity(HTTP_READERS);
    for _ in 0..HTTP_READERS {
        let http = burst.clone();
        // No `base` clone: `uri` already carries it, and the unused binding
        // failed `clippy --all-features -D warnings` (stage8 [8B]).
        let auth = auth.clone();
        let uri = uri.clone();
        handles.push(tokio::spawn(async move {
            let started = Instant::now();
            let resp = http
                .get(&uri)
                .header("Authorization", auth.as_str())
                .send()
                .await;
            (resp, started.elapsed())
        }));
    }
    // A concurrent sampler: admission must never let more scans in than the cap.
    let sampler = {
        let http = http.clone();
        let base = base.clone();
        let auth = auth.clone();
        tokio::spawn(async move {
            let mut peak = 0_usize;
            for _ in 0..40 {
                // Two separate awaits: `Result::and_then(|r| async move { .. })`
                // would yield a `Result<impl Future>` and silently never await it.
                let Ok(resp) = http
                    .get(format!("{base}/metrics"))
                    .header("Authorization", auth.as_str())
                    .send()
                    .await
                else {
                    continue;
                };
                let Ok(text) = resp.text().await else {
                    continue;
                };
                for line in text.lines() {
                    // Prometheus line shape is `name{labels} value`; the
                    // engine gauges carry no labels, but split_whitespace
                    // handles both and skips the `# TYPE`/`# HELP` headers.
                    let mut fields = line.split_whitespace();
                    if fields.next() == Some("rs_iot_history_active_queries") {
                        if let Some(v) = fields.next().and_then(|v| v.parse::<usize>().ok()) {
                            peak = peak.max(v);
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            peak
        })
    };

    let mut ok_200 = 0_usize;
    let mut retryable_503 = 0_usize;
    let mut worst = Duration::ZERO;
    for handle in handles {
        let (resp, elapsed) = handle.await.expect("reader task must not panic");
        worst = worst.max(elapsed);
        let resp =
            resp.unwrap_or_else(|err| panic!("a concurrent read must resolve, not error: {err}"));
        let status = resp.status();
        match status.as_u16() {
            200 => {
                let body: serde_json::Value = resp.json().await.expect("200 body json");
                assert!(
                    body["count"].as_u64().unwrap_or(0) >= 1,
                    "an admitted read must return rows, got {body}"
                );
                ok_200 += 1;
            }
            503 => {
                // Only the documented retryable admission/read-timeout shape.
                let body: serde_json::Value = resp.json().await.expect("503 body json");
                assert_eq!(
                    body["error"].as_str(),
                    Some("history query timeout"),
                    "an unexpected 503 escaped the documented contract: {body}"
                );
                retryable_503 += 1;
            }
            other => panic!("unexpected status {other} from a concurrent read"),
        }
    }
    let peak_active = sampler.await.expect("sampler task");
    assert_eq!(
        ok_200 + retryable_503,
        HTTP_READERS,
        "every connection must be accounted for"
    );
    assert!(
        ok_200 > 0,
        "reads must actually succeed under 50-way concurrency (got only {retryable_503} timeouts)"
    );
    assert!(
        peak_active <= admission_cap,
        "admission leaked: observed {peak_active} concurrent scans, cap is {admission_cap}"
    );
    // Generous on purpose: the property under test is "no permanent hang",
    // which is the tsink-era failure mode (reads blocked forever on a nested
    // read lock). Under normal timing all 50 finish in well under a second.
    assert!(
        worst < Duration::from_secs(30),
        "a concurrent read hung for {worst:?} — reads must always resolve"
    );
    eprintln!(
        "chronix http read concurrency: {ok_200} x 200 + {retryable_503} x 503, \
         peak_active_queries={peak_active} <= cap {admission_cap}, worst={worst:?}"
    );

    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(30), app)
        .await
        .expect("app shutdown timeout")
        .expect("app join")
        .expect("app result");
}
