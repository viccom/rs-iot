#![cfg(feature = "dlt645")]
//! dlt645Client 端到端：lux + 进程内手写 DL/T 645-2007 TCP 从站 mock。
//!
//! mock 的帧编解码在本文件里独立手写（不复用插件 codec），覆盖：
//! - 多 DI 家族读：电能量/费率电能、电压/电流/功率/功率因数、频率、表号、最大需量；
//! - 参数点写 + 写后回读校验；
//! - `WriteAcl` 只读拒写；
//! - 从站异常应答 ERR=0x04（密码错/未授权）且会话保留；
//! - 坏校验码触发超时、下拍重连恢复。

mod common;

use common::test_data_dir;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, ChildSpec, CtlMessage, HostKind, Hwid, InstConfig, InstId, PluginName, Sample,
};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const SD: u8 = 0x68;
const END: u8 = 0x16;
const STATION: [u8; 6] = [0x11; 6];

#[derive(Debug, Clone)]
struct Request {
    addr: [u8; 6],
    control: u8,
    data: Vec<u8>,
}

fn encode_frame(addr: [u8; 6], control: u8, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.push(SD);
    out.extend_from_slice(&addr);
    out.push(SD);
    out.push(control);
    out.push(data.len() as u8);
    for &b in data {
        out.push(b.wrapping_add(0x33));
    }
    let cs = out.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    out.push(cs);
    out.push(END);
    out
}

fn take_request(buf: &mut Vec<u8>) -> Option<Request> {
    loop {
        let Some(pos) = buf.iter().position(|&b| b == SD) else {
            buf.clear();
            return None;
        };
        if pos > 0 {
            buf.drain(..pos);
        }
        if buf.len() < 10 {
            return None;
        }
        if buf[7] != SD {
            buf.drain(..1);
            continue;
        }
        let len = usize::from(buf[9]);
        let total = 10 + len + 2;
        if buf.len() < total {
            return None;
        }
        let cs = buf[10 + len];
        let end = buf[10 + len + 1];
        let expect_cs = buf[..10 + len]
            .iter()
            .fold(0u8, |sum, b| sum.wrapping_add(*b));
        if end != END || cs != expect_cs {
            buf.drain(..1);
            continue;
        }
        let mut addr = [0u8; 6];
        addr.copy_from_slice(&buf[1..7]);
        let control = buf[8];
        let data = buf[10..10 + len]
            .iter()
            .map(|b| b.wrapping_sub(0x33))
            .collect();
        buf.drain(..total);
        return Some(Request {
            addr,
            control,
            data,
        });
    }
}

#[derive(Default)]
struct MockState {
    mem: Mutex<BTreeMap<[u8; 4], Vec<u8>>>,
    writable: Mutex<HashSet<[u8; 4]>>,
    connections: AtomicUsize,
    corrupt_next: AtomicBool,
    require_password: Mutex<[u8; 4]>,
}

impl MockState {
    fn new() -> Self {
        let s = Self::default();
        {
            let mut m = s.mem.lock().unwrap();
            m.insert([0x00, 0x01, 0x00, 0x00], vec![0x78, 0x56, 0x34, 0x12]); // 123456.78 kWh
            m.insert([0x00, 0x01, 0x00, 0x01], vec![0x25, 0x10, 0x00, 0x00]); // 10.25（费率 1）
            m.insert([0x02, 0x01, 0x01, 0x00], vec![0x05, 0x22]); // 220.5 V
            m.insert([0x02, 0x02, 0x01, 0x00], vec![0x45, 0x23, 0x81]); // -12.345 A
            m.insert([0x02, 0x03, 0x00, 0x00], vec![0x45, 0x23, 0x01]); // 1.2345 kW
            m.insert([0x02, 0x06, 0x00, 0x00], vec![0x87, 0x09]); // 0.987
            m.insert([0x02, 0x80, 0x00, 0x02], vec![0x00, 0x50]); // 50.00 Hz
            m.insert(
                [0x04, 0x00, 0x04, 0x02],
                vec![0x12, 0x90, 0x78, 0x56, 0x34, 0x12], // 表号 123456789012
            );
            let mut demand = vec![0x56, 0x34, 0x12];
            demand.extend_from_slice(&[0x30, 0x19, 0x16, 0x12, 0x26]); // 12.3456 @ 2612161930
            m.insert([0x01, 0x01, 0x00, 0x00], demand);
            m.insert([0x04, 0x00, 0x01, 0x03], vec![0x01]); // 最大需量周期初始 1 分
        }
        *s.require_password.lock().unwrap() = [0x04, 0, 0, 0];
        s.writable.lock().unwrap().insert([0x04, 0x00, 0x01, 0x03]);
        s
    }

