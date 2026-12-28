//! MCP（Model Context Protocol）server：把 MCP 工具调用翻译成 rs-iot REST。
//!
//! 2026-12-28 由独立 crate `rsiot-mcp` 并入主 crate（A 阶段，产品形态规划 §4.1）：
//! - 主形态：`rs-iot mcp` 子命令以 stdio 运行（reasonix `[[plugins]]` spawn）；
//! - 兼容：`rsiot-mcp` 薄壳二进制调用同一入口，既有部署配置零改动。
//!
//! 工具实现是**薄翻译层**：`backend` 用 reqwest 调主进程 loopback REST（预签发 JWT），
//! `server` + `tools_*` 按族声明工具与 risk 三档。本模块**不依赖** `crate::api` 或任何核心内部
//! 模块——B 阶段（进程内 Streamable HTTP 端点）复用同一套工具实现。
//!
//! 环境变量（reasonix 的 `[[plugins]].env` 注入）：
//! - `RSIOT_BASE`：rs-iot 主进程基址，缺省 `http://127.0.0.1:8790`。
//! - `RSIOT_JWT`：预签发 JWT（`Authorization: Bearer`；会过期，适合短期会话）。
//! - `RSIOT_ACCESS_KEY`：lux accesskey（`X-Access-Key`；长期有效，远程 Agent 推荐）。
//! - `RSIOT_MCP_CONNECT_TIMEOUT_SECS`：连接超时秒数（默认 2；跨公网可调大）。
//! - `RSIOT_MCP_TIMEOUT_SECS`：总请求超时秒数（默认 30；历史/大响应可调大）。
//! - `RSIOT_MCP_DENY_CRITICAL_WRITES`：`1|true|yes|on` 时硬拦 CriticalWrite。
#![expect(missing_docs, missing_debug_implementations)]

pub mod backend;
pub mod server;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod tools_hmi;
pub(crate) mod tools_lua;
pub(crate) mod tools_ops;

pub use backend::{BackendError, RsiotBackend, WebBackend};
pub use server::{RiskPolicy, RsiotMcpServer};

/// 以 stdio 传输运行 MCP server，直到对端关闭。
///
/// 主二进制 `rs-iot mcp` 与兼容薄壳 `rsiot-mcp` 共用本入口；配置全部来自
/// 环境变量（见模块文档），与并入前的独立二进制行为一致。
pub async fn run_stdio() -> anyhow::Result<()> {
    use std::sync::Arc;

    use rmcp::ServiceExt;

    let base = std::env::var("RSIOT_BASE").unwrap_or_else(|_| "http://127.0.0.1:8790".into());
    let jwt = std::env::var("RSIOT_JWT").unwrap_or_default();
    let access_key = std::env::var("RSIOT_ACCESS_KEY").unwrap_or_default();
    let connect_secs = env_u64(
        "RSIOT_MCP_CONNECT_TIMEOUT_SECS",
        backend::DEFAULT_CONNECT_TIMEOUT_SECS,
    );
    let request_secs = env_u64(
        "RSIOT_MCP_TIMEOUT_SECS",
        backend::DEFAULT_REQUEST_TIMEOUT_SECS,
    );
    let backend = Arc::new(WebBackend::new_with_options(
        base,
        jwt,
        access_key,
        connect_secs,
        request_secs,
    )?);
    let service = RsiotMcpServer::new(backend, RiskPolicy::from_env())
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}

/// 读取正整数环境变量；缺失/非法/0 时回退默认值。
fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}
