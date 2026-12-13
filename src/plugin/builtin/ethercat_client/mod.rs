//! EtherCAT 主站南向采集插件（`ethercatClient`）。
//!
//! 设计依据：`docs/designs/2026-12-13-ethercat-integration-design.md`。
//! 协议栈复用 `ethercrab`（纯 Rust，进程内直用），端对端对端 = KickCAT 从站仿真
//! （Lane B 无 root relay）。本模块按 T0→T9 增量落地：
//!
//! - T0：feature 门 + 注册面 + 迁移登记（本文件当前范围）
//! - T1：Lane B relay 传输 spike
//! - T2：配置解析 + 六道校验闸 + 点表地址解析
//! - T3–T7：位级 PDI 映射 / 读路径 / 写路径 / SDO / 生命周期
//!
//! 非 Linux 平台不引入 `ethercrab`（见 `Cargo.toml` target 段），插件不注册，
//! `find_source` 优雅降级为 `source plugin not found`。

/// Lane B relay 传输（T1）。只在 Linux 编译：依赖 `AF_UNIX`/`SOCK_SEQPACKET` 与
/// `ethercrab`（其 raw socket 传输本身即 Linux 语义，见设计 §3.1）。
#[cfg(target_os = "linux")]
pub mod transport;

/// 点表地址语法与校验闸（T2）。
#[cfg(target_os = "linux")]
pub mod address;

/// 实例配置解析与边界校验（T2）。
#[cfg(target_os = "linux")]
pub mod config;

/// 位级 PDI 映射（T3，缺口 G1）。
#[cfg(target_os = "linux")]
pub mod pdi;

/// T1 硬门禁 spike（仅测试）。
#[cfg(all(test, target_os = "linux"))]
mod spike;

/// SDO 邮箱下载补丁（T6，缺口 G2）。
#[cfg(target_os = "linux")]
mod mailbox;

/// 位级映射表（T3/T4，缺口 G1 + G3）。
#[cfg(target_os = "linux")]
pub mod mapping;

/// 错误分类（缺口 G5）：链路类 vs 业务类，决定「重连」还是「只拒这一次」。
#[cfg(target_os = "linux")]
pub mod error;

/// 点表装配（T4）。
#[cfg(target_os = "linux")]
pub mod plan;

/// 点表装配（T4）：展开点表 → 每设备点位 + 写索引 + 拒绝清单。
#[cfg(target_os = "linux")]
pub mod client;
