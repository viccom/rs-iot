#![cfg(all(feature = "iec101", unix))]
//! iec101Client 端到端：对 **`../simulator` 真实 IEC 60870-5-101 从站**
//! （socat PTY 对，FT1.2 非平衡）跑总召/自发、写命令矩阵、SBO、对时、
//! 断链重连、停机与帧级 golden。
//!
//! 两条硬约束（§6.1，踩坑实录）：
//! 1. **每个用例自己新建一对 PTY，结束即 kill**——PTY 号会被内核回收；
//! 2. `socat -d -d` 的 stderr 每端恰好 1 行 `PTY is /dev/pts/N`。
//!
//! 对端二进制必须由 simulator 当前 HEAD 构建（T0a 守卫）；旧二进制会把
//! 「命令一律负确认」误判成插件缺陷。

mod common;

use common::test_data_dir;
use iec60870::asdu::Profile;
use iec60870::cs101::{Class, Config as Cs101Config, Cs101Link, Event as LinkEvent, LinkAddress};
use iec60870::driver::Output;
use iec60870::Asdu;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, ChildSpec, CtlMessage, DeviceSpec, HostKind, Hwid, InstConfig, InstId, PluginName,
    Sample,
};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_serial::SerialPortBuilderExt;
use tokio_util::sync::CancellationToken;

/// 101 的 ASDU 宽度（与 simulator 一致：COT2/CA1/IOA3）。
fn profile() -> Profile {
    Profile::IEC101
        .with_cot(iec60870::asdu::CotWidth::Two)
        .with_ca(iec60870::asdu::CaWidth::One)
        .with_ioa(iec60870::asdu::IoaWidth::Three)
}

const BASE_POINTS: &str = r#"  - name: b
    data_type: bool
    iec101: {ioa: 1}
    source: {step: {values: [false, true], hold_s: 1}}
  - name: f
    data_type: f32
    iec101: {ioa: 100}
    source: {sine: {amplitude: 10, period_s: 2, offset: 220}}
  - name: u
    data_type: u16
    iec101: {ioa: 200}
    source: {constant: {value: 1234}}
"#;

/// 写命令矩阵用的点：cb/cs 可写、ro 只读、dp/st/bo 覆盖其余命令形态。
const WRITE_POINTS: &str = r#"  - name: cb
    data_type: bool
    iec101: {ioa: 11, access: read_write}
  - name: cs
    data_type: f32
    iec101: {ioa: 12, access: read_write}
  - name: ro
    data_type: f32
    iec101: {ioa: 13}
    source: {constant: {value: 5}}
  - name: dpx
    data_type: u16
    iec101: {ioa: 15, asdu_type: m_dp_na_1, access: read_write}
  - name: stx
    data_type: i16
    iec101: {ioa: 16, asdu_type: m_st_na_1, access: read_write}
  - name: box
    data_type: u32
    iec101: {ioa: 19, asdu_type: m_bo_na_1, access: read_write}
"#;

fn sim_config(rest: u16, slave: &Path, points: &str) -> String {
    sim_config_with_push(rest, slave, points, 100)
}

fn sim_config_with_push(rest: u16, slave: &Path, points: &str, push_ms: u64) -> String {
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
iec101:
  serial: "{}"
  baud: 9600
  parity: even
  link_addr: 1
  ca: 1
  push_ms: {push_ms}
update_ms: 100
points:
{points}"#,
        slave.display()
    )
}

fn device(extra: Vec<ChildSpec>) -> DeviceSpec {
    let mut children = vec![
        ChildSpec {
            label: "b".into(),
            value: "iec101:1:1:sp".into(),
            r#type: "bool".into(),
            props: None,
        },
        ChildSpec {
            label: "f".into(),
            value: "iec101:1:100:nc".into(),
            r#type: "f32".into(),
            props: None,
        },
        ChildSpec {
            label: "u".into(),
            value: "iec101:1:200:nc".into(),
            r#type: "f32".into(),
            props: None,
        },
    ];
    children.extend(extra);
    DeviceSpec {
        label: "station".into(),
        value: "devI".into(),
        children,
        slave_id: None,
    }
}