    fn answer(&self, req: &Request) -> (u8, Vec<u8>) {
        assert_eq!(req.addr, STATION);
        match req.control {
            0x11 if req.data.len() == 4 => {
                let wire = [req.data[0], req.data[1], req.data[2], req.data[3]];
                let di = [wire[3], wire[2], wire[1], wire[0]];
                let mem = self.mem.lock().unwrap();
                match mem.get(&di) {
                    Some(v) => {
                        let mut data = wire.to_vec();
                        data.extend_from_slice(v);
                        (0x91, data)
                    }
                    None => (0xD1, vec![0x02]), // 无请求数据
                }
            }
            0x14 if req.data.len() >= 12 => {
                let wire = [req.data[0], req.data[1], req.data[2], req.data[3]];
                let di = [wire[3], wire[2], wire[1], wire[0]];
                let password = [req.data[4], req.data[5], req.data[6], req.data[7]];
                if password != *self.require_password.lock().unwrap() {
                    return (0xD4, vec![0x04]); // 密码错/未授权
                }
                let payload = &req.data[12..];
                if self.writable.lock().unwrap().contains(&di) {
                    let mut slot = self.mem.lock().unwrap();
                    if let Some(v) = slot.get_mut(&di) {
                        if v.len() == payload.len() {
                            *v = payload.to_vec();
                            return (0x94, Vec::new());
                        }
                    }
                }
                (0xD4, vec![0x02]) // 无请求数据/不支持
            }
            _ => (0xD1, vec![0x02]),
        }
    }
}

struct MockSlave {
    state: Arc<MockState>,
    url: String,
    cancel: CancellationToken,
}

impl MockSlave {
    async fn spawn() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("local addr");
        let state = Arc::new(MockState::new());
        let cancel = CancellationToken::new();
        let st = state.clone();
        let tok = cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tok.cancelled() => break,
                    res = listener.accept() => {
                        let Ok((stream, _)) = res else { break };
                        let st = st.clone();
                        tokio::spawn(async move { handle_conn(stream, st).await });
                    }
                }
            }
        });
        Self {
            state,
            url: format!("127.0.0.1:{}", addr.port()),
            cancel,
        }
    }
}

impl Drop for MockSlave {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn handle_conn(mut stream: TcpStream, state: Arc<MockState>) {
    serve_stream(&mut stream, state).await;
}

async fn serve_stream<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, state: Arc<MockState>) {
    state.connections.fetch_add(1, Ordering::SeqCst);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let n = match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        while let Some(req) = take_request(&mut buf) {
            let (control, data) = state.answer(&req);
            let mut out = encode_frame(req.addr, control, &data);
            if state.corrupt_next.swap(false, Ordering::SeqCst) {
                let cs = out.len() - 2;
                out[cs] ^= 0xFF;
            }
            if stream.write_all(&out).await.is_err() {
                return;
            }
        }
    }
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    inst: String,
    /// 报文 trace 开关注册表（用例可 activate 后从 `packets` 收 Packet 事件）。
    trace_registry: rs_iot::io_trace::TraceRegistry,
    /// setup 时就订阅好的事件总线接收端（激活前的历史事件也会在这里）。
    packets: tokio::sync::broadcast::Receiver<rs_iot::event_bus::EventPayload>,
}

