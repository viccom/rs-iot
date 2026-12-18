//! modbus 写后读回校验（T2.2）端到端：mock 从站 + `verify_write=true`。
//!
//! 三条路径：
//! ① 写成功 + 读回一致 → 回执 Ok
//! ② 写成功 + 读回不一致（mock 撒谎：写时不落值，读回旧值）→ 回执 Err 且文本含
//!    “写入已发出”（不得谎报成功，也不自动回滚）
//! ③ `verify_write=false` 缺省：读回不一致也 Ok（旧行为不变，零回归）
//!
//! 编排照 `tests/modbus_multi_slave_e2e.rs`（hub_rx 不消费，直接写命令+回执）。
#![cfg(feature = "modbus")]

mod common;

use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::{
    AppType, ChildSpec, CtlMessage, DeviceSpec, HostKind, Hwid, InstConfig, InstId, PluginName,
    Sample,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// mock 从站行为开关：`apply_write` = 写时真的落值；false = “撒谎”（写应答成功
/// 但不落值，读回旧值 0）。后者是 ThingsGateway `RpcWriteCheck` 针对的现场故障形态。
#[derive(Clone, Copy)]
struct MockMode {
    apply_write: bool,
    /// 写后忽略后续 FC03 读（模拟“写应答成功但读回无响应”→ 校验超时）。
    ignore_reads_after_write: bool,
}

/// 起一个支持 FC03/FC06/FC16 的 mock TCP 从站（单 unit，全 unit 同响应）。
async fn spawn_mock(mode: MockMode) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("mock bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        loop {
            if let Ok((sock, _)) = listener.accept().await {
                tokio::spawn(handle_conn(sock, mode));
            }
        }
    });
    addr
}

async fn handle_conn(mut sock: TcpStream, mode: MockMode) {
    // 128 个 holding 寄存器（初值 0）。
    let mut regs = vec![0u16; 128];
    let mut wrote = false;
    let mut hdr = [0u8; 7];
    loop {
        if sock.read_exact(&mut hdr).await.is_err() {
            return;
        }
        let tid = u16::from_be_bytes([hdr[0], hdr[1]]);
        let uid = hdr[6];
        let pdu_len = (u16::from_be_bytes([hdr[4], hdr[5]]) as usize).saturating_sub(1);
        let mut pdu = vec![0u8; pdu_len];
        if pdu_len > 0 && sock.read_exact(&mut pdu).await.is_err() {
            return;
        }
        if pdu.is_empty() {
            continue;
        }
        let fc = pdu[0];
        let mut resp = Vec::new();
        match fc {
            3 => {
                if mode.ignore_reads_after_write && wrote {
                    continue;
                }
                // FC03 读 holding
                let addr = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                let qty = u16::from_be_bytes([pdu[3], pdu[4]]) as usize;
                let end = (addr + qty).min(regs.len());
                let data: Vec<u8> = regs[addr..end]
                    .iter()
                    .flat_map(|r| r.to_be_bytes())
                    .collect();
                push_read_resp(&mut resp, tid, uid, fc, &data);
            }
            6 => {
                // FC06 写单寄存器
                wrote = true;
                if mode.apply_write {
                    let addr = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                    let val = u16::from_be_bytes([pdu[3], pdu[4]]);
                    if addr < regs.len() {
                        regs[addr] = val;
                    }
                }
                // 应答 echo 请求（写成功语义），无论是否落值
                push_write_resp(&mut resp, tid, uid, fc, &pdu[1..5]);
            }
            16 => {
                // FC16 写多寄存器
                wrote = true;
                if mode.apply_write {
                    let addr = u16::from_be_bytes([pdu[1], pdu[2]]) as usize;
                    let qty = u16::from_be_bytes([pdu[3], pdu[4]]) as usize;
                    let data = &pdu[6..];
                    for i in 0..qty {
                        let off = i * 2;
                        if off + 1 < data.len() && addr + i < regs.len() {
                            regs[addr + i] = u16::from_be_bytes([data[off], data[off + 1]]);
                        }
                    }
                }
                // 应答 echo addr+qty（写成功语义）
                push_write_resp(&mut resp, tid, uid, fc, &pdu[1..5]);
            }
            _ => continue,
        }
        let _ = sock.write_all(&resp).await;
    }
}

/// 读响应（FC03）：fc + byte_count + data。
fn push_read_resp(resp: &mut Vec<u8>, tid: u16, uid: u8, fc: u8, data: &[u8]) {
    resp.extend_from_slice(&tid.to_be_bytes());
    resp.extend_from_slice(&0u16.to_be_bytes()); // pid=0
    let len = 3 + data.len();
    resp.extend_from_slice(&(len as u16).to_be_bytes());
    resp.push(uid);
    resp.push(fc);
    resp.push(data.len() as u8);
    resp.extend_from_slice(data);
}

