//! mole 开 / 关编排（RPX P1 R1.3；T1 写路径走 server REST，T3 委托优先）。
//!
//! - **enable** = 门禁 → 找本机节点 → 同名隧道存在则复用（幂等）否则 `POST /tunnels` → 读回。
//! - **disable** = 撤销同名隧道（404 视为已撤销，幂等）；不删节点、不停进程。
//! - **restart_tunnel** = server 侧 `action=restart`（重启的是隧道，不是 client 进程）。
//!
//! T3「委托优先」：rs-iot 不拉起 / 不重启 mole client 进程（warden/systemd 已管）；
//! 「自管兜底」需 mole client 的启动契约（二进制 / 参数 / 凭据注入），**尚未落地**——
//! `runtime_mode` 目前只接受 `delegated`，client 未注册到 server 时 enable 以可行动错误拒绝。
//! 隧道权威源在 server：每次动作后读回，不维护本地副本。

use super::{config, server_api::ServerApi, subdomain, ProbeError};
use crate::config::NetworkingConfig;
use serde::Serialize;
use serde_json::Value;

/// enable 结果（读回的隧道投影 + 是否本次新建）。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct EnableReport {
    /// 隧道名（= 子域名前缀）。
    pub name: String,
    /// 本次是否新建（false = 同名隧道已存在，幂等复用）。
    pub created: bool,
    /// server 派生域名（权威；None = server 未回）。
    pub domain: Option<String>,
    /// 所属节点 id。
    pub node_id: String,
    /// 隧道运行态（原样）。
    pub state: Option<String>,
    /// 规范化子域名前缀（`<mapping>-<clientId>`）。
    pub host_prefix: String,
}

/// disable 结果。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DisableReport {
    /// 本次删除的隧道名（空 = 本来就没有，幂等）。
    pub deleted: Vec<String>,
}

/// 编排错误：`Rejected` = 门禁 / 前置不满足（REST 409）；`Probe` = 上游探测/写入失败。
#[derive(Debug)]
pub(crate) enum LifecycleError {
    /// 业务拒绝（可行动文案，不含凭据）。
    Rejected(String),
    /// 上游错误（映射 502 / 409 not_configured）。
    Probe(ProbeError),
}

impl From<ProbeError> for LifecycleError {
    fn from(e: ProbeError) -> Self {
        Self::Probe(e)
    }
}

/// 生效 client_id（无 → 拒绝：无法定位节点 / 派生前缀）。
fn require_client_id(cfg: &NetworkingConfig, hwid: &str) -> Result<String, LifecycleError> {
    super::effective_client_id(cfg, hwid).ok_or_else(|| {
        LifecycleError::Rejected("client_id 无法确定（配置 client_id 或 hwid 均为空）".into())
    })
}

/// 启用前置门禁：功能开、runtime=delegated、server_url、token、https（loopback 开发例外）。
fn gates(cfg: &NetworkingConfig) -> Result<(), LifecycleError> {
    if !cfg.enabled {
        return Err(LifecycleError::Rejected(
            "功能未启用（[networking].enabled=false）；先保存配置启用".into(),
        ));
    }
    if cfg.runtime_mode != "delegated" {
        return Err(LifecycleError::Rejected(format!(
            "runtime_mode={:?} 尚不支持（当前仅 delegated；managed 进程监督随 RPX 后续期）",
            cfg.runtime_mode
        )));
    }
    if cfg
        .server_url
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(LifecycleError::Rejected("缺少 server_url".into()));
    }
    if cfg
        .server_token
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(LifecycleError::Rejected(
            "缺少 server_token（PUT config 写入，走 db/secrets）".into(),
        ));
    }
    require_tls(cfg)
}

/// 出站 TLS 门禁（loopback 开发例外）；所有会携带 Bearer 的 server 写动作共用。
fn require_tls(cfg: &NetworkingConfig) -> Result<(), LifecycleError> {
    let url = cfg.server_url.as_deref().unwrap_or_default();
    if !config::is_https_or_loopback(url) {
        return Err(LifecycleError::Rejected(
            "安全门禁：server_url 非 https（公网启用必须 TLS；loopback 开发例外）".into(),
        ));
    }
    Ok(())
}