fn write_children() -> Vec<ChildSpec> {
    vec![
        ChildSpec {
            label: "cb".into(),
            value: "iec101:1:11:sp".into(),
            r#type: "bool".into(),
            props: None,
        },
        ChildSpec {
            label: "cs".into(),
            value: "iec101:1:12:nc".into(),
            r#type: "f32".into(),
            props: None,
        },
        ChildSpec {
            label: "ro".into(),
            value: "iec101:1:13:nc".into(),
            r#type: "f32".into(),
            props: None,
        },
        ChildSpec {
            label: "dpx".into(),
            value: "iec101:1:15:dp".into(),
            r#type: "u16".into(),
            props: None,
        },
        ChildSpec {
            label: "stx".into(),
            value: "iec101:1:16:st".into(),
            r#type: "i16".into(),
            props: None,
        },
        ChildSpec {
            label: "box".into(),
            value: "iec101:1:19:bo".into(),
            r#type: "u32".into(),
            props: None,
        },
    ]
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    inst: String,
    metrics: Arc<rs_iot::process_metrics::ProcessMetrics>,
}

async fn setup(
    inst_id: &str,
    serial: &Path,
    extra_points: Vec<ChildSpec>,
    extra_cfg: serde_json::Value,
) -> Env {
    let data_dir = test_data_dir(&format!("iec101-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings = common::register_devices_as_models(
        &client,
        inst_id,
        "iec101Client",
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
        "serial": serial.display().to_string(),
        "baud": 9600,
        "parity": "even",
        "link_addr": 1,
        "ca": 1,
        "cot_width": 2,
        "ca_width": 1,
        "ioa_width": 3,
        "response_timeout_ms": 1000,
        "retries": 3,
        "poll_interval_ms": 100,
        "reset_interval_s": 2,
        "char_timeout_ms": 300,
        "gi_on_start": true,
        "reconnect_secs": 1,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), extra_cfg.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it iec101".into(),
        app_code: PluginName::new("iec101Client"),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start iec101");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
        inst: inst_id.to_string(),
        metrics,
    }
}

