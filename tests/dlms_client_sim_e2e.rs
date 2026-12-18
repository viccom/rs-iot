#![cfg(feature = "dlms")]
//! dlmsClient 端到端：对 **`../simulator` 真实 DLMS/COSEM server** 跑关联 / with-list
//! 批量读 / 写（含只读拒绝）/ 重关联四条路径（开发计划 §4.1 真对端档）。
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

/// 每个用例独立的 (DLMS 端口, simulator REST 端口)。
const READ: (u16, u16) = (24980, 24982);
const WRITE: (u16, u16) = (24981, 24983);
const REASSOC: (u16, u16) = (24984, 24986);
const AUTH: (u16, u16) = (24987, 24989);
const STOP_WRITE: (u16, u16) = (24990, 24992);

/// simulator 点表：energy u32 / power f32 / setp 可写 u32（注册 3）。
fn sim_config(port: u16, rest: u16) -> String {
    sim_config_auth(port, rest, None)
}

/// `auth=Some(password)` 时 simulator 要求 low-level 关联密码。
fn sim_config_auth(port: u16, rest: u16, auth_password: Option<&str>) -> String {
    let auth = auth_password.map_or(String::new(), |pw| {
        format!("  authentication: low\n  password: {pw}\n")
    });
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
  - name: energy
    data_type: u32
    source: {{constant: {{value: 12345}}}}
  - name: power
    data_type: f32
    source: {{constant: {{value: 1.5}}}}
  - name: setp
    data_type: u32
dlms:
  bind: "127.0.0.1:{port}"
{auth}  objects:
    - {{ obis: "1-0:1.8.0*255", point: energy }}
    - {{ obis: "1-0:1.7.0*255", point: power }}
    - {{ obis: "1-0:2.8.0*255", point: setp, access: read_write }}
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

fn dlms_device(extra: Vec<ChildSpec>) -> DeviceSpec {
    let mut dev = DeviceSpec {
        label: "meter".into(),
        value: "devD".into(),
        children: vec![
            ChildSpec {
                label: "energy".into(),
                value: "3:1-0:1.8.0*255:2".into(),
                r#type: "u32".into(),
                props: None,
            },
            ChildSpec {
                label: "power".into(),
                value: "3:1-0:1.7.0*255:2".into(),
                r#type: "f32".into(),
                props: None,
            },
        ],
        slave_id: None,
    };
    dev.children.extend(extra);
    dev
}

async fn setup_with(inst_id: &str, port: u16, children: Vec<ChildSpec>) -> Env {
    setup_full(inst_id, port, children, json!({}), None).await
}

async fn setup_full(
    inst_id: &str,
    port: u16,
    children: Vec<ChildSpec>,
    extra: serde_json::Value,
    secret: Option<(&str, &str)>,
) -> Env {
    let data_dir = test_data_dir(&format!("dlms-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    if let Some((r, v)) = secret {
        // 集成测试用旧明文存储路径（`resolve_ref` 对无 `enc:v1:` 前缀的值原样读）；
        // 加密写入是宿主内部 API，不在 crate 外暴露。
        client
            .execute("HSET", &["secrets", r, v])
            .await
            .expect("set secret");
    }
    let bindings = common::register_devices_as_models(
        &client,
        inst_id,
        "dlmsClient",
        vec![dlms_device(children)],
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
        "period": 1,
        "batch_size": 32,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it dlms".into(),
        app_code: PluginName::new("dlmsClient"),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start dlms");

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlms_with_list_read_to_rtdata() {
    let (port, rest) = READ;
    let Some(_sim) = common::spawn_simulator("dlms-read", &sim_config(port, rest), rest).await
    else {
        return;
    };
    let env = setup_with(
        "dread",
        port,
        vec![ChildSpec {
            label: "missing".into(),
            value: "3:1-0:2.8.1*255:2".into(),
            r#type: "u32".into(),
            props: None,
        }],
    )
    .await;

    common::wait_hget_contains(
        &env.client,
        "rtdata:devD",
        "devD.energy",
        "12345",
        Duration::from_secs(8),
    )
    .await
    .expect("u32 点应落 rtdata");
    assert_eq!(
        common::rtdata_f64(&env.client, "devD", "power").await,
        Some(1.5),
        "f32 点应为 1.5"
    );
    assert_eq!(
        common::rtdata_value(&env.client, "devD", "missing").await,
        None,
        "未定义 OBIS 不得写入 rtdata"
    );

    env.mgr.stop("dread").await.expect("stop dread");
    let raw = env
        .client
        .execute_value("GET", &["stat:dread"])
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlms_low_auth_secret_ref_associates() {
    let (port, rest) = AUTH;
    let Some(_sim) = common::spawn_simulator(
        "dlms-auth",
        &sim_config_auth(port, rest, Some("meter-pw")),
        rest,
    )
    .await
    else {
        return;
    };
    let env = setup_full(
        "dauth",
        port,
        vec![],
        json!({"auth": "low", "password": "secret:meter_pw"}),
        Some(("secret:meter_pw", "meter-pw")),
    )
    .await;

    common::wait_hget_contains(
        &env.client,
        "rtdata:devD",
        "devD.energy",
        "12345",
        Duration::from_secs(8),
    )
    .await
    .expect("low 认证 + secret 引用解析后应完成关联并读到数据");
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlms_write_denied_yields_422() {
    let (port, rest) = WRITE;
    let Some(_sim) = common::spawn_simulator("dlms-wr", &sim_config(port, rest), rest).await else {
        return;
    };
    let env = setup_full(
        "dwr",
        port,
        vec![ChildSpec {
            label: "setp".into(),
            value: "3:1-0:2.8.0*255:2".into(),
            r#type: "u32".into(),
            props: None,
        }],
        json!({"verify_write": true}),
        None,
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devD",
        "devD.energy",
        "12345",
        Duration::from_secs(8),
    )
    .await
    .expect("先确认关联与采集正常");

    write_and_ack(&env, "devD", json!({"tag": "setp", "value": 4321}))
        .await
        .expect("HMI tag 写可写对象应成功");
    wait_sim_point(rest, "setp", 4321.0, Duration::from_secs(5)).await;

    write_and_ack(
        &env,
        "devD",
        json!({"address": "3:1-0:2.8.0*255:2", "value": 1234}),
    )
    .await
    .expect("原生 address 写可写对象应成功");
    wait_sim_point(rest, "setp", 1234.0, Duration::from_secs(5)).await;

    let err = write_and_ack(&env, "devD", json!({"tag": "energy", "value": 1}))
        .await
        .expect_err("只读对象写必须回执 Err");
    assert!(
        err.contains("ReadWriteDenied"),
        "拒绝原因应含 ReadWriteDenied，实际: {err}"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlms_reassociates_after_drop() {
    let (port, rest) = REASSOC;
    let Some(mut sim) = common::spawn_simulator("dlms-rc", &sim_config(port, rest), rest).await
    else {
        return;
    };
    let env = setup_with("drc", port, vec![]).await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devD",
        "devD.energy",
        "12345",
        Duration::from_secs(8),
    )
    .await
    .expect("首轮应出数");

    sim.kill();
    tokio::time::sleep(Duration::from_millis(3000)).await;

    let Some(_sim2) = common::spawn_simulator("dlms-rc2", &sim_config(port, rest), rest).await
    else {
        panic!("重启用例必须有对端");
    };
    let before = common::rtdata_ts(&env.client, "devD", "energy").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let now = common::rtdata_ts(&env.client, "devD", "energy").await;
        if now.is_some() && now != before {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("重关联后 25s 内 rtdata 时间戳未前进（before={before:?}, now={now:?}）");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    teardown(env).await;
}

/// R3 回归：GBT 分块响应必须被续传收齐，而不是被当成连接失效。
///
/// simulator 无 ProfileGeneric，造不出 GBT；这里对**真实关联**的会话喂手工 GBT 字节，
/// 载荷用库编码器生成（保证线格式合法），验证插件 `exchange` 所依赖的库行为：
/// 首块 → Acknowledge，末块 → 重组为最终响应。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlms_gbt_response_is_reassembled() {
    use dlms_cosem_kit::client::{ClientConfig, ClientSession, Response, SessionState};
    use dlms_cosem_kit::codec::Encode;
    use dlms_cosem_kit::security::{KeyRing, OsRandom, RustCryptoProvider};
    use dlms_cosem_kit::xdlms::{Apdu, BlockControl, GeneralBlockTransfer, GetResponse, List};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (port, rest) = (24260, 24261);
    let Some(_sim) = common::spawn_simulator("dlms-gbt", &sim_config(port, rest), port).await
    else {
        return;
    };
    let mut session: ClientSession<RustCryptoProvider<OsRandom>, 1024> = ClientSession::new(
        ClientConfig::default(),
        RustCryptoProvider::with_rng(KeyRing::default(), OsRandom),
    );
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let wrap = |src: u16, dst: u16, apdu: &[u8]| -> Vec<u8> {
        let mut out = Vec::new();
        dlms_cosem_kit::transport::wrapper::Wpdu::new(src, dst, apdu)
            .unwrap()
            .encode(&mut out)
            .unwrap();
        out
    };
    async fn recv_one(s: &mut tokio::net::TcpStream) -> Vec<u8> {
        let mut h = [0u8; 8];
        s.read_exact(&mut h).await.unwrap();
        let len = u16::from_be_bytes([h[6], h[7]]) as usize;
        let mut b = vec![0u8; len];
        s.read_exact(&mut b).await.unwrap();
        b
    }

    let mut aarq = [0u8; 512];
    let n = session.associate_request(&mut aarq).unwrap();
    stream
        .write_all(&wrap(0x10, 0x01, &aarq[..n]))
        .await
        .unwrap();
    let aare = recv_one(&mut stream).await;
    session.handle_associate_response(&aare).unwrap();
    assert_eq!(session.state(), SessionState::Associated);

    // 发一个真实的 with-list 请求，拿到它的 invoke id（响应必须回显它）。
    let d = dlms_cosem_kit::xdlms::AttributeDescriptorWithSelection {
        descriptor: dlms_cosem_kit::xdlms::AttributeDescriptor::new(
            3,
            dlms_cosem_kit::Obis::new(1, 0, 1, 8, 0, 255),
            2,
        ),
        access: None,
    };
    let mut req = [0u8; 512];
    let n = session.get_request_with_list(&[d], &mut req).unwrap();
    stream
        .write_all(&wrap(0x10, 0x01, &req[..n]))
        .await
        .unwrap();
    // 读真响应只为取 invoke id 与"会话确实在等这个响应"。
    let real = recv_one(&mut stream).await;
    let real_apdu = dlms_cosem_kit::codec::Decode::from_bytes(&real).unwrap();
    let invoke_id = match real_apdu {
        Apdu::GetResponse(GetResponse::WithList { invoke_id, .. }) => invoke_id,
        other => panic!("unexpected {other:?}"),
    };

    // 用库编码器生成合法的"被分块"载荷：一个 2 项的 with-list 响应。
    let mut whole = Vec::new();
    Apdu::GetResponse(GetResponse::WithList {
        invoke_id,
        // 每项 = 选择前缀 0x00(Data) + double-long-unsigned(tag 0x06, 4 字节 LE)。
        results: List::from_raw(
            2,
            &[
                0x00, 0x06, 0x00, 0x00, 0x00, 0x07, 0x00, 0x06, 0x00, 0x00, 0x00, 0x09,
            ],
        ),
    })
    .encode(&mut whole)
    .unwrap();
    let (head, tail) = whole.split_at(whole.len() / 2);

    let gbt = |num: u16, last: bool, data: &[u8]| -> Vec<u8> {
        let mut f = Vec::new();
        Apdu::GeneralBlockTransfer(GeneralBlockTransfer {
            control: BlockControl::new(last, false, 4),
            block_number: num,
            block_number_ack: 0,
            block_data: data,
        })
        .encode(&mut f)
        .unwrap();
        f
    };
    let mut buf = vec![0u8; 8192];
    match session
        .handle_response(&gbt(1, false, head), &mut buf)
        .unwrap()
    {
        Response::Acknowledge(_) => {}
        other => panic!("首块应为 Acknowledge，实际 {other:?}"),
    }
    let r2 = session.handle_response(&gbt(2, true, tail), &mut buf);
    println!("GBT 末块 => {r2:?}");
    assert!(
        matches!(r2, Ok(Response::DataList(_))),
        "末块必须重组为最终响应，实际 {r2:?}"
    );
    // 关键事实：GBT **完成帧不可重复解包**——第二次时接收游标已清。
    // 任何"先解包判定、再解包取值"的实现都会在这里报错。
    let r3 = session.handle_response(&gbt(2, true, tail), &mut buf);
    println!("GBT 完成帧重复解包 => {r3:?}");
    assert!(r3.is_err(), "若重复解包竟成功，则本断言需重估");
}

/// R8：写命令等对端响应时，停机不得被 exchange 预算拖住；必须中断并回执失败。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlms_stop_interrupts_blocked_write() {
    let (port, rest) = STOP_WRITE;
    let Some(sim) = common::spawn_simulator("dlms-stop-write", &sim_config(port, rest), rest).await
    else {
        return;
    };
    let env = setup_full(
        "dstopwrite",
        port,
        vec![ChildSpec {
            label: "setp".into(),
            value: "3:1-0:2.8.0*255:2".into(),
            r#type: "u32".into(),
            props: None,
        }],
        json!({"period": 10, "timeout_ms": 5000}),
        None,
    )
    .await;
    common::wait_hget_contains(
        &env.client,
        "rtdata:devD",
        "devD.energy",
        "12345",
        Duration::from_secs(15),
    )
    .await
    .expect("先确认关联与采集正常");

    sim.pause();
    let req_id = format!("dstopwrite-{}", std::process::id());
    let rx = env.mgr.begin_write_ack(&req_id);
    assert!(
        env.mgr.send_ctl(
            "dstopwrite",
            CtlMessage {
                instance: InstId::new("dstopwrite".to_string()),
                devid: "devD".to_string(),
                cmd: "write".into(),
                data: json!({"tag": "setp", "value": 1}).to_string(),
                request_id: Some(req_id),
            },
        ),
        "send_ctl 应命中运行中的实例"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;

    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(2), env.mgr.stop("dstopwrite"))
        .await
        .expect("停机必须在 2s 内返回，不能被写命令的 5s exchange 预算拖住")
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
