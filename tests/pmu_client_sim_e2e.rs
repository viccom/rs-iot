#![cfg(feature = "pmu")]
//! pmuClient 端到端：对 **`../simulator` 真实 PMU V3 从站**跑
//! CFG-1 校验/双管道 DATA 流、通道映射、坏帧重同步、断链重连与停机。
//!
//! 工装：管理口直连 simulator；需要注入坏帧的用例在数据口前挂一个**透明 TCP
//! 中继**（只翻转一帧的一个字节，不是 mock server——协议仍由 simulator 产生）。

mod common;

use common::test_data_dir;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, ChildSpec, DeviceSpec, HostKind, Hwid, InstConfig, PluginName, Sample,
};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// 模拟器 PMU 配置：1 相量 + freq/dfreq + 1 模拟量 + 2 数字位。
fn sim_config(rest: u16, mgmt: u16) -> String {
    format!(
        r#"
rest:
  bind: "127.0.0.1:{rest}"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
iec104:
  bind: "off"
pmu:
  bind: "127.0.0.1:{mgmt}"
  idcode: "SIMPMU1"
  stn: "SIM-STN"
  data_rate_fps: 25
  phasors:
    - {{name: Ua, re: ua_re, im: ua_im}}
  freq: freq
  dfreq: rocof
  analogs:
    - {{name: Ua_an, point: an0}}
  digitals:
    - {{name: dg0, point: dg0}}
    - {{name: dg1, point: dg1}}
update_ms: 100
points:
  - {{name: ua_re, data_type: f32, source: {{constant: {{value: 220}}}}}}
  - {{name: ua_im, data_type: f32, source: {{constant: {{value: 5}}}}}}
  - {{name: freq, data_type: f32, source: {{constant: {{value: 50.02}}}}}}
  - {{name: rocof, data_type: f32, source: {{constant: {{value: 0.12}}}}}}
  - {{name: an0, data_type: f32, source: {{constant: {{value: 300}}}}}}
  - {{name: dg0, data_type: bool, source: {{constant: {{value: 1}}}}}}
  - {{name: dg1, data_type: bool, source: {{constant: {{value: 0}}}}}}
"#
    )
}

fn device(extra: Vec<ChildSpec>) -> DeviceSpec {
    let mut children = vec![
        ChildSpec {
            label: "freq".into(),
            value: "pmu:freq".into(),
            r#type: "f32".into(),
            props: None,
        },
        ChildSpec {
            label: "dfreq".into(),
            value: "pmu:dfreq".into(),
            r#type: "f32".into(),
            props: None,
        },
        ChildSpec {
            label: "ua_re".into(),
            value: "pmu:phasor:Ua:re".into(),
            r#type: "f32".into(),
            props: None,
        },
        ChildSpec {
            label: "ua_im".into(),
            value: "pmu:phasor:Ua:im".into(),
            r#type: "f32".into(),
            props: None,
        },
        ChildSpec {
            label: "an".into(),
            value: "pmu:analog:Ua_an".into(),
            r#type: "f32".into(),
            props: None,
        },
        ChildSpec {
            label: "dg0".into(),
            value: "pmu:digital:dg0".into(),
            r#type: "bool".into(),
            props: None,
        },
        ChildSpec {
            label: "dg1".into(),
            value: "pmu:digital:dg1".into(),
            r#type: "bool".into(),
            props: None,
        },
    ];
    children.extend(extra);
    DeviceSpec {
        label: "pmu".into(),
        value: "devP".into(),
        children,
        slave_id: None,
    }
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    metrics: Arc<rs_iot::process_metrics::ProcessMetrics>,
}