async fn teardown(env: Env) {
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

async fn write_and_ack(env: &Env, devid: &str, data: serde_json::Value) -> Result<(), String> {
    let req_id = format!(
        "{}-{}",
        env.inst,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let rx = env.mgr.begin_write_ack(&req_id);
    let sent = env.mgr.send_ctl(
        &env.inst,
        CtlMessage {
            instance: InstId::new(env.inst.clone()),
            devid: devid.to_string(),
            cmd: "write".into(),
            data: data.to_string(),
            request_id: Some(req_id.clone()),
        },
    );
    assert!(sent, "send_ctl 应找到运行中的实例 {}", env.inst);
    match tokio::time::timeout(Duration::from_secs(8), rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => panic!("写回执槽被取消: {e}"),
        Err(_) => panic!("8s 内未收到写回执"),
    }
}

async fn clock_sync_and_ack(env: &Env) -> Result<(), String> {
    let req_id = format!(
        "{}-clock-{}",
        env.inst,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let rx = env.mgr.begin_write_ack(&req_id);
    let sent = env.mgr.send_ctl(
        &env.inst,
        CtlMessage {
            instance: InstId::new(env.inst.clone()),
            devid: "devI".into(),
            cmd: "clock_sync".into(),
            data: "{}".into(),
            request_id: Some(req_id.clone()),
        },
    );
    assert!(sent, "send_ctl 应找到运行中的实例 {}", env.inst);
    match tokio::time::timeout(Duration::from_secs(8), rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => panic!("对时回执槽被取消: {e}"),
        Err(_) => panic!("8s 内未收到对时回执"),
    }
}

async fn wait_rtdata_f64(env: &Env, tag: &str, pred: impl Fn(f64) -> bool) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(v) = common::rtdata_f64(&env.client, "devI", tag).await {
            if pred(v) {
                return v;
            }
        }
        if Instant::now() > deadline {
            panic!(
                "rtdata devI.{tag} 未在期限内满足条件（最后值 {:?}）",
                common::rtdata_f64(&env.client, "devI", tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 建一套「simulator + PTY + 插件」；返回 (env, sim, pty)。
async fn start_stack(
    inst_id: &str,
    sim_name: &str,
    rest: u16,
    points: &str,
    extra_points: Vec<ChildSpec>,
    extra_cfg: serde_json::Value,
) -> Option<(Env, common::SimGuard, common::PtyPair)> {
    if !common::require_fresh_simulator() {
        return None;
    }
    let pty = common::spawn_pty_pair(sim_name)?;
    let sim =
        common::spawn_simulator(sim_name, &sim_config(rest, &pty.slave, points), rest).await?;
    let env = setup(inst_id, &pty.master, extra_points, extra_cfg).await;
    Some((env, sim, pty))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_gi_and_spontaneous_to_rtdata() {
    let Some((env, _sim, _pty)) =
        start_stack("igi", "iec101-gi", 24200, BASE_POINTS, vec![], json!({})).await
    else {
        return;
    };

    // GI 三点的静态值。
    wait_rtdata_f64(&env, "u", |v| v == 1234.0).await;
    wait_rtdata_f64(&env, "f", |v| (209.0..=231.0).contains(&v)).await;
    let b0 = common::rtdata_bool(&env.client, "devI", "b").await;
    assert!(b0.is_some(), "bool 点应落 rtdata");

    // 自发上送：正弦点继续变化（不是只拿总召快照）；bool 点按 hold_s=1 翻转。
    let first = common::rtdata_f64(&env.client, "devI", "f").await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let now = common::rtdata_f64(&env.client, "devI", "f").await;
        if now.is_some_and(|v| (v - first).abs() > 1e-4) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "6s 内 f 点未变化（{first} → {now:?}）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let now = common::rtdata_bool(&env.client, "devI", "b").await;
        if now != b0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "6s 内 b 点未翻转（{b0:?} → {now:?}）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_write_positive_and_readback() {
    let Some((env, _sim, _pty)) = start_stack(
        "iwr",
        "iec101-wr",
        24201,
        &format!("{BASE_POINTS}{WRITE_POINTS}"),
        write_children(),
        json!({}),
    )
    .await
    else {
        return;
    };
    wait_rtdata_f64(&env, "u", |v| v == 1234.0).await;

    write_and_ack(&env, "devI", json!({"tag": "cb", "value": true}))
        .await
        .expect("可写点必须正向确认");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if common::rtdata_bool(&env.client, "devI", "cb").await == Some(true) {
            break;
        }
        assert!(Instant::now() < deadline, "写后 5s 内 cb 未变为 true");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 设定值：写 12.5 → 自发/总召读回。
    write_and_ack(&env, "devI", json!({"tag": "cs", "value": 12.5}))
        .await
        .expect("可写设定值必须正向确认");
    wait_rtdata_f64(&env, "cs", |v| (v - 12.5).abs() < 1e-3).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_write_negative_confirmation_yields_err() {
    let Some((env, _sim, _pty)) = start_stack(
        "ineg",
        "iec101-neg",
        24202,
        &format!("{BASE_POINTS}{WRITE_POINTS}"),
        write_children(),
        json!({}),
    )
    .await
    else {
        return;
    };
    wait_rtdata_f64(&env, "u", |v| v == 1234.0).await;

    let before = common::rtdata_ts(&env.client, "devI", "f").await;
    let err = write_and_ack(&env, "devI", json!({"tag": "ro", "value": 1.0}))
        .await
        .expect_err("只读点必须负确认");
    assert!(
        err.contains("负确认") && err.contains("IOA 13"),
        "错误文本应含负确认与 IOA，实际: {err}"
    );

    // 负确认是业务失败，不得重连/停采：f 点时间戳继续前进。
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let now = common::rtdata_ts(&env.client, "devI", "f").await;
        if now.is_some() && now != before {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "负确认后采集停摆（{before:?} → {now:?}）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_sbo_select_then_execute_and_actterm_is_not_a_stale_ack() {
    let Some((env, _sim, _pty)) = start_stack(
        "isbo",
        "iec101-sbo",
        24203,
        &format!("{BASE_POINTS}{WRITE_POINTS}"),
        write_children(),
        json!({"select_before_operate": true}),
    )
    .await
    else {
        return;
    };
    wait_rtdata_f64(&env, "u", |v| v == 1234.0).await;

    // 第一次写：select 正向 → execute 正向 + ACTTERM。
    write_and_ack(&env, "devI", json!({"tag": "cb", "value": true}))
        .await
        .expect("SBO 两段必须完成");
    wait_rtdata_f64_bool(&env, "cb", true).await;

    // 紧接着第二次写：上一条的 ACTTERM 若被当成本次确认，会提前成功（值可能没写）。
    // 这里写 false，必须真正生效——这是对「ACTTERM 不得作为执行确认」的回归。
    write_and_ack(&env, "devI", json!({"tag": "cb", "value": false}))
        .await
        .expect("SBO 第二次写必须完成");
    wait_rtdata_f64_bool(&env, "cb", false).await;
    teardown(env).await;
}

async fn wait_rtdata_f64_bool(env: &Env, tag: &str, want: bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if common::rtdata_bool(&env.client, "devI", tag).await == Some(want) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "写后 5s 内 {tag} 未变为 {want}（最后值 {:?}）",
            common::rtdata_bool(&env.client, "devI", tag).await
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_clock_sync_gets_positive_echo() {
    let Some((env, _sim, _pty)) =
        start_stack("ics", "iec101-cs", 24204, BASE_POINTS, vec![], json!({})).await
    else {
        return;
    };
    wait_rtdata_f64(&env, "u", |v| v == 1234.0).await;
    clock_sync_and_ack(&env)
        .await
        .expect("对时应对端 COT=7 接受");
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_reconnects_after_link_loss() {
    if !common::require_fresh_simulator() {
        return;
    }
    // 稳定配置路径：插件每次重连都重新 open()，符号链接在打开时解析。
    let dir = test_data_dir("iec101-rc-link");
    std::fs::create_dir_all(&dir).expect("create test dir");
    let link = dir.join("master.serial");

    let Some(mut pty1) = common::spawn_pty_pair("iec101-rc1") else {
        return;
    };
    common::relink_pty(&link, &pty1.master).expect("link pty1");
    let Some(mut sim1) = common::spawn_simulator(
        "iec101-rc1",
        &sim_config(24205, &pty1.slave, BASE_POINTS),
        24205,
    )
    .await
    else {
        return;
    };
    let env = setup("irc", &link, vec![], json!({})).await;
    wait_rtdata_f64(&env, "u", |v| v == 1234.0).await;
    let before = common::rtdata_ts(&env.client, "devI", "u").await;

    // 断链：杀 simulator + socat（主站端读会 EIO，插件进入重连）。
    sim1.kill();
    pty1.kill();
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // 新 PTY 对 + 新符号链接 + 新 simulator。
    let Some(pty2) = common::spawn_pty_pair("iec101-rc2") else {
        return;
    };
    common::relink_pty(&link, &pty2.master).expect("link pty2");
    let Some(_sim2) = common::spawn_simulator(
        "iec101-rc2",
        &sim_config(24206, &pty2.slave, BASE_POINTS),
        24206,
    )
    .await
    else {
        return;
    };

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let now = common::rtdata_ts(&env.client, "devI", "u").await;
        if now.is_some() && now != before {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "重连+总召后 30s 内 rtdata 时间戳未前进（{before:?} → {now:?}）"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let stat = rs_iot::db::stat::read(&env.client, "irc")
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
        "断链重连后 reconnects 计数应 >=1，实际 {reconnects}"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_shutdown_finishes_within_two_seconds() {
    let Some((env, _sim, _pty)) = start_stack(
        "ishut",
        "iec101-shut",
        24207,
        BASE_POINTS,
        vec![],
        json!({}),
    )
    .await
    else {
        return;
    };
    wait_rtdata_f64(&env, "u", |v| v == 1234.0).await;
    let t0 = Instant::now();
    env.mgr.stop("ishut").await.expect("stop instance");
    let took = t0.elapsed();
    assert!(
        took < Duration::from_secs(2),
        "停机耗时 {took:?}，超过 2s 上限"
    );
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

// ---------------------------------------------------------------------------
// T4b：帧级 golden（不经插件，直接用 Cs101Link 主站收原始 ASDU 字节）
// ---------------------------------------------------------------------------

/// 固定点表：三常量点，值可精确预测（没有自发上送干扰 golden 序列）。
const GOLDEN_POINTS: &str = r#"  - name: sw
    data_type: bool
    iec101: {ioa: 1}
    source: {constant: {value: 1}}
  - name: volt
    data_type: f32
    iec101: {ioa: 100}
    source: {constant: {value: 220}}
  - name: cv
    data_type: u16
    iec101: {ioa: 200}
    source: {constant: {value: 1234}}
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_golden_asdu_bytes_for_gi() {
    if !common::require_fresh_simulator() {
        return;
    }
    let Some(pty) = common::spawn_pty_pair("iec101-golden") else {
        return;
    };
    let _sim = common::spawn_simulator(
        "iec101-golden",
        &sim_config(24208, &pty.slave, GOLDEN_POINTS),
        24208,
    )
    .await
    .expect("golden sim");

    // 主站：与插件同一条自管循环（handle_timeout + poll_output + 非阻塞读）。
    let mut port = tokio_serial::new(pty.master.to_str().unwrap(), 9600)
        .parity(tokio_serial::Parity::Even)
        .open_native_async()
        .expect("open master pty");
    let mut link = Cs101Link::primary(
        &[LinkAddress(1)],
        Cs101Config {
            response_timeout: Duration::from_millis(500),
            poll_interval: Duration::from_millis(100),
            char_timeout: Duration::from_millis(300),
            ..Cs101Config::default()
        },
    )
    .expect("link");
    let t0 = std::time::Instant::now();
    let now = || iec60870::time::Instant::from_nanos(t0.elapsed().as_nanos() as u64);
    let profile = profile();
    let mut buf = [0u8; 512];
    let mut started = false;
    let mut golden: Vec<Vec<u8>> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut gi_sent = false;

    while tokio::time::Instant::now() < deadline {
        link.handle_timeout(now());
        loop {
            match link.poll_output() {
                None => break,
                Some(Output::Transmit(bytes)) => {
                    port.write_all(&bytes).await.expect("write master");
                }
                Some(Output::Deadline(_)) => {}
                Some(Output::Event(ev)) => match ev {
                    LinkEvent::Started { .. } => {
                        started = true;
                        if !gi_sent {
                            let gi = Asdu::new(
                                iec60870::types::CommonAddress(1),
                                iec60870::types::Cot::ACTIVATION,
                                iec60870::asdu::InformationObject::new(
                                    iec60870::types::Ioa(0),
                                    iec60870::types::Interrogation::STATION,
                                ),
                            );
                            let bytes = gi.to_vec(&profile).expect("encode gi");
                            link.submit(&bytes, Class::One, now()).expect("submit gi");
                            gi_sent = true;
                        }
                    }
                    LinkEvent::Asdu { asdu, .. } => {
                        let a = Asdu::decode(&asdu, &profile).expect("decode golden asdu");
                        // 只收 GI 对话（ActCon/COT20/ActTerm）；自发 COT=3 不要。
                        if matches!(a.cot.cause.value(), 7 | 10 | 20) {
                            golden.push(asdu);
                        }
                    }
                    LinkEvent::Closed(_) => break,
                    _ => {}
                },
            }
        }
        if started
            && golden.last().is_some_and(|last| {
                Asdu::decode(last, &profile)
                    .map(|a| a.cot.cause.value() == 10)
                    .unwrap_or(false)
            })
        {
            break;
        }
        tokio::select! {
            r = port.read(&mut buf) => {
                let n = r.expect("read master");
                assert!(n > 0, "master pty EOF");
                link.handle_input(&buf[..n], now());
            }
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
    }

    // 期望（COT2/CA1/IOA3；信息元素小端）：
    // ActCon 回显、3 个 COT=20 点（TI/IOA 顺序）、ActTerm。
    let actcon = vec![100, 1, 7, 0, 1, 0, 0, 0, 20];
    let sp_true = vec![1, 1, 20, 0, 1, 1, 0, 0, 1];
    // M_ME_NC_1 = short float (4B, 小端) + QDS (1B)；QDS=0 表示质量良好。
    let nc_220 = {
        let mut v = vec![13, 1, 20, 0, 1, 100, 0, 0];
        v.extend_from_slice(&220.0f32.to_le_bytes());
        v.push(0);
        v
    };
    let nc_1234 = {
        let mut v = vec![13, 1, 20, 0, 1, 200, 0, 0];
        v.extend_from_slice(&1234.0f32.to_le_bytes());
        v.push(0);
        v
    };
    let actterm = vec![100, 1, 10, 0, 1, 0, 0, 0, 20];
    let expected = vec![actcon, sp_true, nc_220, nc_1234, actterm];
    assert_eq!(
        golden, expected,
        "GI 的 ASDU 字节序列必须与 golden 完全一致（wire 漂移直接判红）"
    );

    // 断言灵敏度自检：故意篡改一个元素字节，golden 必须不再相等。
    let mut tampered = expected.clone();
    tampered[1][8] ^= 0x01;
    assert_ne!(golden, tampered, "篡改一个元素字节后 golden 必须失配");
}

/// §6.3 速率档：`push_ms=50` 压测 30s——解码/未知点/未确认/链路停止计数必须为 0。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iec101_soak_push_50ms_30s() {
    if !common::require_fresh_simulator() {
        return;
    }
    let Some(pty) = common::spawn_pty_pair("iec101-soak") else {
        return;
    };
    let Some(sim) = common::spawn_simulator(
        "iec101-soak",
        &sim_config_with_push(24209, &pty.slave, BASE_POINTS, 50),
        24209,
    )
    .await
    else {
        return;
    };
    let env = setup("isoak", &pty.master, vec![], json!({})).await;
    wait_rtdata_f64(&env, "u", |v| v == 1234.0).await;
    let rss0 = common::rss_kib();
    tokio::time::sleep(Duration::from_secs(30)).await;
    env.mgr.stop("isoak").await.expect("stop");
    let stat = rs_iot::db::stat::read(&env.client, "isoak")
        .await
        .expect("stat read")
        .expect("stat exists");
    for key in [
        "decode_errors",
        "unknown_updates",
        "unconfirmed",
        "link_stopped",
    ] {
        let v = stat
            .extra
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        assert_eq!(v, 0, "30s 压测期间 {key} 应为 0（实际 {v}）");
    }
    let samples = env
        .metrics
        .samples_out_count
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        samples > 100,
        "30s 压测应至少产出 100 个 Sample，实际 {samples}"
    );
    if let (Some(a), Some(b)) = (rss0, common::rss_kib()) {
        assert!(
            b.saturating_sub(a) < 128 * 1024,
            "30s 压测 RSS 增长 {} KiB（上限 128 MiB）",
            b.saturating_sub(a)
        );
    }
    drop(sim);
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}
