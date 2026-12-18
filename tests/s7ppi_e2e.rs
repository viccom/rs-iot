#![cfg(feature = "s7ppi")]
//! s7ppiClient 端到端：起 lux + 进程内最小 PPI 从站 mock（TCP 承载 PPI 帧）+
//! s7ppiClient 实例，闭环验证 Setup/读全区域/写与回读校验/条目错误/断链重连。
//!
//! mock 的帧与 S7 PDU 编解码在本文件里**独立手写**（不复用插件 codec），
//! 与 simulator-v2 的 `s7ppi_e2e.rs` 同一纪律：只跟自己说话证明不了协议正确。
//! 真实 simulator-v2 从站的插件级互通见 `tests/s7ppi_sim_e2e.rs`。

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
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const SLAVE: u8 = 2;
const MASTER: u8 = 0;
const SD1: u8 = 0x10;
const SD2: u8 = 0x68;
const SC: u8 = 0xE5;
const END: u8 = 0x16;
const CTL_REQUEST: u8 = 0x6C;
const CTL_REPLY: u8 = 0x08;

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}

fn encode_sd2(dst: u8, src: u8, ctl: u8, payload: &[u8]) -> Vec<u8> {
    let mut addressed = vec![dst, src, ctl];
    addressed.extend_from_slice(payload);
    let l = addressed.len() as u8;
    let mut out = vec![SD2, l, l, SD2];
    out.extend_from_slice(&addressed);
    out.push(checksum(&addressed));
    out.push(END);
    out
}

fn ack_pdu(reference: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x32, 0x03, 0, 0];
    out.extend_from_slice(&reference.to_be_bytes());
    out.extend_from_slice(&(params.len() as u16).to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(params);
    out.extend_from_slice(data);
    out
}

fn width_of(transport: u8) -> usize {
    match transport {
        0x01..=0x03 => 1,
        0x04 | 0x05 => 2,
        0x06..=0x08 => 4,
        0x1C..=0x1F => 2,
        _ => 1,
    }
}

/// mock 从站内存镜像（按区码 + 字节偏移存字节）。
#[derive(Default)]
struct MockMem {
    bytes: HashMap<(u8, u32), u8>,
}

impl MockMem {
    fn put(&mut self, area: u8, start: u32, data: &[u8]) {
        for (i, &b) in data.iter().enumerate() {
            self.bytes.insert((area, start + i as u32), b);
        }
    }

    fn read(&self, area: u8, start: u32, len: usize) -> Option<Vec<u8>> {
        (0..len as u32)
            .map(|i| self.bytes.get(&(area, start + i)).copied())
            .collect()
    }

    fn write(&mut self, area: u8, start: u32, data: &[u8]) {
        for (i, &b) in data.iter().enumerate() {
            self.bytes.insert((area, start + i as u32), b);
        }
    }

    fn get_bit(&self, area: u8, byte: u32, bit: u8) -> Option<bool> {
        self.bytes.get(&(area, byte)).map(|b| (b >> bit) & 1 != 0)
    }

    fn set_bit(&mut self, area: u8, byte: u32, bit: u8, on: bool) {
        let mask = 1u8 << bit;
        let cur = self.bytes.get(&(area, byte)).copied().unwrap_or(0);
        let v = if on { cur | mask } else { cur & !mask };
        self.bytes.insert((area, byte), v);
    }
}

fn seeded_mem() -> MockMem {
    let mut m = MockMem::default();
    m.put(0x06, 0, &1000i16.to_be_bytes()); // AIW0 = 1000
    m.put(0x06, 2, &(-2000i16).to_be_bytes()); // AIW2 = -2000（负值符号路径）
    m.put(0x07, 0, &512u16.to_be_bytes()); // AQW0 = 512
    m.put(0x84, 0, &7u16.to_be_bytes()); // VW0 = 7
    m.put(0x84, 4, &2.5f32.to_be_bytes()); // VD4 = 2.5
    m.put(0x05, 0, &[0x01]); // SM0.0 = true
    m.put(0x83, 0, &4660u16.to_be_bytes()); // MW0 = 4660
    m.put(0x1E, 6, &42u16.to_be_bytes()); // C3 = 42（元素 3 × 2 字节）
    m.put(0x1F, 10, &77u16.to_be_bytes()); // T5 = 77（元素 5 × 2 字节）
    m.put(0x81, 0, &[0x08]); // I0.3 = true
    m
}

