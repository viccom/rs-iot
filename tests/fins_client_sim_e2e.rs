#![cfg(feature = "fins")]
//! finsClient 端到端：对 **`../simulator` 真实 FINS UDP/TCP server** 跑读 / 写 / 回读 /
//! 坏值，以及 u16/i16/u32/i32/f32/bool 六类型读写矩阵（开发计划 §4.1 真对端档）。
//!
//! 对端不可用时 SKIP（`spawn_simulator` 打印原因）。

mod common;

use common::test_data_dir;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, ChildSpec, CtlMessage, DeviceSpec, HostKind, Hwid, InstConfig, InstId, PluginName,
    Sample,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// 每个用例独立的 (FINS 端口, simulator REST 端口)。
const UDP: (u16, u16) = (24960, 24962);
const TCP: (u16, u16) = (24961, 24963);
const WRITE: (u16, u16) = (24964, 24965);
const BAD: (u16, u16) = (24966, 24967);
const ORDER_LOW: (u16, u16) = (24968, 24970);
const ORDER_HIGH: (u16, u16) = (24969, 24971);
const STOP_TCP: (u16, u16) = (24972, 24974);
const STOP_UDP: (u16, u16) = (24973, 24975);
const STOP_WRITE: (u16, u16) = (24976, 24978);
/// 六类型读写矩阵专用 (FINS UDP, REST)。
const MATRIX: (u16, u16) = (24977, 24979);

/// simulator 点表：DM100 u16 / DM110 f32 / DM120 u32 / CIO0.5 bool / DM200 可写 u16。
fn sim_config(udp: Option<u16>, tcp: Option<u16>, rest: u16) -> String {
    sim_config_order(udp, tcp, rest, "low_high")
}

fn sim_config_order(udp: Option<u16>, tcp: Option<u16>, rest: u16, order: &str) -> String {
    let udp_bind = udp.map_or("off".to_string(), |p| format!("\"127.0.0.1:{p}\""));
    let tcp_bind = tcp.map_or("off".to_string(), |p| format!("\"127.0.0.1:{p}\""));
    format!(
        r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
rest:
  bind: "127.0.0.1:{rest}"
iec104:
  bind: "off"
update_ms: 100
points:
  - name: temp1
    data_type: u16
    source: {{constant: {{value: 4660}}}}
  - name: wave
    data_type: f32
    source: {{constant: {{value: 1.5}}}}
  - name: pump
    data_type: bool
    source: {{step: {{values: [true, false], hold_s: 30}}}}
  - name: count
    data_type: u32
    source: {{constant: {{value: 305419896}}}}
  - name: setp
    data_type: u16
fins:
  udp_bind: {udp_bind}
  tcp_bind: {tcp_bind}
  node: 1
  word_order: {order}
  points:
    - {{ point: temp1, area: DM, address: 100, type: u16 }}
    - {{ point: wave, area: DM, address: 110, type: f32 }}
    - {{ point: count, area: DM, address: 120, type: u32 }}
    - {{ point: pump, area: CIO, address: 0, bit: 5, type: bool }}
    - {{ point: setp, area: DM, address: 200, type: u16 }}
"#
    )
}

/// 六类型读写矩阵点表：每种类型一个只读点、一个可写点（无 source = 可写）。
fn sim_config_matrix(udp: u16, rest: u16) -> String {
    format!(
        r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
rest:
  bind: "127.0.0.1:{rest}"
iec104:
  bind: "off"
update_ms: 100
points:
  - name: temp1
    data_type: u16
    source: {{constant: {{value: 4660}}}}
  - name: read_i16
    data_type: i16
    source: {{constant: {{value: -1234}}}}
  - name: read_i32
    data_type: i32
    source: {{constant: {{value: -123456789}}}}
  - name: wave
    data_type: f32
    source: {{constant: {{value: 1.5}}}}
  - name: pump
    data_type: bool
    source: {{constant: {{value: 1}}}}
  - name: count
    data_type: u32
    source: {{constant: {{value: 305419896}}}}
  - name: w_u16
    data_type: u16
  - name: w_i16
    data_type: i16
  - name: w_u32
    data_type: u32
  - name: w_i32
    data_type: i32
  - name: w_f32
    data_type: f32
  - name: w_bool
    data_type: bool
fins:
  udp_bind: "127.0.0.1:{udp}"
  tcp_bind: "off"
  node: 1
  word_order: low_high
  points:
    - {{ point: temp1,    area: DM,  address: 100, type: u16 }}
    - {{ point: read_i16, area: DM,  address: 102, type: i16 }}
    - {{ point: read_i32, area: DM,  address: 106, type: i32 }}
    - {{ point: wave,     area: DM,  address: 110, type: f32 }}
    - {{ point: count,    area: DM,  address: 120, type: u32 }}
    - {{ point: w_u16,    area: DM,  address: 200, type: u16 }}
    - {{ point: w_i16,    area: DM,  address: 202, type: i16 }}
    - {{ point: w_u32,    area: DM,  address: 204, type: u32 }}
    - {{ point: w_i32,    area: DM,  address: 206, type: i32 }}
    - {{ point: w_f32,    area: DM,  address: 208, type: f32 }}
    - {{ point: pump,     area: CIO, address: 0, bit: 5, type: bool }}
    - {{ point: w_bool,   area: CIO, address: 0, bit: 6, type: bool }}
"#
    )
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    inst: String,
}