async fn setup(
    inst_id: &str,
    mgmt: u16,
    data_port: u16,
    extra_points: Vec<ChildSpec>,
    extra_cfg: serde_json::Value,
) -> Env {
    let data_dir = test_data_dir(&format!("pmu-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings = common::register_devices_as_models(
        &client,
        inst_id,
        "pmuClient",
        vec![device(extra_points)],
    )
    .await;

    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown: CancellationToken::new(),
        ctl_registry: CtlRegistry::new(metrics.clone()),
        bridge_registry: BridgeRegistry::new(),
        metrics: metrics.clone(),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let (hub_tx, hub_rx) = tokio::sync::mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(ctx.clone(), hub_tx));
    let proc: Arc<dyn Processor> = Arc::new(Passthrough);
    let pt = ctx.shutdown.child_token();
    let _pipeline = tokio::spawn(rs_iot::pipeline::run(ctx.clone(), hub_rx, proc, 1, pt));

    let mut app_config = json!({
        "endpoint": format!("127.0.0.1:{mgmt}"),
        "data_port": data_port,
        "idcode": "SIMPMU1",
        "unit_scaling": "none",
        "timeout_ms": 3000,
        "reconnect_secs": 1,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), extra_cfg.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it pmu".into(),
        app_code: PluginName::new("pmuClient"),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start pmu");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
        metrics,
    }
}