struct MockState {
    mem: Mutex<MockMem>,
    connections: AtomicUsize,
    requests: AtomicUsize,
    /// >0 时在第 N 个请求的响应发出后断开连接（重连用例）。
    close_after_requests: AtomicUsize,
    /// 断链只触发一次（避免重连后又被同一条规则断开）。
    closed_once: AtomicBool,
    /// 写入返回成功但不落内存（写后回读校验失败用例）。
    ignore_writes: AtomicBool,
    /// 下一个 SD2 请求不回复（超时重连用例）。
    stall_next_request: AtomicBool,
    /// 下一次写请求被受理后，让紧随其后的回读请求超时（写后校验超时用例）。
    stall_after_write: AtomicBool,
}

fn handle_request(pdu: &[u8], mem: &mut MockMem, ignore_writes: bool) -> Vec<u8> {
    assert!(pdu.len() >= 10 && pdu[0] == 0x32 && pdu[1] == 0x01);
    let reference = u16::from_be_bytes([pdu[4], pdu[5]]);
    let plen = u16::from_be_bytes([pdu[6], pdu[7]]) as usize;
    let params = &pdu[10..10 + plen];
    let data = &pdu[10 + plen..];
    match params[0] {
        0xF0 => ack_pdu(reference, &[0xF0, 0, 0, 1, 0, 1, 0, 0xF0], &[]),
        0x04 => {
            let transport = params[5];
            let count = u16::from_be_bytes([params[6], params[7]]);
            let area = params[10];
            let address = u32::from_be_bytes([0, params[11], params[12], params[13]]);
            let (resp_transport, declared, payload) = if transport == 0x01 {
                let byte = address / 8;
                let bit = (address % 8) as u8;
                let p = mem.get_bit(area, byte, bit).map(|on| vec![u8::from(on)]);
                (0x03u8, 1u16, p)
            } else if area == 0x1E || area == 0x1F {
                let start = address * 2;
                let width = 2 * count as usize;
                (0x09u8, width as u16, mem.read(area, start, width))
            } else {
                let start = address / 8;
                let width = width_of(transport) * count as usize;
                (0x04u8, (width * 8) as u16, mem.read(area, start, width))
            };
            let body = match payload {
                Some(p) => {
                    let mut d = vec![0xFF, resp_transport];
                    d.extend_from_slice(&declared.to_be_bytes());
                    d.extend_from_slice(&p);
                    d
                }
                None => vec![0x0A, resp_transport, 0, 0],
            };
            ack_pdu(reference, &[0x04, 1], &body)
        }
        0x05 => {
            let transport = params[5];
            let count = u16::from_be_bytes([params[6], params[7]]);
            let area = params[10];
            let address = u32::from_be_bytes([0, params[11], params[12], params[13]]);
            let dtransport = data[1];
            let declared = u16::from_be_bytes([data[2], data[3]]) as usize;
            let byte_len = if dtransport == 0x04 || dtransport == 0x05 {
                declared / 8
            } else {
                declared
            };
            let payload = &data[4..4 + byte_len];
            let ok = if ignore_writes {
                true
            } else if transport == 0x01 {
                for (i, &b) in payload.iter().enumerate() {
                    let addr = address + i as u32;
                    mem.set_bit(area, addr / 8, (addr % 8) as u8, b != 0);
                }
                true
            } else if area == 0x1E || area == 0x1F {
                mem.write(area, address * 2, payload);
                true
            } else {
                let width = width_of(transport) * count as usize;
                if payload.len() != width {
                    false
                } else {
                    mem.write(area, address / 8, payload);
                    true
                }
            };
            ack_pdu(reference, &[0x05, 1], &[if ok { 0xFF } else { 0x0A }])
        }
        _ => ack_pdu(reference, &[], &[]),
    }
}