/// 写响应（FC06/FC16）：fc + addr(2) + value/qty(2)，**无 byte_count 字段**。
fn push_write_resp(resp: &mut Vec<u8>, tid: u16, uid: u8, fc: u8, echo: &[u8]) {
    resp.extend_from_slice(&tid.to_be_bytes());
    resp.extend_from_slice(&0u16.to_be_bytes()); // pid=0
    let len = 2 + echo.len(); // unit(1)+fc(1)+echo
    resp.extend_from_slice(&(len as u16).to_be_bytes());
    resp.push(uid);
    resp.push(fc);
    resp.extend_from_slice(echo);
}

/// 起环境：lux + InstanceManager + modbusClient 实例（verify_write 可配）。
async fn setup(
    verify_write: bool,
    mode: MockMode,
    readonly: bool,
) -> (
    Arc<InstanceManager>,
    lux::EmbeddedClient,
    String,
    CancellationToken,
    lux::ServerHandle,
) {
    let addr = spawn_mock(mode).await;
    let inst_id = format!("mbwv-{}", std::process::id());
    let data_dir = common::test_data_dir(&format!("modbus-wv-{inst_id}"));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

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
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let (hub_tx, _hub_rx) = tokio::sync::mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(ctx, hub_tx));
    let devices = vec![DeviceSpec {
        label: "d1".into(),
        value: "d1".into(),
        children: vec![ChildSpec {
            label: "sp".into(),
            value: "holding:0:u16".into(),
            r#type: "u16".into(),
            props: None,
        }],
        slave_id: Some(1),
    }];
    let bindings =
        common::register_devices_as_models(&client, &inst_id, "modbusClient", devices).await;
    if readonly {
        // T2.4：把模型标签改为 rw=r，验证完整 CtlMessage 写链路被拒。
        let dev = rs_iot::model::store::get_device(&client, "d1")
            .await
            .expect("get_device")
            .expect("devreg d1");
        let mut model = rs_iot::model::store::get_model(&client, &dev.model)
            .await
            .expect("get_model")
            .expect("model d1");
        model.tags[0].rw = rs_iot::model::types::TagRw::R;
        rs_iot::model::store::set_model(&client, &model)
            .await
            .expect("set_model");
    }
    let mut app = serde_json::json!({
        "kind": "tcp",
        "endpoint": addr.to_string(),
        "period": 1,
        "request_timeout_secs": 1,
    });
    if verify_write {
        app["verify_write"] = serde_json::json!(true);
    }
    let inst = InstConfig {
        inst_id: inst_id.clone().into(),
        inst_name: "it modbus write-verify".into(),
        app_code: PluginName::new("modbusClient"),
        app_type: AppType::South,
        auto_start: false,
        app_config: app,
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start modbus");
    // 等实例连上（首拍采集 tick 有相位延迟；写命令依赖 session 已建立）。
    tokio::time::sleep(Duration::from_millis(1500)).await;
    (mgr, client, inst_id, shutdown, handle)
}

/// 停实例（退出路径无条件 flush stat）后读 `stat:<inst>`，断言 T2.5 回读指标。
async fn stop_and_read_extra(
    mgr: &InstanceManager,
    client: &lux::EmbeddedClient,
    inst: &str,
) -> serde_json::Map<String, serde_json::Value> {
    mgr.stop(inst).await.expect("stop inst");
    let stat = rs_iot::db::stat::read(client, inst)
        .await
        .expect("read stat")
        .expect("stat should exist");
    stat.extra
}

/// 从 extra 取整数字段（缺失视为 0）。
fn extra_u64(extra: &serde_json::Map<String, serde_json::Value>, key: &str) -> u64 {
    extra.get(key).and_then(|v| v.as_u64()).unwrap_or(0)
}