async fn teardown(env: Env) {
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

async fn wait_rtdata_f64(env: &Env, tag: &str, pred: impl Fn(f64) -> bool) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(v) = common::rtdata_f64(&env.client, "devP", tag).await {
            if pred(v) {
                return v;
            }
        }
        if Instant::now() > deadline {
            panic!(
                "rtdata devP.{tag} 未在期限内满足条件（最后值 {:?}）",
                common::rtdata_f64(&env.client, "devP", tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_rtdata_bool(env: &Env, tag: &str, want: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if common::rtdata_bool(&env.client, "devP", tag).await == Some(want) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "rtdata devP.{tag} 未在期限内变为 {want}（最后值 {:?}）",
            common::rtdata_bool(&env.client, "devP", tag).await
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pmu_cfg_and_data_stream_map_every_channel() {
    if !common::require_fresh_simulator() {
        return;
    }
    let Some(_sim) = common::spawn_simulator("pmu-read", &sim_config(24302, 24300), 24302).await
    else {
        return;
    };
    let env = setup("pread", 24300, 0, vec![], json!({})).await;

    wait_rtdata_f64(&env, "freq", |v| (v - 50.02).abs() < 1e-9).await;
    wait_rtdata_f64(&env, "dfreq", |v| (v - 0.12).abs() < 1e-9).await;
    wait_rtdata_f64(&env, "ua_re", |v| v == 220.0).await;
    wait_rtdata_f64(&env, "ua_im", |v| v == 5.0).await;
    wait_rtdata_f64(&env, "an", |v| v == 300.0).await;
    wait_rtdata_bool(&env, "dg0", true).await;
    wait_rtdata_bool(&env, "dg1", false).await;

    let ts = common::rtdata_ts(&env.client, "devP", "freq")
        .await
        .expect("timestamp");
    let now = chrono::Local::now().timestamp();
    assert!(
        (now - ts).abs() <= 5,
        "Sample.timestamp 应取 DATA 头 SOC（ts={ts}, now={now}）"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pmu_skips_unknown_channel_but_keeps_the_rest() {
    if !common::require_fresh_simulator() {
        return;
    }
    let Some(_sim) = common::spawn_simulator("pmu-ghost", &sim_config(24312, 24310), 24312).await
    else {
        return;
    };
    let ghost = ChildSpec {
        label: "ghost".into(),
        value: "pmu:analog:does_not_exist".into(),
        r#type: "f32".into(),
        props: None,
    };
    let env = setup("pghost", 24310, 0, vec![ghost], json!({})).await;

    wait_rtdata_f64(&env, "freq", |v| (v - 50.02).abs() < 1e-9).await;
    assert!(
        common::rtdata_value(&env.client, "devP", "ghost")
            .await
            .is_none(),
        "CFG-1 中不存在的通道必须 warn 跳过，不得产出数据"
    );
    teardown(env).await;
}

/// 透明中继：接受一个数据口连接并转发到 simulator；从上游来的第 25 个字节
/// 翻转一次（第一帧的 phasor im 字段），制造 CRC 错帧。
async fn spawn_corrupting_relay(upstream_port: u16) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("relay bind");
    let port = listener.local_addr().expect("relay addr").port();
    let handle = tokio::spawn(async move {
        let (client, _) = listener.accept().await.expect("relay accept");
        let server = TcpStream::connect(("127.0.0.1", upstream_port))
            .await
            .expect("relay upstream");
        let (mut cr, mut cw) = client.into_split();
        let (mut sr, mut sw) = server.into_split();
        let client_to_server = tokio::spawn(async move {
            let _ = tokio::io::copy(&mut cr, &mut sw).await;
        });
        let mut forwarded: usize = 0;
        let mut corrupted = false;
        let mut buf = [0u8; 4096];
        loop {
            let n = match sr.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if !corrupted && forwarded <= 24 && 24 < forwarded + n {
                buf[24 - forwarded] ^= 0xFF;
                corrupted = true;
            }
            if cw.write_all(&buf[..n]).await.is_err() {
                break;
            }
            forwarded += n;
        }
        client_to_server.abort();
    });
    (port, handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pmu_bad_frame_resyncs_and_stream_continues() {
    if !common::require_fresh_simulator() {
        return;
    }
    let mgmt = 24320u16;
    let rest = 24322u16;
    let Some(_sim) = common::spawn_simulator("pmu-bad", &sim_config(rest, mgmt), rest).await else {
        return;
    };
    let (relay_port, _relay) = spawn_corrupting_relay(mgmt + 1).await;
    let env = setup("pbad", mgmt, relay_port, vec![], json!({})).await;

    // 坏帧后流必须继续（重同步到下一帧，25 fps → 40ms）。
    let first = wait_rtdata_f64(&env, "freq", |v| (v - 50.02).abs() < 1e-9).await;
    assert_eq!(first, 50.02);
    let ts0 = common::rtdata_ts(&env.client, "devP", "freq").await;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ts = common::rtdata_ts(&env.client, "devP", "freq").await;
        if ts.is_some() && ts != ts0 {
            break;
        }
        assert!(Instant::now() < deadline, "坏帧后 5s 内数据未继续");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 停机路径会 flush 计数器；用最终 stat 证明坏帧确实被识别过。
    env.mgr.stop("pbad").await.expect("stop");
    let stat = rs_iot::db::stat::read(&env.client, "pbad")
        .await
        .expect("stat read")
        .expect("stat exists");
    let bad = stat
        .extra
        .get("bad_frames")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    assert!(bad >= 1, "坏帧计数应 >=1，实际 {bad}");
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pmu_reconnects_after_substation_restart() {
    if !common::require_fresh_simulator() {
        return;
    }
    let mgmt = 24330u16;
    let rest = 24332u16;
    let Some(mut sim) = common::spawn_simulator("pmu-rc1", &sim_config(rest, mgmt), rest).await
    else {
        return;
    };
    let env = setup("prc", mgmt, 0, vec![], json!({})).await;
    wait_rtdata_f64(&env, "freq", |v| (v - 50.02).abs() < 1e-9).await;
    let ts0 = common::rtdata_ts(&env.client, "devP", "freq").await;

    sim.kill();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let Some(_sim2) = common::spawn_simulator("pmu-rc2", &sim_config(rest, mgmt), rest).await
    else {
        return;
    };

    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let ts = common::rtdata_ts(&env.client, "devP", "freq").await;
        if ts.is_some() && ts != ts0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "重建后 25s 内数据时间戳未前进（{ts0:?} → {ts:?}）"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let stat = rs_iot::db::stat::read(&env.client, "prc")
        .await
        .expect("stat read")
        .expect("stat exists");
    let reconnects = stat
        .extra
        .get("reconnects")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    assert!(
        reconnects >= 1,
        "重建后 reconnects 计数应 >=1，实际 {reconnects}"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pmu_shutdown_finishes_within_two_seconds() {
    if !common::require_fresh_simulator() {
        return;
    }
    let Some(_sim) = common::spawn_simulator("pmu-shut", &sim_config(24342, 24340), 24342).await
    else {
        return;
    };
    let env = setup("pshut", 24340, 0, vec![], json!({})).await;
    wait_rtdata_f64(&env, "freq", |v| (v - 50.02).abs() < 1e-9).await;
    let t0 = Instant::now();
    env.mgr.stop("pshut").await.expect("stop");
    let took = t0.elapsed();
    assert!(
        took < Duration::from_secs(2),
        "停机耗时 {took:?}，超过 2s 上限"
    );
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

/// §6.3 速率档：100 fps × 8 通道长跑 30s——`samples_out` 与帧数守恒、RSS 无显著增长。
fn soak_sim_config(rest: u16, mgmt: u16) -> String {
    format!(
        r#"
rest:
  bind: "127.0.0.1:{rest}"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
iec104:
  bind: "off"
pmu:
  bind: "127.0.0.1:{mgmt}"
  idcode: "SIMPMU1"
  stn: "SIM-STN"
  data_rate_fps: 100
  phasors:
    - {{name: Ua, re: ua_re, im: ua_im}}
  freq: freq
  dfreq: rocof
  analogs:
    - {{name: Ua_an, point: an0}}
  digitals:
    - {{name: dg0, point: dg0}}
    - {{name: dg1, point: dg1}}
    - {{name: dg2, point: dg2}}
update_ms: 100
points:
  - {{name: ua_re, data_type: f32, source: {{constant: {{value: 220}}}}}}
  - {{name: ua_im, data_type: f32, source: {{constant: {{value: 5}}}}}}
  - {{name: freq, data_type: f32, source: {{constant: {{value: 50.02}}}}}}
  - {{name: rocof, data_type: f32, source: {{constant: {{value: 0.12}}}}}}
  - {{name: an0, data_type: f32, source: {{constant: {{value: 300}}}}}}
  - {{name: dg0, data_type: bool, source: {{constant: {{value: 1}}}}}}
  - {{name: dg1, data_type: bool, source: {{constant: {{value: 0}}}}}}
  - {{name: dg2, data_type: bool, source: {{constant: {{value: 1}}}}}}
"#
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pmu_soak_100fps_8_channels_30s() {
    if !common::require_fresh_simulator() {
        return;
    }
    let mgmt = 24350u16;
    let rest = 24352u16;
    let Some(_sim) = common::spawn_simulator("pmu-soak", &soak_sim_config(rest, mgmt), rest).await
    else {
        return;
    };
    let dg2 = ChildSpec {
        label: "dg2".into(),
        value: "pmu:digital:dg2".into(),
        r#type: "bool".into(),
        props: None,
    };
    let env = setup("psoak", mgmt, 0, vec![dg2], json!({})).await;
    wait_rtdata_f64(&env, "freq", |v| (v - 50.02).abs() < 1e-9).await;
    let rss0 = common::rss_kib();
    tokio::time::sleep(Duration::from_secs(30)).await;
    env.mgr.stop("psoak").await.expect("stop");
    let stat = rs_iot::db::stat::read(&env.client, "psoak")
        .await
        .expect("stat read")
        .expect("stat exists");
    let frames = stat
        .extra
        .get("frames")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let samples = env
        .metrics
        .samples_out_count
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        (2_800..=3_300).contains(&frames),
        "100fps × ~30s 应约 3000 帧，实际 {frames}"
    );
    assert!(
        samples.abs_diff(frames) <= 1,
        "一个 DATA 帧一个 Sample：samples_out={samples}, frames={frames}"
    );
    if let (Some(a), Some(b)) = (rss0, common::rss_kib()) {
        assert!(
            b.saturating_sub(a) < 128 * 1024,
            "30s 长跑 RSS 增长 {} KiB（上限 128 MiB）",
            b.saturating_sub(a)
        );
    }
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}