async fn handle_conn(mut stream: TcpStream, state: Arc<MockState>) {
    state.connections.fetch_add(1, Ordering::SeqCst);
    let mut buf = Vec::new();
    let mut pending: Option<Vec<u8>> = None;
    let mut served_here = 0usize;
    let mut chunk = [0u8; 512];
    'conn: loop {
        let n = match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        loop {
            if buf.is_empty() {
                break;
            }
            match buf[0] {
                SC => {
                    buf.drain(..1);
                }
                SD1 => {
                    if buf.len() < 6 {
                        break;
                    }
                    let dst = buf[1];
                    let ctl = buf[3];
                    buf.drain(..6);
                    if dst == SLAVE && (ctl == 0x5C || ctl == 0x7C) {
                        if let Some(pdu) = &pending {
                            let frame = encode_sd2(MASTER, SLAVE, CTL_REPLY, pdu);
                            if stream.write_all(&frame).await.is_err() {
                                break 'conn;
                            }
                            let threshold = state.close_after_requests.load(Ordering::SeqCst);
                            if threshold > 0
                                && served_here >= threshold
                                && !state.closed_once.swap(true, Ordering::SeqCst)
                            {
                                break 'conn;
                            }
                        }
                    }
                }
                SD2 => {
                    if buf.len() < 4 {
                        break;
                    }
                    let l = buf[1] as usize;
                    if !(3..=252).contains(&l) || buf[2] as usize != l || buf[3] != SD2 {
                        buf.remove(0);
                        continue;
                    }
                    let total = l + 6;
                    if buf.len() < total {
                        break;
                    }
                    let frame: Vec<u8> = buf.drain(..total).collect();
                    let dst = frame[4];
                    let ctl = frame[6];
                    if dst == SLAVE && ctl == CTL_REQUEST {
                        let payload = frame[7..7 + l - 3].to_vec();
                        if state.stall_next_request.swap(false, Ordering::SeqCst) {
                            continue;
                        }
                        let ignore_writes = state.ignore_writes.load(Ordering::SeqCst);
                        let response = {
                            let mut mem = state.mem.lock().expect("mock mem lock");
                            handle_request(&payload, &mut mem, ignore_writes)
                        };
                        // 只统计数据请求（Setup 不算），重连用例据此在首个读响应后断链。
                        if payload.get(10) != Some(&0xF0) {
                            state.requests.fetch_add(1, Ordering::SeqCst);
                            served_here += 1;
                        }
                        pending = Some(response);
                        if payload.get(10) == Some(&0x05)
                            && state.stall_after_write.swap(false, Ordering::SeqCst)
                        {
                            state.stall_next_request.store(true, Ordering::SeqCst);
                        }
                        if stream.write_all(&[SC]).await.is_err() {
                            break 'conn;
                        }
                    }
                }
                _ => {
                    buf.remove(0);
                }
            }
        }
    }
}

/// 进程内最小 PPI 从站（TCP 承载原始 PPI 帧）。
struct MockSlave {
    addr: SocketAddr,
    state: Arc<MockState>,
    cancel: CancellationToken,
}

impl MockSlave {
    async fn spawn(close_after_requests: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock slave");
        let addr = listener.local_addr().expect("local addr");
        let state = Arc::new(MockState {
            mem: Mutex::new(seeded_mem()),
            connections: AtomicUsize::new(0),
            requests: AtomicUsize::new(0),
            close_after_requests: AtomicUsize::new(close_after_requests),
            closed_once: AtomicBool::new(false),
            ignore_writes: AtomicBool::new(false),
            stall_next_request: AtomicBool::new(false),
            stall_after_write: AtomicBool::new(false),
        });
        let cancel = CancellationToken::new();
        let st = state.clone();
        let c = cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = c.cancelled() => break,
                    r = listener.accept() => match r {
                        Ok((stream, _)) => {
                            let st2 = st.clone();
                            tokio::spawn(handle_conn(stream, st2));
                        }
                        Err(_) => break,
                    }
                }
            }
        });
        Self {
            addr,
            state,
            cancel,
        }
    }

    fn url(&self) -> String {
        format!("tcp://{}", self.addr)
    }

    fn mem_read(&self, area: u8, start: u32, len: usize) -> Option<Vec<u8>> {
        self.state
            .mem
            .lock()
            .expect("mock mem lock")
            .read(area, start, len)
    }
}

