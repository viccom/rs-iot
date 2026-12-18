//! T1.2/T1.5：Modbus 多采集组按到期独立调度 e2e（D1/D2/D5）。
//!
//! 两个设备分属 `fast`（200ms）与 `slow`（1000ms）组，mock 从站统计各自 FC03
//! 请求次数：验证 fast 组显著高频、slow 组低频（单连接串行），且
//! `stat:<inst>` 的 `extra.collect_groups` 可见组配置与 per-group 计数。
#![cfg(feature = "modbus")]

mod common;

use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::{
    AppType, ChildSpec, DeviceSpec, HostKind, Hwid, InstConfig, PluginName, Sample,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Counts {
    fast: AtomicU64,
    slow: AtomicU64,
}

async fn spawn_mock(counts: Arc<Counts>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("mock bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        loop {
            if let Ok((sock, _)) = listener.accept().await {
                let counts = counts.clone();
                tokio::spawn(async move { handle_conn(sock, counts).await });
            }
        }
    });
    addr
}

/// 单连接串行处理 FC03：地址 0 计 fast，地址 10 计 slow；返回固定可区分值。
async fn handle_conn(mut sock: TcpStream, counts: Arc<Counts>) {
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
        if pdu.len() < 5 || pdu[0] != 3 {
            continue;
        }
        let start = u16::from_be_bytes([pdu[1], pdu[2]]);
        let qty = u16::from_be_bytes([pdu[3], pdu[4]]).max(1);
        match start {
            0 => {
                counts.fast.fetch_add(1, Ordering::Relaxed);
            }
            10 => {
                counts.slow.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
        let mut data = Vec::with_capacity(qty as usize * 2);
        for i in 0..qty {
            let v = start.wrapping_add(i).wrapping_add(0x1100);
            data.extend_from_slice(&v.to_be_bytes());
        }
        let mut resp = Vec::new();
        resp.extend_from_slice(&tid.to_be_bytes());
        resp.extend_from_slice(&0u16.to_be_bytes());
        resp.extend_from_slice(&((3 + data.len()) as u16).to_be_bytes());
        resp.push(uid);
        resp.push(3);
        resp.push(data.len() as u8);
        resp.extend_from_slice(&data);
        if sock.write_all(&resp).await.is_err() {
            return;
        }
    }
}

fn device(devid: &str, addr: &str) -> DeviceSpec {
    DeviceSpec {
        label: devid.into(),
        value: devid.into(),
        children: vec![ChildSpec {
            label: "sp".into(),
            value: addr.into(),
            r#type: "u16".into(),
            props: None,
        }],
        slave_id: Some(1),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modbus_groups_collect_at_independent_intervals() {
    let counts = Arc::new(Counts::default());
    let addr = spawn_mock(counts.clone()).await;
    let inst_id = format!("mbgrp-{}", std::process::id());
    let data_dir = common::test_data_dir(&format!("collect-group-{inst_id}"));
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
    let (hub_tx, mut hub_rx) = tokio::sync::mpsc::channel::<Sample>(256);
    let mgr = Arc::new(InstanceManager::new(ctx, hub_tx));
    let mut bindings = common::register_devices_as_models(
        &client,
        &inst_id,
        "modbusClient",
        vec![
            device("devA", "holding:0:u16"),
            device("devB", "holding:10:u16"),
        ],
    )
    .await;
    assert_eq!(bindings.len(), 2, "两台设备应各生成一条绑定");
    bindings[0]
        .bind
        .insert("collect_group".into(), "fast".into());
    bindings[0].bind.insert("interval_ms".into(), "200".into());
    bindings[1]
        .bind
        .insert("collect_group".into(), "slow".into());
    bindings[1].bind.insert("interval_ms".into(), "1000".into());
    let inst = InstConfig {
        inst_id: inst_id.clone().into(),
        inst_name: "it collect groups".into(),
        app_code: PluginName::new("modbusClient"),
        app_type: AppType::South,
        auto_start: false,
        app_config: serde_json::json!({
            "kind": "tcp",
            "endpoint": addr.to_string(),
            "period": 5,
            "request_timeout_secs": 1,
        }),
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start modbus");

    // 两个组各自出数（slow 组首拍相位 ≤1s）。
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while !(seen.contains("devA") && seen.contains("devB")) {
        let left = wait_deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            panic!("6s 内未收到两组 Sample（已见 {seen:?}）");
        }
        match tokio::time::timeout(left, hub_rx.recv()).await {
            Ok(Some(sample)) => {
                seen.insert(sample.devid);
            }
            Ok(None) => break,
            Err(_) => panic!("6s 内未收到两组 Sample（已见 {seen:?}）"),
        }
    }
    assert!(
        seen.contains("devA") && seen.contains("devB"),
        "两个采集组都应出数: {seen:?}"
    );

    tokio::time::sleep(Duration::from_millis(3000)).await;
    let fast_reqs = counts.fast.load(Ordering::Relaxed);
    let slow_reqs = counts.slow.load(Ordering::Relaxed);

    mgr.stop(&inst_id).await.expect("stop inst");
    let stat = rs_iot::db::stat::read(&client, &inst_id)
        .await
        .expect("read stat")
        .expect("stat should exist");
    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;

    assert!(fast_reqs >= 4, "fast 组应至少采集 4 次，实际 {fast_reqs}");
    assert!(slow_reqs >= 1, "slow 组应至少采集 1 次，实际 {slow_reqs}");
    assert!(
        fast_reqs as f64 >= slow_reqs as f64 * 2.0,
        "fast({fast_reqs}) 应显著多于 slow({slow_reqs})（200ms vs 1000ms）"
    );

    let groups = stat
        .extra
        .get("collect_groups")
        .and_then(|v| v.as_object())
        .unwrap_or_else(|| panic!("stat.extra 缺 collect_groups: {:?}", stat.extra));
    let fast = groups.get("fast").expect("fast 组统计");
    let slow = groups.get("slow").expect("slow 组统计");
    assert_eq!(fast.get("interval_ms").and_then(|v| v.as_u64()), Some(200));
    assert_eq!(slow.get("interval_ms").and_then(|v| v.as_u64()), Some(1000));
    assert!(
        fast.get("tick_count").and_then(|v| v.as_u64()).unwrap_or(0) >= 1,
        "fast 组应记录成功拍: {fast:?}"
    );
    assert!(
        slow.get("tick_count").and_then(|v| v.as_u64()).unwrap_or(0) >= 1,
        "slow 组应记录成功拍: {slow:?}"
    );
    assert_eq!(
        fast.get("fail_count").and_then(|v| v.as_u64()),
        Some(0),
        "正常链路 fast 组不应有失败拍: {fast:?}"
    );
}