/// 启用并建隧道（幂等：同名隧道存在则复用并校验 node/target 一致）。
pub(crate) async fn enable(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    hwid: &str,
) -> Result<EnableReport, LifecycleError> {
    gates(cfg)?;
    let client_id = require_client_id(cfg, hwid)?;
    let host_prefix =
        subdomain::host_prefix(&cfg.mapping_name, &client_id).map_err(LifecycleError::Rejected)?;
    let api = ServerApi::connect(cfg, lux).await?;
    let node_ids = api.my_node_ids(Some(&client_id)).await?;
    let Some(node_id) = pick_node(&node_ids) else {
        return Err(LifecycleError::Rejected(format!(
            "server 上未找到 client_id={client_id:?} 的节点；delegated 模式请先启动 mole client 完成注册"
        )));
    };
    if let Some(existing) = api.find_tunnel(&host_prefix).await? {
        let ex_node = existing
            .get("node_id")
            .or_else(|| existing.get("nodeId"))
            .and_then(Value::as_str);
        let ex_target = existing.get("target").and_then(Value::as_str);
        if ex_node.is_some_and(|n| n != node_id) || ex_target.is_some_and(|t| t != cfg.target) {
            return Err(LifecycleError::Rejected(format!(
                "同名隧道 {host_prefix} 已存在但 node/target 与本机配置不一致（node={ex_node:?} target={ex_target:?}）；请先在 server 侧处理"
            )));
        }
        tracing::info!(target: super::LOG_TARGET, "[audit] mole enable：隧道 {host_prefix} 已存在，幂等复用");
        return Ok(report_from(&existing, false, &node_id, &host_prefix));
    }
    api.create_tunnel(&host_prefix, &node_id, &cfg.target)
        .await?;
    // 读回为权威（POST 响应形状不依赖）；读不到时以请求参数构造最小报告。
    let readback = api.find_tunnel(&host_prefix).await?;
    tracing::info!(target: super::LOG_TARGET, "[audit] mole enable：隧道 {host_prefix} 已创建（node={node_id}）");
    Ok(match readback {
        Some(t) => report_from(&t, true, &node_id, &host_prefix),
        None => EnableReport {
            name: host_prefix.clone(),
            created: true,
            domain: None,
            node_id,
            state: None,
            host_prefix,
        },
    })
}

/// 停用并撤销隧道（幂等）。
pub(crate) async fn disable(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    hwid: &str,
) -> Result<DisableReport, LifecycleError> {
    if cfg
        .server_url
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(LifecycleError::Rejected("缺少 server_url".into()));
    }
    require_tls(cfg)?;
    let client_id = require_client_id(cfg, hwid)?;
    let host_prefix =
        subdomain::host_prefix(&cfg.mapping_name, &client_id).map_err(LifecycleError::Rejected)?;
    let api = ServerApi::connect(cfg, lux).await?;
    let deleted = if api.delete_tunnel(&host_prefix).await? {
        vec![host_prefix.clone()]
    } else {
        Vec::new()
    };
    tracing::info!(target: super::LOG_TARGET, "[audit] mole disable：隧道 {host_prefix} 撤销={}", !deleted.is_empty());
    Ok(DisableReport { deleted })
}

/// 重启隧道（server 侧 action=restart）。
pub(crate) async fn restart_tunnel(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    hwid: &str,
) -> Result<Value, LifecycleError> {
    if cfg
        .server_url
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(LifecycleError::Rejected("缺少 server_url".into()));
    }
    require_tls(cfg)?;
    let client_id = require_client_id(cfg, hwid)?;
    let host_prefix =
        subdomain::host_prefix(&cfg.mapping_name, &client_id).map_err(LifecycleError::Rejected)?;
    let api = ServerApi::connect(cfg, lux).await?;
    if api.find_tunnel(&host_prefix).await?.is_none() {
        return Err(LifecycleError::Rejected(format!(
            "无本机隧道 {host_prefix}；先执行「启用并建隧道」"
        )));
    }
    let out = api.tunnel_action(&host_prefix, "restart").await?;
    tracing::info!(target: super::LOG_TARGET, "[audit] mole restart_tunnel：{host_prefix}");
    Ok(out)
}

fn pick_node(ids: &std::collections::BTreeSet<String>) -> Option<String> {
    ids.iter().next().cloned()
}

fn report_from(t: &Value, created: bool, node_id: &str, host_prefix: &str) -> EnableReport {
    EnableReport {
        name: super::server_api::tunnel_name(t)
            .unwrap_or(host_prefix)
            .to_string(),
        created,
        domain: t.get("domain").and_then(Value::as_str).map(str::to_string),
        node_id: t
            .get("node_id")
            .or_else(|| t.get("nodeId"))
            .and_then(Value::as_str)
            .unwrap_or(node_id)
            .to_string(),
        state: t
            .get("status")
            .or_else(|| t.get("state"))
            .and_then(Value::as_str)
            .map(str::to_string),
        host_prefix: host_prefix.to_string(),
    }
}
