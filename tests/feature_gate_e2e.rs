#![cfg(not(feature = "modbus"))]
//! Feature 裁剪优雅降级测试（R1）：关闭 `modbus` feature 后，`modbus_client` 插件
//! 不被 `inventory` 注册，此时建 `app_code="modbusClient"` 的实例，`find_source`
//! 返回 `None` → `start_source` 返回 `Config` 错误（"source plugin not found"），
//! 而非 panic 或静默成功。
//!
//! 与 `s7_e2e.rs` 的 `#![cfg(feature = "s7")]` 对称：s7_e2e 验证**开启**方向
//! （协议插件正常工作），本测试验证**关闭**方向（未注册时优雅降级）。仅在
//! `modbus` feature 关闭时编译运行；CI `minimal` job（`--no-default-features
//! --features lua`）执行它。
//!
//! 2026-12-14 增补：`iec101Client` / `pmuClient` 同为独立 feature（默认关），
//! 在最小裁剪档下也必须走同一条优雅降级路径。

mod common;

use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::{AppType, DeviceBinding, HostKind, Hwid, InstConfig, PluginName, Sample};
use tokio_util::sync::CancellationToken;

/// 最小 HostContext + InstanceManager（不启动 pipeline，命令只到 `find_source`）。
struct GateEnv {
    handle: lux::ServerHandle,
    shutdown: CancellationToken,
    mgr: InstanceManager,
}

async fn gate_env(name: &str) -> GateEnv {
    let data_dir = common::test_data_dir(name);
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    let shutdown = CancellationToken::new();
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client,
        hwid: Hwid::new("it-hwid"),
        shutdown: shutdown.clone(),
        ctl_registry: CtlRegistry::new(std::sync::Arc::new(
            rs_iot::process_metrics::ProcessMetrics::new(),
        )),
        bridge_registry: rs_iot::host::BridgeRegistry::new(),
        metrics: std::sync::Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let (hub_tx, _hub_rx) = tokio::sync::mpsc::channel::<Sample>(64);
    let mgr = InstanceManager::new(ctx, hub_tx);
    GateEnv {
        handle,
        shutdown,
        mgr,
    }
}

async fn gate_stop(env: GateEnv) {
    env.shutdown.cancel();
    env.mgr.stop_all().await;
    common::stop_lux(env.handle).await;
}

/// 建一个 app_code 实例并返回 `start_source` 的错误文本（成功则返回空串）。
async fn start_gated(env: &GateEnv, app_code: &str) -> String {
    let inst = InstConfig {
        inst_id: format!("gated-{app_code}").into(),
        inst_name: format!("gated {app_code}"),
        app_code: PluginName::new(app_code),
        app_type: AppType::South,
        auto_start: true,
        app_config: serde_json::json!({}),
        // 设备构造仅占形：find_source 在设备解析前即失败。M-2 起 devices 为
        // Vec<DeviceBinding>（DeviceSpec 旧形态已随内联点表退役）。
        devices: vec![DeviceBinding {
            devid: "devG".into(),
            bind: Default::default(),
        }],
        host_kind: HostKind::Builtin,
    };
    match env.mgr.start_source(inst).await {
        Ok(()) => String::new(),
        Err(e) => format!("{e}"),
    }
}

/// 关闭 `modbus` feature 时，`modbusClient` 实例应返回 Config 错误（优雅降级），
/// 验证 `find_source` 找不到插件时的错误路径——feature 化后协议被裁剪的正向反馈。
#[tokio::test]
async fn gated_plugin_returns_config_error_when_feature_off() {
    let env = gate_env("feature-gate").await;
    let msg = start_gated(&env, "modbusClient").await;
    assert!(
        msg.contains("source plugin not found"),
        "关 modbus feature 时 modbusClient 应返回 'source plugin not found'，实际: {msg}"
    );
    gate_stop(env).await;
}

/// 101/PMU 同为独立 feature（默认关）：最小裁剪档下两者都必须优雅降级。
#[tokio::test]
async fn gated_iec101_and_pmu_plugins_degrade_gracefully_when_features_off() {
    let env = gate_env("feature-gate-101-pmu").await;
    for app in ["iec101Client", "pmuClient"] {
        let msg = start_gated(&env, app).await;
        assert!(
            msg.contains("source plugin not found"),
            "关对应 feature 时 {app} 应返回 'source plugin not found'，实际: {msg}"
        );
    }
    gate_stop(env).await;
}

/// s7ppiClient 同为独立 feature（默认关）：关闭时必须优雅降级。
#[cfg(not(feature = "s7ppi"))]
#[tokio::test]
async fn gated_s7ppi_plugin_degrades_gracefully_when_feature_off() {
    let env = gate_env("feature-gate-s7ppi").await;
    let msg = start_gated(&env, "s7ppiClient").await;
    assert!(
        msg.contains("source plugin not found"),
        "关 s7ppi feature 时 s7ppiClient 应返回 'source plugin not found'，实际: {msg}"
    );
    gate_stop(env).await;
}

/// dlt645Client 同为独立 feature（默认关）：关闭时必须优雅降级。
#[cfg(not(feature = "dlt645"))]
#[tokio::test]
async fn gated_dlt645_plugin_degrades_gracefully_when_feature_off() {
    let env = gate_env("feature-gate-dlt645").await;
    let msg = start_gated(&env, "dlt645Client").await;
    assert!(
        msg.contains("source plugin not found"),
        "关 dlt645 feature 时 dlt645Client 应返回 'source plugin not found'，实际: {msg}"
    );
    gate_stop(env).await;
}