async fn teardown(env: Env) {
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

fn child(label: &str, value: &str, ty: &str) -> ChildSpec {
    ChildSpec {
        label: label.into(),
        value: value.into(),
        r#type: ty.into(),
        props: None,
    }
}

fn device(children: Vec<ChildSpec>) -> rs_iot::types::DeviceSpec {
    rs_iot::types::DeviceSpec {
        label: "meter".into(),
        value: "devM".into(),
        children,
        slave_id: None,
    }
}

async fn setup(
    inst_id: &str,
    endpoint: &str,
    children: Vec<ChildSpec>,
    extra_cfg: serde_json::Value,
    readonly_tag: Option<&str>,
) -> Env {
    let data_dir = test_data_dir(&format!("dlt645-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings = common::register_devices_as_models(
        &client,
        inst_id,
        "dlt645Client",
        vec![device(children)],
    )
    .await;
    if let Some(tag) = readonly_tag {
        let dev = rs_iot::model::store::get_device(&client, "devM")
            .await
            .expect("get_device")
            .expect("devreg devM");
        let mut model = rs_iot::model::store::get_model(&client, &dev.model)
            .await
            .expect("get_model")
            .expect("model devM");
        for t in &mut model.tags {
            if t.name == tag {
                t.rw = rs_iot::model::types::TagRw::R;
            }
        }
        rs_iot::model::store::set_model(&client, &model)
            .await
            .expect("set_model");
    }

    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    // 真实事件总线 + 订阅：报文 trace 的 Packet 事件从这里断言（此前 setup 用 dummy）。
    let bus = rs_iot::event_bus::EventBus::new(256);
    let packets = bus.subscribe();
    let trace_registry = rs_iot::io_trace::TraceRegistry::with_sender(bus.clone());
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown: CancellationToken::new(),
        ctl_registry: CtlRegistry::new(metrics.clone()),
        bridge_registry: BridgeRegistry::new(),
        metrics,
        trace_registry: trace_registry.clone(),
        event_tx: bus,
        history: None,
    };
    let (hub_tx, hub_rx) = tokio::sync::mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(ctx.clone(), hub_tx));
    let proc: Arc<dyn Processor> = Arc::new(Passthrough);
    let pt = ctx.shutdown.child_token();
    let _pipeline = tokio::spawn(rs_iot::pipeline::run(ctx.clone(), hub_rx, proc, 1, pt));

    let mut app_config = json!({
        "transport": "tcp",
        "endpoint": endpoint,
        "station": "111111111111",
        "period": 1,
        "timeout_ms": 300,
        "preamble": true,
        "password": "04000000",
        "verify_write": true,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), extra_cfg.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it dlt645".into(),
        app_code: PluginName::new("dlt645Client"),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start dlt645");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
        inst: inst_id.to_string(),
        trace_registry,
        packets,
    }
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

async fn wait_rtdata_f64(env: &Env, tag: &str, pred: impl Fn(f64) -> bool) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(v) = common::rtdata_f64(&env.client, "devM", tag).await {
            if pred(v) {
                return v;
            }
        }
        if Instant::now() > deadline {
            panic!(
                "rtdata devM.{tag} 未在期限内满足条件（最后值 {:?}）",
                common::rtdata_f64(&env.client, "devM", tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_rtdata_str(env: &Env, tag: &str, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let got = common::rtdata_value(&env.client, "devM", tag).await;
        if got.as_ref().and_then(|v| v.as_str()) == Some(want) {
            return;
        }
        if Instant::now() > deadline {
            panic!("rtdata devM.{tag} 未在期限内变为 {want:?}（最后值 {got:?}）");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_reads_common_di_families_into_rtdata() {
    let slave = MockSlave::spawn().await;
    let env = setup(
        "read-families",
        &slave.url,
        vec![
            child("energy", "dlt645:00010000:f32", "f32"),
            child("rate_energy", "00010001:f32", "f32"),
            child("voltage", "02010100:f32", "f32"),
            child("current", "02020100:f32", "f32"),
            child("power", "02030000:f32", "f32"),
            child("pf", "02060000:f32", "f32"),
            child("freq", "02800002:f32", "f32"),
            child("meter_no", "04000402:str", "str"),
            child("demand", "01010000:str", "str"),
            child("demand_val", "01010000:f32", "f32"),
        ],
        json!({}),
        None,
    )
    .await;

    wait_rtdata_f64(&env, "energy", |v| (v - 123456.78).abs() < 1e-6).await;
    wait_rtdata_f64(&env, "rate_energy", |v| (v - 10.25).abs() < 1e-6).await;
    wait_rtdata_f64(&env, "voltage", |v| (v - 220.5).abs() < 1e-6).await;
    wait_rtdata_f64(&env, "current", |v| (v + 12.345).abs() < 1e-6).await;
    wait_rtdata_f64(&env, "power", |v| (v - 1.2345).abs() < 1e-6).await;
    wait_rtdata_f64(&env, "pf", |v| (v - 0.987).abs() < 1e-6).await;
    wait_rtdata_f64(&env, "freq", |v| (v - 50.0).abs() < 1e-6).await;
    wait_rtdata_str(&env, "meter_no", "123456789012").await;
    wait_rtdata_str(&env, "demand", "12.3456,2612161930").await;
    wait_rtdata_f64(&env, "demand_val", |v| (v - 12.3456).abs() < 1e-6).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_write_round_trip_with_readback() {
    let slave = MockSlave::spawn().await;
    let env = setup(
        "write",
        &slave.url,
        vec![
            child("period", "04000103:u16", "u16"),
            child("voltage", "02010100:f32", "f32"),
        ],
        json!({}),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "period", |v| v == 1.0).await;
    wait_rtdata_f64(&env, "voltage", |v| v == 220.5).await;

    write_and_ack(&env, "devM", json!({"tag": "period", "value": 15}))
        .await
        .expect("写最大需量周期应成功");
    assert_eq!(
        slave
            .state
            .mem
            .lock()
            .unwrap()
            .get(&[0x04, 0x00, 0x01, 0x03]),
        Some(&vec![0x15])
    );
    wait_rtdata_f64(&env, "period", |v| v == 15.0).await;
    teardown(env).await;
}

/// 报文 trace 通路（2026-12-27 审查：6 个新接入插件此前无「激活后产生报文」的断言）
/// + 写帧脱敏：激活后收发字节进 Packet 事件；写请求的密码域（config password
/// "04000000" → 线缆 [04 00 00 00] +0x33 编码 = 37 33 33 33）在 dump 里被置 0。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_trace_emits_packets_and_masks_write_password() {
    use rs_iot::event_bus::EventPayload;
    let slave = MockSlave::spawn().await;
    let mut env = setup(
        "trace",
        &slave.url,
        vec![
            child("period", "04000103:u16", "u16"),
            child("voltage", "02010100:f32", "f32"),
        ],
        json!({}),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "period", |v| v == 1.0).await;
    let deadline = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        + 60_000;
    env.trace_registry.activate(env.inst.as_str(), deadline);

    write_and_ack(&env, "devM", json!({"tag": "period", "value": 15}))
        .await
        .expect("写最大需量周期应成功");
    tokio::time::sleep(Duration::from_millis(400)).await;

    let mut tx_hex: Vec<String> = Vec::new();
    let mut rx_count = 0usize;
    while let Ok(ev) = env.packets.try_recv() {
        if let EventPayload::Packet {
            inst_id,
            dir,
            hex,
            total_len,
            ..
        } = ev
        {
            if inst_id != env.inst {
                continue;
            }
            assert!(!hex.is_empty());
            assert!(
                total_len >= hex.split(' ').count(),
                "total_len 不小于本帧字节数"
            );
            if dir == "tx" {
                tx_hex.push(hex);
            } else {
                rx_count += 1;
            }
        }
    }
    assert!(!tx_hex.is_empty(), "激活 trace 后应有 TX 报文事件");
    assert!(rx_count > 0, "激活 trace 后应有 RX 报文事件");
    // 写请求帧：控制码 0x14、长度 0x0D。数据域 = DI(4) + 密码(4) + 操作者码(4) + 数据(1)。
    // 配置 password "04000000" → [04,00,00,00]，+0x33 编码后密码首字节应为 0x37；
    // 脱敏后密码/操作者码 8 字节全为 0x33（0x00+0x33）。DI 编码为 36 34 33 37。
    let write = tx_hex
        .iter()
        .find(|h| h.contains("68 14 0D"))
        .expect("应有写请求 TX 帧");
    assert!(
        write.contains("36 34 33 37 33 33 33 33 33 33 33 33 48"),
        "写帧 dump 的密码/操作者码域应被置 0（8 个 33）: {write}"
    );
    assert!(
        !write.contains("36 34 33 37 37 33 33 33"),
        "写帧 dump 不得含密码原值编码（37 33 33 33）: {write}"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_rejects_write_to_readonly_tag() {
    let slave = MockSlave::spawn().await;
    let env = setup(
        "readonly",
        &slave.url,
        vec![child("energy", "dlt645:00010000:f32", "f32")],
        json!({}),
        Some("energy"),
    )
    .await;
    wait_rtdata_f64(&env, "energy", |v| (v - 123456.78).abs() < 1e-6).await;
    let err = write_and_ack(&env, "devM", json!({"tag": "energy", "value": 1.0}))
        .await
        .expect_err("rw=r 点位必须拒绝写入");
    assert!(err.contains("只读"), "错误文本应含只读: {err}");
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_password_exception_keeps_session() {
    let slave = MockSlave::spawn().await;
    let env = setup(
        "bad-password",
        &slave.url,
        vec![
            child("period", "04000103:u16", "u16"),
            child("voltage", "02010100:f32", "f32"),
        ],
        json!({"password": "00000000"}),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "voltage", |v| v == 220.5).await;
    assert_eq!(slave.state.connections.load(Ordering::SeqCst), 1);

    let err = write_and_ack(&env, "devM", json!({"tag": "period", "value": 15}))
        .await
        .expect_err("密码错应返回异常应答");
    assert!(
        err.contains("ERR=0x04") && err.contains("密码错/未授权"),
        "错误文本应含 0x04 密码错: {err}"
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        slave.state.connections.load(Ordering::SeqCst),
        1,
        "异常应答不得拆链路重连"
    );
    wait_rtdata_f64(&env, "voltage", |v| v == 220.5).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_bad_checksum_recovers_by_reconnecting() {
    let slave = MockSlave::spawn().await;
    slave.state.corrupt_next.store(true, Ordering::SeqCst);
    let env = setup(
        "bad-crc",
        &slave.url,
        vec![child("voltage", "02010100:f32", "f32")],
        json!({}),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "voltage", |v| v == 220.5).await;
    assert!(
        slave.state.connections.load(Ordering::SeqCst) >= 2,
        "坏校验码应触发超时并重连（connections={}）",
        slave.state.connections.load(Ordering::SeqCst)
    );
    teardown(env).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dlt645_serial_reads_and_writes_over_pty() {
    use tokio_serial::SerialPortBuilderExt;

    let Some(pty) = common::spawn_pty_pair("dlt645-serial") else {
        return;
    };
    let state = Arc::new(MockState::new());
    let mut mock_io = tokio_serial::new(pty.slave.to_string_lossy(), 2400)
        .parity(tokio_serial::Parity::Even)
        .open_native_async()
        .expect("open mock serial pty");
    let st = state.clone();
    let mock_task = tokio::spawn(async move { serve_stream(&mut mock_io, st).await });

    let env = setup(
        "serial",
        "unused",
        vec![
            child("period", "04000103:u16", "u16"),
            child("voltage", "02010100:f32", "f32"),
        ],
        json!({
            "transport": "serial",
            "serial": pty.master.to_string_lossy(),
            "baud": 2400,
            "parity": "even",
        }),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "voltage", |v| v == 220.5).await;
    write_and_ack(&env, "devM", json!({"tag": "period", "value": 15}))
        .await
        .expect("串口写应成功");
    wait_rtdata_f64(&env, "period", |v| v == 15.0).await;
    teardown(env).await;
    mock_task.abort();
}
