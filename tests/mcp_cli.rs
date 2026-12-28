//! MCP 子命令与兼容薄壳的进程级冒烟测试。
//!
//! 只验证入口接线（clap 子命令存在、薄壳二进制随包构建），工具语义由
//! `tests/mcp_protocol.rs` 的 rmcp 握手覆盖。

#![cfg(feature = "mcp")]

/// `rs-iot mcp --help` 必须退出 0：证明 `mcp` 子命令已注册。
#[test]
fn rs_iot_binary_exposes_mcp_subcommand() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rs-iot"))
        .args(["mcp", "--help"])
        .output()
        .expect("spawn rs-iot");
    assert!(
        out.status.success(),
        "mcp --help must exit 0; status={:?} stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 兼容薄壳 `rsiot-mcp` 真实 spawn + stdio 握手：必须暴露 25 个工具。
///
/// 后端基址故意设为不可达——本测试只验证进程入口与协议层，不触达核心。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rsiot_mcp_shim_serves_stdio_protocol() {
    use rmcp::ServiceExt;

    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_rsiot-mcp"));
    cmd.env("RSIOT_BASE", "http://127.0.0.1:9");
    let transport = rmcp::transport::TokioChildProcess::new(cmd).expect("spawn rsiot-mcp shim");
    let client = ().serve(transport).await.expect("MCP handshake via shim");
    let tools = client.peer().list_tools(None).await.expect("list_tools");
    assert_eq!(
        tools.tools.len(),
        rs_iot::mcp::server::TOOL_RISKS.len(),
        "shim must expose every registered tool"
    );
    let _ = client.cancel().await;
}