fn fins_device(extra: Vec<ChildSpec>) -> DeviceSpec {
    let mut dev = DeviceSpec {
        label: "plc".into(),
        value: "devF".into(),
        children: vec![
            ChildSpec {
                label: "temp".into(),
                value: "fins:DM:100:u16".into(),
                r#type: "u16".into(),
                props: None,
            },
            ChildSpec {
                label: "wave".into(),
                value: "fins:DM:110:f32".into(),
                r#type: "f32".into(),
                props: None,
            },
            ChildSpec {
                label: "pump".into(),
                value: "fins:CIO:0.5:bool".into(),
                r#type: "bool".into(),
                props: None,
            },
            ChildSpec {
                label: "count".into(),
                value: "fins:DM:120:u32".into(),
                r#type: "u32".into(),
                props: None,
            },
        ],
        slave_id: None,
    };
    dev.children.extend(extra);
    dev
}

async fn setup_with(inst_id: &str, port: u16, transport: &str, children: Vec<ChildSpec>) -> Env {
    setup_with_cfg(inst_id, port, transport, children, json!({})).await
}

async fn setup_with_cfg(
    inst_id: &str,
    port: u16,
    transport: &str,
    children: Vec<ChildSpec>,
    extra: serde_json::Value,
) -> Env {
    let data_dir = test_data_dir(&format!("fins-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings = common::register_devices_as_models(
        &client,
        inst_id,
        "finsClient",
        vec![fins_device(children)],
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
        metrics,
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
        "endpoint": format!("127.0.0.1:{port}"),
        "transport": transport,
        "period": 1,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it fins".into(),
        app_code: PluginName::new("finsClient"),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start fins");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
        inst: inst_id.to_string(),
    }
}

async fn teardown(env: Env) {
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

/// 本机 /proc/net/tcp 中「本地端口 = port 且 ESTABLISHED」的条目数。
/// 客户端与服务端同机：服务端 accepted socket 的 local port 即 FINS 端口。
fn established_conns(port: u16) -> usize {
    let Ok(text) = std::fs::read_to_string("/proc/net/tcp") else {
        return 0;
    };
    text.lines()
        .skip(1)
        .filter(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 4 {
                return false;
            }
            let Some((_, raw_port)) = fields[1].rsplit_once(':') else {
                return false;
            };
            let Ok(local_port) = u16::from_str_radix(raw_port, 16) else {
                return false;
            };
            local_port == port && fields[3] == "01"
        })
        .count()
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
    match tokio::time::timeout(Duration::from_secs(6), rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => panic!("写回执槽被取消: {e}"),
        Err(_) => panic!("6s 内未收到写回执"),
    }
}

async fn wait_sim_point(rest: u16, name: &str, want: f64, timeout: Duration) -> f64 {
    let deadline = tokio::time::Instant::now() + timeout;
    let url = format!("http://127.0.0.1:{rest}/api/points/{name}");
    let mut last = f64::NAN;
    loop {
        if let Ok(resp) = reqwest::get(&url).await {
            if let Ok(v) = resp.json::<serde_json::Value>().await {
                last = v
                    .get("value")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(f64::NAN);
                if last == want {
                    return last;
                }
            }
        }
        if tokio::time::Instant::now() > deadline {
            panic!("对端点位 {name} 未在期限内变为 {want}（最后读到 {last}）");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_sim_bool(rest: u16, name: &str, want: bool, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    let url = format!("http://127.0.0.1:{rest}/api/points/{name}");
    loop {
        if let Ok(resp) = reqwest::get(&url).await {
            if let Ok(v) = resp.json::<serde_json::Value>().await {
                // simulator REST 的 value 统一是 f64（bool 存为 1.0/0.0）。
                let got = v
                    .get("value")
                    .and_then(serde_json::Value::as_f64)
                    .map(|x| x != 0.0);
                if got == Some(want) {
                    return want;
                }
            }
        }
        if tokio::time::Instant::now() > deadline {
            panic!("对端 bool 点位 {name} 未在期限内变为 {want}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 六类型读写矩阵：每种类型读一个只读点、写一个可写点，写后同时校验
/// simulator REST 生效与插件下一轮 rtdata 回读。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_six_type_read_write_matrix() {
    let (port, rest) = MATRIX;
    let Some(_sim) =
        common::spawn_simulator("fins-matrix", &sim_config_matrix(port, rest), rest).await
    else {
        return;
    };
    let child = |label: &str, addr: &str, ty: &str| ChildSpec {
        label: label.into(),
        value: addr.into(),
        r#type: ty.into(),
        props: None,
    };
    let env = setup_with(
        "fmatrix",
        port,
        "udp",
        vec![
            child("read_i16", "fins:DM:102:i16", "i16"),
            child("read_i32", "fins:DM:106:i32", "i32"),
            child("w_u16", "fins:DM:200:u16", "u16"),
            child("w_i16", "fins:DM:202:i16", "i16"),
            child("w_u32", "fins:DM:204:u32", "u32"),
            child("w_i32", "fins:DM:206:i32", "i32"),
            child("w_f32", "fins:DM:208:f32", "f32"),
            child("w_bool", "fins:CIO:0.6:bool", "bool"),
        ],
    )
    .await;

    for (tag, want) in [
        ("temp", 4660.0),
        ("read_i16", -1234.0),
        ("read_i32", -123_456_789.0),
        ("wave", 1.5),
        ("count", 305_419_896.0),
    ] {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            if common::rtdata_f64(&env.client, "devF", tag).await == Some(want) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "读类型 {tag} 未在 8s 内变为 {want}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    assert_eq!(
        common::rtdata_bool(&env.client, "devF", "pump").await,
        Some(true),
        "bool 读类型必须为 true"
    );

    for (tag, value, want) in [
        ("w_u16", json!(4321), 4321.0),
        ("w_i16", json!(-4321), -4321.0),
        ("w_u32", json!(305_419_896), 305_419_896.0),
        ("w_i32", json!(-987_654_321), -987_654_321.0),
        ("w_f32", json!(-12.75), -12.75),
    ] {
        write_and_ack(&env, "devF", json!({"tag": tag, "value": value}))
            .await
            .unwrap_or_else(|e| panic!("写 {tag} 失败: {e}"));
        wait_sim_point(rest, tag, want, Duration::from_secs(5)).await;
        common::wait_hget_contains(
            &env.client,
            "rtdata:devF",
            &format!("devF.{tag}"),
            &format!("{want}"),
            Duration::from_secs(5),
        )
        .await
        .unwrap_or_else(|e| panic!("写后回读 {tag} 失败: {e}"));
    }
    write_and_ack(&env, "devF", json!({"tag": "w_bool", "value": true}))
        .await
        .expect("写 bool 类型应成功");
    wait_sim_bool(rest, "w_bool", true, Duration::from_secs(5)).await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.w_bool",
        "true",
        Duration::from_secs(5),
    )
    .await
    .expect("写 bool 后插件应回读 true");
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_udp_read_roundtrip_to_rtdata() {
    let (port, rest) = UDP;
    let Some(_sim) =
        common::spawn_simulator("fins-udp", &sim_config(Some(port), None, rest), rest).await
    else {
        return;
    };
    let env = setup_with("fudp", port, "udp", vec![]).await;

    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("u16 点应落 rtdata");
    assert_eq!(
        common::rtdata_f64(&env.client, "devF", "wave").await,
        Some(1.5),
        "f32 点应为 1.5（low-high 字序）"
    );
    assert_eq!(
        common::rtdata_bool(&env.client, "devF", "pump").await,
        Some(true),
        "bool 点应为 true"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_tcp_read_roundtrip_to_rtdata() {
    let (port, rest) = TCP;
    let Some(_sim) =
        common::spawn_simulator("fins-tcp", &sim_config(None, Some(port), rest), rest).await
    else {
        return;
    };
    let env = setup_with("ftcp", port, "tcp", vec![]).await;

    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("TCP 档 u16 点应落 rtdata");
    assert_eq!(
        common::rtdata_f64(&env.client, "devF", "wave").await,
        Some(1.5),
        "TCP 档 f32 点应为 1.5"
    );
    assert_eq!(
        common::rtdata_bool(&env.client, "devF", "pump").await,
        Some(true),
        "TCP 档 bool 点应为 true"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_write_lands_on_simulator_and_acks() {
    let (port, rest) = WRITE;
    let Some(_sim) =
        common::spawn_simulator("fins-wr", &sim_config(Some(port), None, rest), rest).await
    else {
        return;
    };
    let env = setup_with_cfg(
        "fwr",
        port,
        "udp",
        vec![
            ChildSpec {
                label: "setp".into(),
                value: "fins:DM:200:u16".into(),
                r#type: "u16".into(),
                props: None,
            },
            ChildSpec {
                label: "spare".into(),
                value: "fins:DM:300:u16".into(),
                r#type: "u16".into(),
                props: None,
            },
        ],
        json!({"verify_write": true}),
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("先确认连接与采集正常");

    write_and_ack(&env, "devF", json!({"tag": "setp", "value": 4321}))
        .await
        .expect("HMI tag 写应成功");
    wait_sim_point(rest, "setp", 4321.0, Duration::from_secs(5)).await;

    write_and_ack(
        &env,
        "devF",
        json!({"address": "fins:DM:200:u16", "value": 1234}),
    )
    .await
    .expect("原生 address 写应成功");
    wait_sim_point(rest, "setp", 1234.0, Duration::from_secs(5)).await;

    let err = write_and_ack(
        &env,
        "devF",
        json!({"address": "fins:DM:300:u16", "value": 1}),
    )
    .await
    .expect_err("未映射地址必须回流 Err");
    assert!(
        err.contains("11:03"),
        "错误文本应含对端 end code 11:03，实际: {err}"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_unmapped_read_is_null_others_keep_flowing() {
    let (port, rest) = BAD;
    let Some(_sim) =
        common::spawn_simulator("fins-bad", &sim_config(Some(port), None, rest), rest).await
    else {
        return;
    };
    let env = setup_with(
        "fbad",
        port,
        "udp",
        vec![ChildSpec {
            label: "spare".into(),
            value: "fins:DM:300:u16".into(),
            r#type: "u16".into(),
            props: None,
        }],
    )
    .await;

    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("坏点不应影响其它点");
    assert_eq!(
        common::rtdata_value(&env.client, "devF", "spare").await,
        None,
        "坏值点不得写入 rtdata"
    );

    env.mgr.stop("fbad").await.expect("stop fbad");
    let raw = env
        .client
        .execute_value("GET", &["stat:fbad"])
        .await
        .unwrap_or(lux::EmbeddedValue::Nil);
    let stat_json = match &raw {
        lux::EmbeddedValue::Bulk(b) => String::from_utf8_lossy(b).to_string(),
        lux::EmbeddedValue::Simple(x) => x.clone(),
        _ => String::new(),
    };
    let bad = serde_json::from_str::<serde_json::Value>(&stat_json)
        .ok()
        .and_then(|v| v.get("point_bad_count").and_then(|c| c.as_u64()))
        .unwrap_or(0);
    assert!(
        bad > 0,
        "坏值未计入 point_bad_count（可能被装配期跳过 = 假绿）：stat={stat_json}"
    );
    teardown(env).await;
}

async fn assert_word_order_values(env: &Env) {
    // f32 1.5 = 0x3FC00000、u32 0x12345678：两种字序下若插件硬编码单一档必然读错。
    assert_eq!(
        common::rtdata_f64(&env.client, "devF", "wave").await,
        Some(1.5),
        "f32 应按配置字序还原为 1.5"
    );
    assert_eq!(
        common::rtdata_f64(&env.client, "devF", "count").await,
        Some(305_419_896.0),
        "u32 应按配置字序还原为 0x12345678"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_word_order_low_high_reads_f32_and_u32() {
    let (port, rest) = ORDER_LOW;
    let Some(_sim) = common::spawn_simulator(
        "fins-wl",
        &sim_config_order(Some(port), None, rest, "low_high"),
        rest,
    )
    .await
    else {
        return;
    };
    let env = setup_with_cfg(
        "fwl",
        port,
        "udp",
        vec![],
        json!({"word_order": "low_high"}),
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("先确认采集正常");
    assert_word_order_values(&env).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_word_order_high_low_reads_f32_and_u32() {
    let (port, rest) = ORDER_HIGH;
    let Some(_sim) = common::spawn_simulator(
        "fins-wh",
        &sim_config_order(Some(port), None, rest, "high_low"),
        rest,
    )
    .await
    else {
        return;
    };
    let env = setup_with_cfg(
        "fwh",
        port,
        "udp",
        vec![],
        json!({"word_order": "high_low"}),
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("先确认采集正常");
    assert_word_order_values(&env).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_tcp_stop_is_prompt_and_closes_peer_connection() {
    let (port, rest) = STOP_TCP;
    let Some(_sim) =
        common::spawn_simulator("fins-stop-tcp", &sim_config(None, Some(port), rest), rest).await
    else {
        return;
    };
    let env = setup_with("fstoptcp", port, "tcp", vec![]).await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("先确认采集正常");

    // 等 TCP 连接建立（simulator 侧 accepted socket）。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while established_conns(port) == 0 {
        if tokio::time::Instant::now() > deadline {
            panic!("5s 内未见 FINS/TCP 已建立连接（port={port}）");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let before = common::rtdata_ts(&env.client, "devF", "temp").await;
    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(3), env.mgr.stop("fstoptcp"))
        .await
        .expect("stop 必须在 3s 内返回（规范 C-2）")
        .expect("stop 应成功");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "stop 耗时 {:?}，超过 3s",
        started.elapsed()
    );

    // 对端 accepted socket 必须归零（连接真正关闭，不是只停采集）。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if established_conns(port) == 0 {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            panic!(
                "停机 3s 后 FINS/TCP 仍残留已建立连接：{}",
                established_conns(port)
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 停止后不得再有新的 rtdata 写入。
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        common::rtdata_ts(&env.client, "devF", "temp").await,
        before,
        "停机后 rtdata 时间戳仍在前移"
    );
    teardown(env).await;
}

/// R8：写命令在等对端响应时，停机不得被 io_timeout 拖住；必须中断并回执失败。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_stop_interrupts_blocked_write() {
    let (port, rest) = STOP_WRITE;
    let Some(sim) =
        common::spawn_simulator("fins-stop-write", &sim_config(None, Some(port), rest), rest).await
    else {
        return;
    };
    let env = setup_with_cfg(
        "fstopwrite",
        port,
        "tcp",
        vec![ChildSpec {
            label: "setp".into(),
            value: "fins:DM:200:u16".into(),
            r#type: "u16".into(),
            props: None,
        }],
        // 拉长采集周期，避免写等待期间撞上下一次读 tick；5s io_timeout 足够证明停机不等它。
        json!({"period": 10, "timeout_ms": 5000}),
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(15),
    )
    .await
    .expect("先确认采集正常");

    // 对端冻结但 TCP 仍 ESTABLISHED：写请求发得出去、响应永远不回。
    sim.pause();
    let req_id = format!("fstopwrite-{}", std::process::id());
    let rx = env.mgr.begin_write_ack(&req_id);
    assert!(
        env.mgr.send_ctl(
            "fstopwrite",
            CtlMessage {
                instance: InstId::new("fstopwrite".to_string()),
                devid: "devF".to_string(),
                cmd: "write".into(),
                data: json!({"tag": "setp", "value": 1}).to_string(),
                request_id: Some(req_id),
            },
        ),
        "send_ctl 应命中运行中的实例"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;

    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(2), env.mgr.stop("fstopwrite"))
        .await
        .expect("停机必须在 2s 内返回，不能被写命令的 5s io_timeout 拖住")
        .expect("stop 应成功");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "停机耗时 {:?}",
        started.elapsed()
    );
    let ack = tokio::time::timeout(Duration::from_secs(2), rx)
        .await
        .expect("停机后写回执槽必须被回报")
        .expect("写回执槽被取消");
    let err = ack.expect_err("停机中断的写命令必须回执 Err");
    assert!(
        err.contains("实例停止"),
        "回执必须来自停机中断（而不是写超时），实际: {err}"
    );
    sim.resume();
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fins_udp_stop_stops_rtdata() {
    let (port, rest) = STOP_UDP;
    let Some(_sim) =
        common::spawn_simulator("fins-stop-udp", &sim_config(Some(port), None, rest), rest).await
    else {
        return;
    };
    let env = setup_with("fstopudp", port, "udp", vec![]).await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devF",
        "devF.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("先确认采集正常");

    tokio::time::sleep(Duration::from_millis(1500)).await;
    let before = common::rtdata_ts(&env.client, "devF", "temp").await;
    tokio::time::timeout(Duration::from_secs(3), env.mgr.stop("fstopudp"))
        .await
        .expect("stop 必须在 3s 内返回（规范 C-2）")
        .expect("stop 应成功");
    let stopped_at = common::rtdata_ts(&env.client, "devF", "temp").await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(
        common::rtdata_ts(&env.client, "devF", "temp").await,
        stopped_at,
        "UDP 停机后 rtdata 时间戳仍在前进（before={before:?}）"
    );
    teardown(env).await;
}
