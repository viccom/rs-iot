//! mole client 受管子进程监督（RPX T3「委托优先、自管兜底」）。
//!
//! - `runtime_mode=delegated` 时本模块不启动任何进程；
//! - `runtime_mode=managed` 时由 `ensure_running` 生成 0600 的 client JSON（节点令牌只在
//!   文件与子进程内，不进 argv/日志），拉起 `moleagent-client -config <path>`，监视退出并按
//!   1→30s 退避重启；配置指纹变化时先停旧进程再拉起新配置；
//! - 进程状态通过 [`status`] 暴露给集成探测/面板；rs-iot 停机调用 [`shutdown_all`] 收尾。
//!
//! 无 `lua-http` 时进程拉起能力不可用（需 reqwest 探测与 server 写路径配合），
//! `NetopState.managed` 恒 None。

#[cfg(feature = "lua-http")]
mod imp;
#[cfg(feature = "lua-http")]
pub use imp::*;

/// 受管进程状态（无 `lua-http` 构建的占位别名；正常构建见 `imp::ManagedStatus`）。
#[cfg(not(feature = "lua-http"))]
pub type ManagedStatus = serde_json::Value;
