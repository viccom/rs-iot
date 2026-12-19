//! luaClient 写回执 e2e（F-2，2026-12-19 死代码审查补齐）。
//!
//! 此前 luaClient 处理 `write` 命令却不声明写回执：REST `POST /command/send`
//! 对它永远「投递即 200」，on_write 失败只落一条 warn。本文件锁三件事：
//! ① 装配后声明回执能力；② on_write 成功 → `Ok`；③ 脚本报错 / 坏 JSON /
//!    未定义 on_write → `Err`（原因可读，REST 侧映射 422）。

mod common;

use common::test_data_dir;
use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, CtlMessage, DeviceBinding, DeviceSpec, HostKind, Hwid, InstConfig, InstId, PluginName,
    Sample,
};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

static REQ_SEQ: AtomicU64 = AtomicU64::new(1);

/// 起一套 lux + 实例管理器（两个 luaClient 实例共用）。
async fn setup(
    tag: &str,
    scripts_root: &std::path::Path,
) -> (lux::ServerHandle, Arc<InstanceManager>, CancellationToken) {
    let data_dir = test_data_dir(tag);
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
    let (hub_tx, hub_rx) = tokio::sync::mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(ctx.clone(), hub_tx));
    let proc: Arc<dyn Processor> = Arc::new(Passthrough);
    let pt = shutdown.child_token();
    let _pipeline = tokio::spawn(rs_iot::pipeline::run(ctx, hub_rx, proc, 1, pt));

    for script in ["wa", "wa_noop"] {
        common::register_devices_as_models(
            &client,
            &format!("lua-{script}"),
            "luaClient",
            vec![DeviceSpec {
                label: "d".into(),
                value: format!("dev_{script}"),
                children: vec![],
                slave_id: None,
            }],
        )
        .await;
        let inst = InstConfig {
            inst_id: InstId::new(format!("lua-{script}")),
            inst_name: script.into(),
            app_code: PluginName::new("luaClient"),
            app_type: AppType::South,
            auto_start: false,
            app_config: json!({
                "script": script,
                "kind": "tcp",
                // 本用例不 request，endpoint 闲置即可（照 lua_stat_e2e）。
                "endpoint": "127.0.0.1:1",
                "period": 1,
                "callback_timeout_ms": 2000,
                "scripts_root": scripts_root.to_str().expect("utf8"),
            }),
            devices: vec![DeviceBinding {
                devid: format!("dev_{script}"),
                bind: Default::default(),
            }],
            host_kind: HostKind::Builtin,
        };
        mgr.start_source(inst).await.expect("start luaClient");
    }
    (handle, mgr, shutdown)
}

/// 投一条写命令并等回执（5s 内必须回来，否则用例红——不能靠 504 掩盖）。
async fn write_and_await(mgr: &InstanceManager, inst: &str, data: &str) -> Result<(), String> {
    send_and_await(mgr, inst, "write", data).await
}

/// 投任意 cmd 并等回执（非 write 命令也必须回流 Err，不得静默）。
async fn send_and_await(
    mgr: &InstanceManager,
    inst: &str,
    cmd: &str,
    data: &str,
) -> Result<(), String> {
    let request_id = format!("{inst}-wa-{}", REQ_SEQ.fetch_add(1, Ordering::Relaxed));
    let rx = mgr.begin_write_ack(&request_id);
    let sent = mgr.send_ctl(
        inst,
        CtlMessage {
            instance: InstId::new(inst),
            devid: String::new(),
            cmd: cmd.into(),
            data: data.into(),
            request_id: Some(request_id),
        },
    );
    assert!(sent, "实例 {inst} 应在运行");
    tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .expect("写回执 5s 内必须到达")
        .expect("回执槽未被取消")
}

#[tokio::test]
async fn on_write_success_acks_ok_and_failures_carry_reason() {
    let scripts = std::env::temp_dir().join(format!("lua-wa-{}", std::process::id()));
    let wa = scripts.join("wa");
    let noop = scripts.join("wa_noop");
    std::fs::create_dir_all(&wa).expect("mkdir wa");
    std::fs::create_dir_all(&noop).expect("mkdir noop");
    std::fs::write(
        wa.join("main.lua"),
        r#"
function on_write(cmd)
  if cmd.value > 100 then error("value too large") end
end
"#,
    )
    .expect("write wa");
    // 无 on_write：写命令必须报错，不能静默「成功」。
    std::fs::write(noop.join("main.lua"), "function collect() return {} end\n")
        .expect("write noop");

    let (handle, mgr, shutdown) = setup("lua-wa", &scripts).await;
    // 装配是异步的：等两个实例都声明回执能力。
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !(mgr.write_ack_supported("lua-wa") && mgr.write_ack_supported("lua-wa_noop")) {
        assert!(
            std::time::Instant::now() < deadline,
            "10s 内两个 luaClient 都应声明写回执"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // ① 脚本接受 → Ok
    write_and_await(&mgr, "lua-wa", r#"{"value": 1}"#)
        .await
        .expect("on_write 正常返回应 ack Ok");

    // ② 脚本 error() → Err 且带脚本给出的原因
    let err = write_and_await(&mgr, "lua-wa", r#"{"value": 200}"#)
        .await
        .expect_err("on_write error() 必须 ack Err");
    assert!(
        err.contains("value too large"),
        "回执应带脚本错误原因，得到：{err}"
    );

    // ③ 坏 JSON 载荷 → Err（命令根本没进脚本）
    let err = write_and_await(&mgr, "lua-wa", "not json")
        .await
        .expect_err("坏 JSON 必须 ack Err");
    assert!(
        err.contains("JSON"),
        "回执应指出 JSON 解析失败，得到：{err}"
    );

    // ④ 未定义 on_write → Err（本实例不支持写，不能回成功）
    let err = write_and_await(&mgr, "lua-wa_noop", r#"{"value": 1}"#)
        .await
        .expect_err("无 on_write 的脚本必须 ack Err");
    assert!(
        err.contains("未定义 on_write"),
        "回执应说明脚本不支持写，得到：{err}"
    );

    // ⑤ 非 write 命令：必须回流 Err（不得静默吞掉让 REST 干等 504）。
    let err = send_and_await(&mgr, "lua-wa", "foobar", "{}")
        .await
        .expect_err("未知 cmd 必须 ack Err");
    assert!(
        err.contains("不支持命令"),
        "回执应说明命令不支持，得到：{err}"
    );

    shutdown.cancel();
    mgr.stop_all().await;
    common::stop_lux(handle).await;
    let _ = std::fs::remove_dir_all(&scripts);
}
