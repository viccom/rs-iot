//! `rsiot-mcp` 兼容薄壳：等价于 `rs-iot mcp`。
//!
//! 保留旧二进制名，使既有 reasonix `[[plugins]]` 配置
//! （`command = "<运行目录>/rsiot-mcp"`）零改动；新部署建议直接用
//! `rs-iot` + `args = ["mcp"]`。

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    rs_iot::mcp::run_stdio().await
}