async fn write_and_ack(mgr: &InstanceManager, inst: &str, value: u16) -> Result<(), String> {
    let req_id = format!(
        "{inst}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let rx = mgr.begin_write_ack(&req_id);
    let sent = mgr.send_ctl(
        inst,
        CtlMessage {
            instance: InstId::new(inst.to_string()),
            devid: "d1".into(),
            cmd: "write".into(),
            data: format!(r#"{{"tag":"sp","value":{value}}}"#),
            request_id: Some(req_id.clone()),
        },
    );
    assert!(sent, "send_ctl 应命中运行中的实例 {inst}");
    match tokio::time::timeout(Duration::from_secs(6), rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => panic!("写回执槽被取消: {e}"),
        Err(_) => panic!("6s 内未收到写回执"),
    }
}

/// ① 写成功 + 读回一致 → Ok。
#[tokio::test]
async fn verify_write_ok_when_readback_matches() {
    let (mgr, client, inst, shutdown, handle) = setup(
        true,
        MockMode {
            apply_write: true,
            ignore_reads_after_write: false,
        },
        false,
    )
    .await;
    let r = write_and_ack(&mgr, &inst, 4321).await;
    let extra = stop_and_read_extra(&mgr, &client, &inst).await;
    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    assert!(r.is_ok(), "读回一致应 Ok: {r:?}");
    assert_eq!(extra_u64(&extra, "write_verify_fail_count"), 0);
    assert_eq!(extra_u64(&extra, "write_verify_timeout_count"), 0);
    assert!(
        extra.contains_key("write_verify_duration_ms"),
        "成功回读也应记录耗时: {extra:?}"
    );
}

/// ② 写成功 + 读回不一致 → Err，且文本必须声明“写入已发出”（不谎报、不回滚）。
#[tokio::test]
async fn verify_write_err_when_readback_lies() {
    let (mgr, client, inst, shutdown, handle) = setup(
        true,
        MockMode {
            apply_write: false,
            ignore_reads_after_write: false,
        },
        false,
    )
    .await;
    let r = write_and_ack(&mgr, &inst, 4321).await;
    let extra = stop_and_read_extra(&mgr, &client, &inst).await;
    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let e = r.expect_err("读回不一致必须 Err");
    assert!(e.contains("写后校验失败"), "{e}");
    assert!(e.contains("写入已发出"), "{e}");
    assert!(
        e.contains("4321") && e.contains("0"),
        "应含期望/读回值: {e}"
    );
    assert_eq!(
        extra_u64(&extra, "write_verify_fail_count"),
        1,
        "不一致计入 fail_count: {extra:?}"
    );
    assert_eq!(
        extra_u64(&extra, "write_verify_timeout_count"),
        0,
        "不一致不属于超时分类: {extra:?}"
    );
    assert!(extra.contains_key("write_verify_duration_ms"), "{extra:?}");
}

/// ③ 缺省 verify_write=false：即使读回撒谎也 Ok（旧行为，零回归）。
#[tokio::test]
async fn verify_write_disabled_keeps_legacy_ok() {
    let (mgr, client, inst, shutdown, handle) = setup(
        false,
        MockMode {
            apply_write: false,
            ignore_reads_after_write: false,
        },
        false,
    )
    .await;
    let r = write_and_ack(&mgr, &inst, 4321).await;
    let extra = stop_and_read_extra(&mgr, &client, &inst).await;
    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    assert!(r.is_ok(), "verify_write=false 应保持旧行为 Ok: {r:?}");
    assert!(
        !extra.contains_key("write_verify_fail_count")
            && !extra.contains_key("write_verify_timeout_count")
            && !extra.contains_key("write_verify_duration_ms"),
        "未开启回读不应写回读指标: {extra:?}"
    );
}

/// ④ 写成功但读回无响应：校验超时 → Err，且声明“写入已发出”并拆 session。
#[tokio::test]
async fn verify_write_timeout_after_write_applied() {
    let (mgr, client, inst, shutdown, handle) = setup(
        true,
        MockMode {
            apply_write: true,
            ignore_reads_after_write: true,
        },
        false,
    )
    .await;
    let r = write_and_ack(&mgr, &inst, 4321).await;
    let extra = stop_and_read_extra(&mgr, &client, &inst).await;
    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let e = r.expect_err("读回超时必须 Err");
    assert!(e.contains("写后校验超时"), "{e}");
    assert!(e.contains("写入已发出"), "{e}");
    assert_eq!(
        extra_u64(&extra, "write_verify_fail_count"),
        1,
        "超时计入 fail_count: {extra:?}"
    );
    assert_eq!(
        extra_u64(&extra, "write_verify_timeout_count"),
        1,
        "超时分类计数: {extra:?}"
    );
    assert!(extra.contains_key("write_verify_duration_ms"), "{extra:?}");
}

/// ⑤ 模型标签 rw=r：完整 CtlMessage 写链路必须拒写（T2.4）。
#[tokio::test]
async fn write_rejected_when_model_tag_readonly() {
    let (mgr, _client, inst, shutdown, handle) = setup(
        false,
        MockMode {
            apply_write: true,
            ignore_reads_after_write: false,
        },
        true,
    )
    .await;
    let r = write_and_ack(&mgr, &inst, 4321).await;
    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let e = r.expect_err("rw=r 必须拒写");
    assert!(e.contains("rw=r"), "{e}");
}
