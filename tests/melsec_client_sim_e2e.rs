#![cfg(feature = "melsec")]
//! melsecClient 端到端：对 **`../simulator` 真实 MELSEC server** 跑读 / 写 / 回读 /
//! 坏值 / 断线重连，以及 u16/i16/u32/i32/f32/bool 六类型读写矩阵（开发计划 §4.1 真对端档）。
//!
//! 对端不可用时 SKIP（`spawn_simulator` 打印原因）。
//! 端口 24106（MC）/ 24113（simulator REST 观察口）——避开工作区正式实例与 simulator
//! 自身测试。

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

/// 每个用例一对独立端口（同 binary 内测试并行，不能共用监听端口）。
const PORTS: &[(u16, u16)] = &[
    (24106, 24113),
    (24107, 24114),
    (24108, 24115),
    (24109, 24116),
    (24110, 24117),
    (24111, 24118),
    (24112, 24119),
];
/// 六类型读写矩阵专用 (MC, REST)。
const MATRIX: (u16, u16) = (24131, 24132);

/// simulator 点表：三个已映射点（u16 / f32 / bool）。`pump` 用 step + hold_s
/// 避免以刷新率翻转（工作区 AGENTS 约定）。
///
/// `bad_point=true` 时**不**映射 D500——插件侧配了它，读它会让对端整段拒绝
/// （extent 之外），用来验证「单段坏值 → 该点 Null，其它点照常」。
fn sim_config(mc_port: u16, rest_port: u16, bad_point: bool) -> String {
    let mapped = if bad_point {
        ""
    } else {
        "    - { point: spare, device: D, address: 500, type: u16 }\n"
    };
    format!(
        r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
rest:
  bind: "127.0.0.1:{rest_port}"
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
  - name: spare
    data_type: u16
    source: {{constant: {{value: 7}}}}
  - name: setp
    data_type: u16
melsec:
  bind: "127.0.0.1:{mc_port}"
  frame: auto
  points:
    - {{ point: temp1, device: D, address: 100, type: u16 }}
    - {{ point: wave,  device: D, address: 110, type: f32 }}
    - {{ point: pump,  device: M, address: 10,  type: bool }}
    - {{ point: setp,  device: D, address: 200, type: u16 }}
{mapped}"#
    )
}