impl Drop for MockSlave {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Env {
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    shutdown: CancellationToken,
    mgr: Arc<InstanceManager>,
    inst: String,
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

fn device(children: Vec<ChildSpec>) -> DeviceSpec {
    DeviceSpec {
        label: "bench".into(),
        value: "devP".into(),
        children,
        slave_id: None,
    }
}

async fn setup(
    inst_id: &str,
    serial: &str,
    children: Vec<ChildSpec>,
    extra_cfg: serde_json::Value,
    readonly_tag: Option<&str>,
) -> Env {
    let data_dir = test_data_dir(&format!("s7ppi-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings =
        common::register_devices_as_models(&client, inst_id, "s7ppiClient", vec![device(children)])
            .await;
    if let Some(tag) = readonly_tag {
        let dev = rs_iot::model::store::get_device(&client, "devP")
            .await
            .expect("get_device")
            .expect("devreg devP");
        let mut model = rs_iot::model::store::get_model(&client, &dev.model)
            .await
            .expect("get_model")
            .expect("model devP");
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
        "serial": serial,
        "baud": 19200,
        "parity": "even",
        "station": 2,
        "local_station": 0,
        "period": 1,
        "timeout_ms": 500,
        "retries": 3,
        "verify_write": true,
    });
    if let (Some(dst), Some(src)) = (app_config.as_object_mut(), extra_cfg.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let inst = InstConfig {
        inst_id: inst_id.into(),
        inst_name: "it s7ppi".into(),
        app_code: PluginName::new("s7ppiClient"),
        app_type: AppType::South,
        auto_start: true,
        app_config,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start s7ppi");

    Env {
        handle,
        client,
        shutdown: ctx.shutdown,
        mgr,
        inst: inst_id.to_string(),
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
        if Instant::now() > deadline {
            panic!(
                "rtdata devP.{tag} 未在期限内变为 {want}（最后值 {:?}）",
                common::rtdata_bool(&env.client, "devP", tag).await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn all_area_children() -> Vec<ChildSpec> {
    vec![
        child("ai0", "AIW0", "i16"),
        child("ai1", "AIW2", "i16"),
        child("aq0", "AQW0", "u16"),
        child("vw0", "VW0", "u16"),
        child("real", "VD4", "f32"),
        child("flag", "SM0.0", "bool"),
        child("marker", "MW0", "u16"),
        child("counter", "C3", "u16"),
        child("timer", "T5", "u16"),
        child("input", "I0.3", "bool"),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_reads_every_area_into_rtdata() {
    let slave = MockSlave::spawn(0).await;
    let env = setup(
        "read-all",
        &slave.url(),
        all_area_children(),
        json!({}),
        None,
    )
    .await;

    assert_eq!(wait_rtdata_f64(&env, "ai0", |v| v == 1000.0).await, 1000.0);
    assert_eq!(
        wait_rtdata_f64(&env, "ai1", |v| v == -2000.0).await,
        -2000.0
    );
    assert_eq!(wait_rtdata_f64(&env, "aq0", |v| v == 512.0).await, 512.0);
    assert_eq!(wait_rtdata_f64(&env, "vw0", |v| v == 7.0).await, 7.0);
    assert_eq!(
        wait_rtdata_f64(&env, "real", |v| (v - 2.5).abs() < 1e-6).await,
        2.5
    );
    wait_rtdata_bool(&env, "flag", true).await;
    assert_eq!(
        wait_rtdata_f64(&env, "marker", |v| v == 4660.0).await,
        4660.0
    );
    assert_eq!(wait_rtdata_f64(&env, "counter", |v| v == 42.0).await, 42.0);
    assert_eq!(wait_rtdata_f64(&env, "timer", |v| v == 77.0).await, 77.0);
    wait_rtdata_bool(&env, "input", true).await;

    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_write_round_trip_with_readback() {
    let slave = MockSlave::spawn(0).await;
    let env = setup("write", &slave.url(), all_area_children(), json!({}), None).await;
    wait_rtdata_f64(&env, "ai0", |v| v == 1000.0).await;

    // u16 写入 VW0（按 tag）。
    write_and_ack(&env, "devP", json!({"tag": "vw0", "value": 4660}))
        .await
        .expect("VW0 写入应成功");
    assert_eq!(slave.mem_read(0x84, 0, 2), Some(vec![0x12, 0x34]));
    wait_rtdata_f64(&env, "vw0", |v| v == 4660.0).await;

    // f32 写入 VD4（写后回读校验 4 字节）。
    write_and_ack(&env, "devP", json!({"tag": "real", "value": 3.5}))
        .await
        .expect("VD4 写入应成功");
    wait_rtdata_f64(&env, "real", |v| (v - 3.5).abs() < 1e-6).await;

    // 模拟量输出 AQW0（WORD + T_WORD 位长）。
    write_and_ack(&env, "devP", json!({"tag": "aq0", "value": 1234}))
        .await
        .expect("AQW0 写入应成功");
    assert_eq!(slave.mem_read(0x07, 0, 2), Some(vec![0x04, 0xD2]));
    wait_rtdata_f64(&env, "aq0", |v| v == 1234.0).await;

    // 位写 SM0.0（T_BIT，1 字节）。
    write_and_ack(&env, "devP", json!({"tag": "flag", "value": false}))
        .await
        .expect("SM0.0 写入应成功");
    wait_rtdata_bool(&env, "flag", false).await;

    // 计数器 C3（T_OCTET，2 字节）。
    write_and_ack(&env, "devP", json!({"tag": "counter", "value": 99}))
        .await
        .expect("C3 写入应成功");
    assert_eq!(slave.mem_read(0x1E, 6, 2), Some(vec![0x00, 0x63]));
    wait_rtdata_f64(&env, "counter", |v| v == 99.0).await;

    // 地址形态（原生客户端）：MW0。
    write_and_ack(
        &env,
        "devP",
        json!({"address": "MW0", "value": 77, "kind": "u16"}),
    )
    .await
    .expect("MW0 地址写应成功");
    wait_rtdata_f64(&env, "marker", |v| v == 77.0).await;

    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_item_error_marks_point_null_without_disconnect() {
    let slave = MockSlave::spawn(0).await;
    let children = vec![
        child("ai0", "AIW0", "i16"),
        child("bad", "AIW4", "i16"), // 未映射 → mock 回 item error 0x0A
    ];
    let env = setup("item-err", &slave.url(), children, json!({}), None).await;
    wait_rtdata_f64(&env, "ai0", |v| v == 1000.0).await;
    // Null 不落 rtdata（db/rtdata.rs 跳过 Null）：坏点无值，但实例保持连接、好点持续更新。
    assert!(
        common::rtdata_f64(&env.client, "devP", "bad")
            .await
            .is_none(),
        "坏点不应有数值"
    );
    let ts1 = common::rtdata_ts(&env.client, "devP", "ai0").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let ts2 = common::rtdata_ts(&env.client, "devP", "ai0").await;
    assert!(
        ts2.is_some() && ts2 != ts1,
        "坏点不应拖垮采集（{ts1:?} → {ts2:?}）"
    );
    assert_eq!(
        slave.state.connections.load(Ordering::SeqCst),
        1,
        "条目错误不得触发重连"
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_rejects_write_to_readonly_tag() {
    let slave = MockSlave::spawn(0).await;
    let env = setup(
        "readonly",
        &slave.url(),
        all_area_children(),
        json!({}),
        Some("vw0"),
    )
    .await;
    wait_rtdata_f64(&env, "ai0", |v| v == 1000.0).await;
    let err = write_and_ack(&env, "devP", json!({"tag": "vw0", "value": 1}))
        .await
        .expect_err("rw=r 点位必须拒绝写入");
    assert!(err.contains("只读"), "错误文本应含只读: {err}");
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_reconnects_after_slave_drops_connection() {
    // 第 1 个请求响应后 mock 主动断开 → 插件下一拍读到 EOF → 重连并重新 Setup。
    let slave = MockSlave::spawn(1).await;
    let env = setup(
        "reconnect",
        &slave.url(),
        all_area_children(),
        json!({}),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "ai0", |v| v == 1000.0).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while slave.state.connections.load(Ordering::SeqCst) < 2 {
        assert!(
            Instant::now() < deadline,
            "10s 内未重连（connections={}）",
            slave.state.connections.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    wait_rtdata_f64(&env, "vw0", |v| v == 7.0).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_write_verify_mismatch_is_reported_and_session_recovers() {
    let slave = MockSlave::spawn(0).await;
    let env = setup(
        "verify-mismatch",
        &slave.url(),
        all_area_children(),
        json!({}),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "ai0", |v| v == 1000.0).await;

    // 从站回 0xFF 成功但实际不落内存：插件写后回读发现值未变，应回执失败。
    slave.state.ignore_writes.store(true, Ordering::SeqCst);
    let err = write_and_ack(&env, "devP", json!({"tag": "vw0", "value": 4660}))
        .await
        .expect_err("写后校验不一致必须报错");
    assert!(
        err.contains("写后校验失败"),
        "错误文本应含写后校验失败: {err}"
    );
    assert_eq!(slave.mem_read(0x84, 0, 2), Some(vec![0x00, 0x07]));
    wait_rtdata_f64(&env, "vw0", |v| v == 7.0).await;

    // 恢复后同一会话仍可写成功。
    slave.state.ignore_writes.store(false, Ordering::SeqCst);
    write_and_ack(&env, "devP", json!({"tag": "vw0", "value": 4660}))
        .await
        .expect("恢复后写入应成功");
    wait_rtdata_f64(&env, "vw0", |v| v == 4660.0).await;
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_timeout_reconnects_and_recovers() {
    let slave = MockSlave::spawn(0).await;
    // 首个请求（Setup）不回复：插件超时失败 → 下拍重连 → 第二连接正常出数。
    slave.state.stall_next_request.store(true, Ordering::SeqCst);
    let env = setup(
        "timeout",
        &slave.url(),
        all_area_children(),
        json!({"timeout_ms": 200, "retries": 1}),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "ai0", |v| v == 1000.0).await;
    assert!(
        slave.state.connections.load(Ordering::SeqCst) >= 2,
        "超时后应重连（connections={}）",
        slave.state.connections.load(Ordering::SeqCst)
    );
    teardown(env).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s7ppi_write_verify_timeout_is_reported_and_session_recovers() {
    let slave = MockSlave::spawn(0).await;
    slave.state.stall_after_write.store(true, Ordering::SeqCst);
    let env = setup(
        "verify-timeout",
        &slave.url(),
        all_area_children(),
        json!({"timeout_ms": 200, "retries": 1}),
        None,
    )
    .await;
    wait_rtdata_f64(&env, "ai0", |v| v == 1000.0).await;

    let err = write_and_ack(&env, "devP", json!({"tag": "vw0", "value": 4660}))
        .await
        .expect_err("写后校验读超时必须报错");
    assert!(
        err.contains("写后校验超时"),
        "错误文本应含写后校验超时: {err}"
    );

    // 校验超时会话被丢弃，下拍重连后写应恢复。
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match write_and_ack(&env, "devP", json!({"tag": "vw0", "value": 1234})).await {
            Ok(()) => break,
            Err(e) => {
                assert!(Instant::now() < deadline, "15s 内重连后写未成功: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
    wait_rtdata_f64(&env, "vw0", |v| v == 1234.0).await;
    teardown(env).await;
}