/// 六类型读写矩阵点表：每种类型一个只读点、一个可写点（无 source = 可写）。
fn sim_config_matrix(mc_port: u16, rest_port: u16) -> String {
    format!(
        r#"
modbus:
  bind: "off"
opcua:
  endpoint: "off"
rest:
  bind: "127.0.0.1:{rest_port}"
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
  - name: read_u32
    data_type: u32
    source: {{constant: {{value: 305419896}}}}
  - name: read_i32
    data_type: i32
    source: {{constant: {{value: -123456789}}}}
  - name: wave
    data_type: f32
    source: {{constant: {{value: 1.5}}}}
  - name: pump
    data_type: bool
    source: {{constant: {{value: 1}}}}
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
melsec:
  bind: "127.0.0.1:{mc_port}"
  frame: auto
  points:
    - {{ point: temp1,    device: D, address: 100, type: u16 }}
    - {{ point: read_i16, device: D, address: 102, type: i16 }}
    - {{ point: read_u32, device: D, address: 104, type: u32 }}
    - {{ point: read_i32, device: D, address: 106, type: i32 }}
    - {{ point: wave,     device: D, address: 110, type: f32 }}
    - {{ point: w_u16,    device: D, address: 200, type: u16 }}
    - {{ point: w_i16,    device: D, address: 202, type: i16 }}
    - {{ point: w_u32,    device: D, address: 204, type: u32 }}
    - {{ point: w_i32,    device: D, address: 206, type: i32 }}
    - {{ point: w_f32,    device: D, address: 208, type: f32 }}
    - {{ point: pump,     device: M, address: 10,  type: bool }}
    - {{ point: w_bool,   device: M, address: 11,  type: bool }}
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

fn melsec_device(extra: Vec<ChildSpec>) -> DeviceSpec {
    let mut dev = DeviceSpec {
        label: "plc".into(),
        value: "devM".into(),
        children: vec![
            ChildSpec {
                label: "temp".into(),
                value: "D100:u16".into(),
                r#type: "u16".into(),
                props: None,
            },
            ChildSpec {
                label: "wave".into(),
                value: "D110:f32".into(),
                r#type: "f32".into(),
                props: None,
            },
            ChildSpec {
                label: "pump".into(),
                value: "M10:bool".into(),
                r#type: "bool".into(),
                props: None,
            },
        ],
        slave_id: None,
    };
    dev.children.extend(extra);
    dev
}

/// 起 lux + melsecClient 实例（`extra` 覆盖 app_config；`mc_port` 指向对端）。
async fn setup_with(
    inst_id: &str,
    mc_port: u16,
    extra: serde_json::Value,
    children: Vec<ChildSpec>,
) -> Env {
    let data_dir = test_data_dir(&format!("melsec-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings = common::register_devices_as_models(
        &client,
        inst_id,
        "melsecClient",
        vec![melsec_device(children)],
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

    let mut cfg = json!({
        "endpoint": format!("127.0.0.1:{mc_port}"),
        "period": 1,
    });
    if let (Some(o), Some(e)) = (cfg.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it melsec".into(),
        app_code: PluginName::new("melsecClient"),
        app_type: AppType::South,
        auto_start: true,
        app_config: cfg,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start melsec");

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

/// 经与 REST/MQTT 相同的 `CtlRegistry` 通道投递写命令，并等待业务回执。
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

/// 轮询 simulator REST 点位值直到命中目标（写回经 image sync，非瞬时）。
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
async fn melsec_six_type_read_write_matrix() {
    let (mc, rest) = MATRIX;
    let Some(_sim) =
        common::spawn_simulator("melsec-matrix", &sim_config_matrix(mc, rest), mc).await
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
        "mmatrix",
        mc,
        json!({}),
        vec![
            child("read_i16", "D102:i16", "i16"),
            child("read_u32", "D104:u32", "u32"),
            child("read_i32", "D106:i32", "i32"),
            child("w_u16", "D200:u16", "u16"),
            child("w_i16", "D202:i16", "i16"),
            child("w_u32", "D204:u32", "u32"),
            child("w_i32", "D206:i32", "i32"),
            child("w_f32", "D208:f32", "f32"),
            child("w_bool", "M11:bool", "bool"),
        ],
    )
    .await;

    for (tag, want) in [
        ("temp", 4660.0),
        ("read_i16", -1234.0),
        ("read_u32", 305_419_896.0),
        ("read_i32", -123_456_789.0),
        ("wave", 1.5),
    ] {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            if common::rtdata_f64(&env.client, "devM", tag).await == Some(want) {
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
        common::rtdata_bool(&env.client, "devM", "pump").await,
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
        write_and_ack(&env, "devM", json!({"tag": tag, "value": value}))
            .await
            .unwrap_or_else(|e| panic!("写 {tag} 失败: {e}"));
        wait_sim_point(rest, tag, want, Duration::from_secs(5)).await;
        common::wait_hget_contains(
            &env.client,
            "rtdata:devM",
            &format!("devM.{tag}"),
            &format!("{want}"),
            Duration::from_secs(5),
        )
        .await
        .unwrap_or_else(|e| panic!("写后回读 {tag} 失败: {e}"));
    }
    write_and_ack(&env, "devM", json!({"tag": "w_bool", "value": true}))
        .await
        .expect("写 bool 类型应成功");
    wait_sim_bool(rest, "w_bool", true, Duration::from_secs(5)).await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.w_bool",
        "true",
        Duration::from_secs(5),
    )
    .await
    .expect("写 bool 后插件应回读 true");
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_read_lands_in_rtdata() {
    let (mc, rest) = PORTS[0];
    let Some(_sim) = common::spawn_simulator("melsec-read", &sim_config(mc, rest, false), mc).await
    else {
        return;
    };
    let env = setup_with("mread", mc, json!({}), vec![]).await;

    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("u16 点应落 rtdata");
    assert_eq!(
        common::rtdata_f64(&env.client, "devM", "wave").await,
        Some(1.5),
        "f32 点应为 1.5（low-high 字序）"
    );
    assert_eq!(
        common::rtdata_bool(&env.client, "devM", "pump").await,
        Some(true),
        "bool 点应为 true"
    );
    teardown(env).await;
}
/// 单段坏值（对端未映射 D500）→ 该点不落 rtdata（Null），邻居照常出数（F-3）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_unmapped_point_is_null_others_keep_flowing() {
    let (mc, rest) = PORTS[1];
    let Some(_sim) = common::spawn_simulator("melsec-bad", &sim_config(mc, rest, true), mc).await
    else {
        return;
    };
    let env = setup_with(
        "mbad",
        mc,
        json!({}),
        vec![ChildSpec {
            label: "spare".into(),
            value: "D500:u16".into(),
            r#type: "u16".into(),
            props: None,
        }],
    )
    .await;

    // 坏点的邻居必须照常出数——证明失败没有连坐整轮采集
    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("未映射点不应影响其它点");
    // Null 不落 rtdata（db/rtdata.rs 跳过该 field）：对端从未映射 D500 → field 不存在
    assert_eq!(
        common::rtdata_value(&env.client, "devM", "spare").await,
        None,
        "坏值点不得写入 rtdata"
    );

    // 反假绿：必须是**运行期读失败 → Null**（stat 的 point_bad_count > 0），
    // 而不是装配期把点判非法后跳过（那样 rtdata 同样没有 field，但什么都没测到）。
    // extra 按 FLUSH_MAX_INTERVAL_SECS 粒度落盘，故停实例走退出路径的无条件 flush 再读。
    env.mgr.stop("mbad").await.expect("stop mbad");
    let raw = env
        .client
        .execute_value("GET", &["stat:mbad"])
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

/// 对端断开 → 插件重连并恢复出数（真 TCP 断开：杀掉 simulator 再重启同端口）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_reconnects_after_peer_restart() {
    let (mc, rest) = PORTS[2];
    let Some(mut sim) =
        common::spawn_simulator("melsec-rc", &sim_config(mc, rest, false), mc).await
    else {
        return;
    };
    let env = setup_with("mrc", mc, json!({"period": 1}), vec![]).await;

    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("首轮应出数");

    // 杀对端：真断链（后续读返回连接类错误 → 插件拆连接）
    sim.kill();
    tokio::time::sleep(Duration::from_millis(3000)).await;

    // 重启同端口对端：插件应自行重连，rtdata 时间戳继续前进
    let Some(_sim2) = common::spawn_simulator("melsec-rc2", &sim_config(mc, rest, false), mc).await
    else {
        panic!("重启用例必须有对端");
    };
    let before = common::rtdata_ts(&env.client, "devM", "temp").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let now = common::rtdata_ts(&env.client, "devM", "temp").await;
        if now.is_some() && now != before {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("重连后 25s 内 rtdata 时间戳未前进（before={before:?}, now={now:?}）");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    teardown(env).await;
}

/// T3 Step 1：写生效 + 回执。HMI 契约 `{tag,value}` 与原生 `{address,value}` 各一次，
/// 写后经 simulator REST 读回——**对端真的生效**才算写成功（§4.1 真对端要求）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_write_lands_on_simulator_and_acks() {
    let (mc, rest) = PORTS[3];
    let Some(_sim) = common::spawn_simulator("melsec-wr", &sim_config(mc, rest, false), mc).await
    else {
        return;
    };
    let env = setup_with(
        "mwr",
        mc,
        json!({}),
        vec![ChildSpec {
            label: "setp".into(),
            value: "D200:u16".into(),
            r#type: "u16".into(),
            props: None,
        }],
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("先确认连接与采集正常");

    write_and_ack(&env, "devM", json!({"tag": "setp", "value": 4321}))
        .await
        .expect("HMI tag 写应成功");
    wait_sim_point(rest, "setp", 4321.0, Duration::from_secs(5)).await;

    write_and_ack(&env, "devM", json!({"address": "D200:u16", "value": 1234}))
        .await
        .expect("原生 address 写应成功");
    wait_sim_point(rest, "setp", 1234.0, Duration::from_secs(5)).await;

    teardown(env).await;
}

/// T3 Step 3：对端拒绝（D500 超出 simulator extent → end code 0x0002）必须回流为
/// 业务失败，且**不重连**（后续采集时间戳继续前进）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_write_unmapped_reports_end_code() {
    let (mc, rest) = PORTS[4];
    let Some(_sim) = common::spawn_simulator("melsec-wbad", &sim_config(mc, rest, true), mc).await
    else {
        return;
    };
    let env = setup_with(
        "mwbad",
        mc,
        json!({}),
        vec![ChildSpec {
            label: "spare".into(),
            value: "D500:u16".into(),
            r#type: "u16".into(),
            props: None,
        }],
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("先确认连接与采集正常");

    let err = write_and_ack(&env, "devM", json!({"address": "D500:u16", "value": 1}))
        .await
        .expect_err("对端拒绝必须回流 Err");
    assert!(
        err.contains("0x0002"),
        "错误文本应含对端 end code 0x0002，实际: {err}"
    );

    // 业务失败不得拆连接：时间戳在下一拍继续前进。
    let before = common::rtdata_ts(&env.client, "devM", "temp").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let now = common::rtdata_ts(&env.client, "devM", "temp").await;
        if now.is_some() && now != before {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("写业务失败后采集停了（before={before:?}, now={now:?}）");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    teardown(env).await;
}

/// T3 Step 5：4E（iQ-R）profile——同一 simulator，点表写法不变，读写都通。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_iqr_profile_reads_and_writes() {
    let (mc, rest) = PORTS[5];
    let Some(_sim) = common::spawn_simulator("melsec-iqr", &sim_config(mc, rest, false), mc).await
    else {
        return;
    };
    let env = setup_with(
        "miqr",
        mc,
        json!({"profile": "melsec:iq-r"}),
        vec![ChildSpec {
            label: "setp".into(),
            value: "D200:u16".into(),
            r#type: "u16".into(),
            props: None,
        }],
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.temp",
        "4660",
        Duration::from_secs(8),
    )
    .await
    .expect("4E profile 读应通");

    write_and_ack(&env, "devM", json!({"tag": "setp", "value": 4321}))
        .await
        .expect("4E profile 写应成功");
    wait_sim_point(rest, "setp", 4321.0, Duration::from_secs(5)).await;

    teardown(env).await;
}

/// R8：写命令等对端响应时，停机不得被 io_timeout 拖住；必须中断并回执失败。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_stop_interrupts_blocked_write() {
    let (mc, rest) = PORTS[6];
    let Some(sim) =
        common::spawn_simulator("melsec-stop-write", &sim_config(mc, rest, false), mc).await
    else {
        return;
    };
    let env = setup_with(
        "mstopwrite",
        mc,
        json!({"period": 10, "timeout_ms": 5000}),
        vec![ChildSpec {
            label: "setp".into(),
            value: "D200:u16".into(),
            r#type: "u16".into(),
            props: None,
        }],
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devM",
        "devM.temp",
        "4660",
        Duration::from_secs(15),
    )
    .await
    .expect("先确认采集正常");

    sim.pause();
    let req_id = format!("mstopwrite-{}", std::process::id());
    let rx = env.mgr.begin_write_ack(&req_id);
    assert!(
        env.mgr.send_ctl(
            "mstopwrite",
            CtlMessage {
                instance: InstId::new("mstopwrite".to_string()),
                devid: "devM".to_string(),
                cmd: "write".into(),
                data: json!({"tag": "setp", "value": 1}).to_string(),
                request_id: Some(req_id),
            },
        ),
        "send_ctl 应命中运行中的实例"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;

    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(2), env.mgr.stop("mstopwrite"))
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
