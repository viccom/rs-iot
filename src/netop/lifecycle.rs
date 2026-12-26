//! mole 开 / 关编排（RPX P1 R1.3 + T3 managed / auto_start）。
//!
//! - **enable** = 门禁 →（managed 且未发现外部 client）拉起 client 并等待节点注册 →
//!   找本机节点 → 同名隧道存在则复用（幂等）否则 `POST /tunnels` → 读回。
//! - **disable** = 撤销本节点隧道（带 `node_id` 精确匹配）；404 时回退读持久化记录——
//!   隧道仍在持久层（节点离线，server 无离线删除通道）→ 409 拒绝谎报已删；若 client 由
//!   rs-iot 受管监督则一并停止（外部 / delegated 进程不停）。
//! - **restart_tunnel** = 重放隧道配置（`POST /api/v1/tunnels` upsert）：HTTP 隧道在
//!   mole client 侧不支持 `action=restart`，用重推配置让 server 重新下发 client 并刷新
//!   运行态；在线列表缺失时回退读持久化记录，节点离线且 server 拒绝离线 upsert → 409；
//!   不是重启 client 进程。
//! - **restart_client** = 仅 managed 且由 rs-iot 监督时重启受管 client。
//! - **auto_start** = 进程启动后按生效配置自动 enable（失败退避重试，shutdown 取消）。
//!
//! 隧道权威源在 server：每次动作后读回，不维护本地副本。mole server 的 hyphen 路由把
//! Host `<mapping>-<nodeId>` 拆成 tunnel name `mapping` 与 node ID `nodeId`。

use super::{client_rest, config, managed, server_api::ServerApi, subdomain, ProbeError};
use crate::config::{AppConfig, NetworkingConfig};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// 受管模式等待节点注册的上限。
const REGISTER_WAIT: Duration = Duration::from_secs(10);

/// auto_start 后台重试的取消信号（登记见 `docs/architecture.md` §四）：手动 `disable`
/// 或配置关闭时取消，避免退避重试把刚撤销的隧道又建回来。
static AUTO_START_CANCEL: OnceLock<StdMutex<Option<CancellationToken>>> = OnceLock::new();

fn auto_start_cancel_slot() -> &'static StdMutex<Option<CancellationToken>> {
    AUTO_START_CANCEL.get_or_init(|| StdMutex::new(None))
}

/// 取消尚未完成的 auto_start 退避重试（幂等）。
pub(crate) fn cancel_auto_start() {
    let token = auto_start_cancel_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(token) = token {
        token.cancel();
    }
}

/// enable 结果（读回的隧道投影 + 是否本次新建）。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct EnableReport {
    /// 隧道名（= mappingName）。
    pub name: String,
    /// 本次是否新建（false = 同名隧道已存在，幂等复用）。
    pub created: bool,
    /// server 返回的精确域名（None = 使用 hyphen 泛域名，无需显式 domain）。
    pub domain: Option<String>,
    /// 所属节点 id（= client_id / mole node ID）。
    pub node_id: String,
    /// 隧道运行态（原样）。
    pub state: Option<String>,
    /// 对外子域名前缀（`<mapping>-<nodeId>`）。
    pub host_prefix: String,
    /// 本客户端是否由 rs-iot 受管监督（false = delegated 或复用外部进程）。
    pub managed: bool,
}

/// disable 结果。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DisableReport {
    /// 本次删除的隧道名（空 = 本来就没有，幂等）。
    pub deleted: Vec<String>,
    /// 是否停止了 rs-iot 自己监督的 mole client。
    pub client_stopped: bool,
}

/// restart client 结果。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RestartReport {
    /// 重新注册后的节点 id。
    pub node_id: String,
    /// 受管进程状态。
    pub process: managed::ManagedStatus,
}

/// 编排错误：`Rejected` = 门禁 / 前置不满足（REST 409）；`Internal` = 本机 I/O 失败；
/// `Probe` = 上游探测 / 写入失败。
#[derive(Debug)]
pub(crate) enum LifecycleError {
    /// 业务拒绝（可行动文案，不含凭据）。
    Rejected(String),
    /// 受管进程 / 本机文件错误。
    Internal(String),
    /// 上游错误（映射 502 / 409 not_configured）。
    Probe(ProbeError),
}

impl std::fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(message) | Self::Internal(message) => f.write_str(message),
            Self::Probe(error) => f.write_str(&error.message()),
        }
    }
}

impl From<ProbeError> for LifecycleError {
    fn from(e: ProbeError) -> Self {
        Self::Probe(e)
    }
}

impl From<managed::ManagedError> for LifecycleError {
    fn from(e: managed::ManagedError) -> Self {
        match e {
            managed::ManagedError::Rejected(message) => Self::Rejected(message),
            managed::ManagedError::Internal(message) => Self::Internal(message),
        }
    }
}

/// 生效 client_id（= mole node ID）并校验格式。
fn require_client_id(cfg: &NetworkingConfig, hwid: &str) -> Result<String, LifecycleError> {
    let id = super::effective_client_id(cfg, hwid).ok_or_else(|| {
        LifecycleError::Rejected(
            "client_id 未配置：managed 须显式配置 mole 节点 ID（8 位小写字母数字且首字符字母）；delegated 须与外部 client 的 -id 一致"
                .into(),
        )
    })?;
    subdomain::node_id(&id).map_err(LifecycleError::Rejected)
}

/// 启用前置门禁：功能开、runtime 合法、server_url、server_token、https（loopback 例外）；
/// managed 额外要求 node_token、合法控制地址与 loopback 内置 REST。
pub(crate) fn gates(cfg: &NetworkingConfig) -> Result<(), LifecycleError> {
    if !cfg.enabled {
        return Err(LifecycleError::Rejected(
            "功能未启用（[networking].enabled=false）；先保存配置启用".into(),
        ));
    }
    if !matches!(cfg.runtime_mode.as_str(), "delegated" | "managed") {
        return Err(LifecycleError::Rejected(format!(
            "runtime_mode={:?} 非法（仅支持 delegated / managed）",
            cfg.runtime_mode
        )));
    }
    reject_weak_tokens(cfg)?;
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
            "缺少 server_token（mole server API JWT / 全局 AccessKey，经 PUT config 写入 db/secrets）"
                .into(),
        ));
    }
    if cfg.runtime_mode == "managed" {
        if cfg
            .node_token
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            return Err(LifecycleError::Rejected(
                "managed 模式缺少 node_token（mole client 节点接入令牌，经 PUT config 写入 db/secrets）"
                    .into(),
            ));
        }
        config::client_endpoint(cfg).map_err(LifecycleError::Rejected)?;
        config::builtin_http_addr(&cfg.client_rest).map_err(LifecycleError::Rejected)?;
    }
    require_tls(cfg)
}

/// 出站 TLS 门禁（loopback 开发例外）；所有会携带凭据的 server 写动作共用。
fn require_tls(cfg: &NetworkingConfig) -> Result<(), LifecycleError> {
    let url = cfg.server_url.as_deref().unwrap_or_default();
    if !config::is_https_or_loopback(url) {
        return Err(LifecycleError::Rejected(
            "安全门禁：server_url 非 https（公网启用必须 TLS；loopback 开发例外）".into(),
        ));
    }
    Ok(())
}

/// 弱凭据拒绝（RPX R2.1）：字面 token 命中公开弱值名单 / 过短时拒绝 enable。
///
/// mole server 的 access token 由服务端随机生成、JWT 由登录换取（SEC-05 已强制
/// 轮换默认 admin 口令），服务端弱口令面不在本端控制范围；本端能拦的是**配置
/// 面**——把演示值/占位串/短串写进 `server_token`/`node_token` 字面值的部署。
/// `secret:<ref>` 引用不检查（明文不经此处，值在 lux secrets，无法也不应在此读）。
const WEAK_TOKENS: &[&str] = &["admin", "password", "token", "secret", "test", "changeme"];

fn reject_weak_tokens(cfg: &NetworkingConfig) -> Result<(), LifecycleError> {
    for (field, value) in [
        ("server_token", &cfg.server_token),
        ("node_token", &cfg.node_token),
    ] {
        let Some(raw) = value else { continue };
        if raw.starts_with(crate::db::secrets::REF_PREFIX) {
            continue;
        }
        let t = raw.trim();
        if t.len() < 16 {
            return Err(LifecycleError::Rejected(format!(
                "安全门禁：{field} 过短（<16 字符，字面值应为长随机串或改用 secret:<ref>）"
            )));
        }
        if WEAK_TOKENS.iter().any(|w| t.eq_ignore_ascii_case(w)) {
            return Err(LifecycleError::Rejected(format!(
                "安全门禁：{field} 为公开弱值（演示/占位串不能用于真实启用）"
            )));
        }
    }
    Ok(())
}

async fn client_rest_reachable(addr: &str) -> bool {
    client_rest::probe(addr).await.is_ok()
}

/// 读持久化节点记录中的同名隧道：返回 `(隧道对象, 节点是否在线)`。
/// 用于在线列表缺失时的回退（client 离线 / 持久层与运行态分叉）；无记录 → None。
async fn persisted_tunnel(
    api: &ServerApi,
    client_id: &str,
    tunnel_name: &str,
) -> Result<Option<(Value, bool)>, LifecycleError> {
    let node = match api.persisted_node(client_id).await {
        Ok(Some(node)) => node,
        Ok(None) => return Ok(None),
        // 404 = 老版本 server 无该端点：退化为仅在线视图（保持原有语义）。
        Err(ProbeError::BadStatus(404, _)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(
        super::server_api::find_named_tunnel(&node.tunnels, tunnel_name)
            .map(|tunnel| (tunnel, node.online)),
    )
}

/// 等待受管 client 在 server 上注册出节点；超过上限返回可行动错误。
async fn wait_for_node(
    api: &ServerApi,
    client_id: &str,
    timeout: Duration,
) -> Result<String, LifecycleError> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let ids = api.my_node_ids(Some(client_id)).await?;
        if let Some(id) = ids.into_iter().next() {
            return Ok(id);
        }
        if tokio::time::Instant::now() >= deadline {
            let detail = managed::status()
                .await
                .and_then(|s| s.last_error.or(s.last_exit))
                .map(|reason| format!("；client 状态：{reason}"))
                .unwrap_or_default();
            return Err(LifecycleError::Rejected(format!(
                "mole client 未在 {} 秒内注册节点 {client_id}（检查 node_token、client_server 与控制网连通性）{detail}",
                timeout.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// 启用并建隧道（幂等：同名且同节点的隧道存在则复用并校验 target 一致）。
pub(crate) async fn enable(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    hwid: &str,
    data_dir: &Path,
) -> Result<EnableReport, LifecycleError> {
    gates(cfg)?;
    let client_id = require_client_id(cfg, hwid)?;
    let tunnel_name =
        subdomain::tunnel_name(&cfg.mapping_name).map_err(LifecycleError::Rejected)?;
    let host_prefix =
        subdomain::host_prefix(&cfg.mapping_name, &client_id).map_err(LifecycleError::Rejected)?;
    // 先解析 server API 凭据（本机操作，不出网）：token 缺失时不要先拉起受管进程。
    let api = ServerApi::connect(cfg, lux).await?;
    let mut managed_owned = false;
    if cfg.runtime_mode == "managed" {
        let supervising = managed::is_supervising().await;
        let external = !supervising && client_rest_reachable(&cfg.client_rest).await;
        if external {
            tracing::warn!(
                target: super::LOG_TARGET,
                "[audit] mole enable：检测到外部 mole client，跳过自管拉起（委托优先）"
            );
        } else {
            managed::ensure_running(cfg, lux, data_dir, hwid).await?;
            managed_owned = true;
        }
    }
    let node_id = if managed_owned {
        wait_for_node(&api, &client_id, REGISTER_WAIT).await?
    } else {
        let ids = api.my_node_ids(Some(&client_id)).await?;
        pick_node(&ids).ok_or_else(|| {
            LifecycleError::Rejected(format!(
                "server 上未找到节点 {client_id}；delegated 模式请先启动外部 mole client 并确认 -id 与 client_id 一致"
            ))
        })?
    };
    if let Some(existing) = api.find_tunnel(&tunnel_name, &node_id).await? {
        let ex_node = super::server_api::tunnel_node_id(&existing);
        let ex_target = existing.get("target").and_then(Value::as_str);
        let ex_type = existing.get("type").and_then(Value::as_str);
        if ex_node.as_deref().is_some_and(|n| n != node_id)
            || ex_target.is_some_and(|t| t != cfg.target)
            || ex_type.is_some_and(|t| t != "http")
        {
            return Err(LifecycleError::Rejected(format!(
                "同名隧道 {tunnel_name} 已存在但 node/target/type 与本机配置不一致（node={ex_node:?} target={ex_target:?} type={ex_type:?}）；请先在 server 侧处理"
            )));
        }
        // 已存在但被禁用（server 侧手动关过）→ 幂等重新启用，保留 domain/para 等既有字段。
        let existing = if existing.get("enabled").and_then(Value::as_bool) == Some(false) {
            let response = api
                .reapply_tunnel(&tunnel_name, &node_id, &cfg.target, &existing)
                .await?;
            warn_if_client_not_synced(&tunnel_name, "重新启用", &response);
            tracing::info!(
                target: super::LOG_TARGET,
                "[audit] mole enable：隧道 {tunnel_name}（节点 {node_id}）原为禁用，已重新启用"
            );
            api.find_tunnel(&tunnel_name, &node_id)
                .await?
                .unwrap_or(existing)
        } else {
            existing
        };
        tracing::info!(
            target: super::LOG_TARGET,
            "[audit] mole enable：隧道 {tunnel_name}（节点 {node_id}）已存在，幂等复用"
        );
        return Ok(report_from(
            &existing,
            false,
            &tunnel_name,
            &node_id,
            &host_prefix,
            managed_owned,
        ));
    }
    let created = api
        .create_tunnel(&tunnel_name, &node_id, &cfg.target)
        .await?;
    warn_if_client_not_synced(&tunnel_name, "创建", &created);
    let readback = api.find_tunnel(&tunnel_name, &node_id).await?;
    tracing::info!(
        target: super::LOG_TARGET,
        "[audit] mole enable：隧道 {tunnel_name} 已创建（node={node_id}，host={host_prefix}，managed={managed_owned}）"
    );
    Ok(match readback {
        Some(t) => report_from(
            &t,
            true,
            &tunnel_name,
            &node_id,
            &host_prefix,
            managed_owned,
        ),
        None => EnableReport {
            name: tunnel_name,
            created: true,
            domain: None,
            node_id,
            state: None,
            host_prefix,
            managed: managed_owned,
        },
    })
}

/// 停用并撤销本节点隧道（幂等）；若 client 由 rs-iot 受管监督则一并停止。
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
    let tunnel_name =
        subdomain::tunnel_name(&cfg.mapping_name).map_err(LifecycleError::Rejected)?;
    // 显式停用优先于启动期的自动启用重试。
    cancel_auto_start();
    let api = ServerApi::connect(cfg, lux).await?;
    let deleted = if api.delete_tunnel(&tunnel_name, &client_id).await? {
        vec![tunnel_name.clone()]
    } else {
        Vec::new()
    };
    let client_stopped = managed::stop_if_owned().await;
    if deleted.is_empty() {
        // 404 既可能是「本来就没有」（幂等），也可能是节点离线——在线 DELETE 只查在线节点。
        // 回退读持久化记录：隧道仍在持久层时不能谎报已撤销。
        if let Some((_, node_online)) = persisted_tunnel(&api, &client_id, &tunnel_name).await? {
            let reason = if node_online {
                "节点在线但在线隧道列表未包含它（持久层/运行态分叉，可能上次下发失败）"
            } else {
                "节点离线，server 当前未提供离线撤销持久化隧道的通道"
            };
            tracing::warn!(
                target: super::LOG_TARGET,
                "[audit] mole disable：隧道 {tunnel_name} 仍在 server 持久层（node_online={node_online}），撤销未完成；受管 client 停止={client_stopped}"
            );
            return Err(LifecycleError::Rejected(format!(
                "隧道 {tunnel_name}（节点 {client_id}）仍存在于 server 持久层，未能删除：{reason}；请待 client 上线后重试，或在 server 侧处理{}",
                if client_stopped {
                    "（本机受管 client 已停止）"
                } else {
                    ""
                }
            )));
        }
    }
    tracing::info!(
        target: super::LOG_TARGET,
        "[audit] mole disable：隧道 {tunnel_name} 撤销={} 受管 client 停止={client_stopped}",
        !deleted.is_empty()
    );
    Ok(DisableReport {
        deleted,
        client_stopped,
    })
}

/// 重启隧道 = 重放隧道配置。
///
/// mole client 的 `handleTunnelAction` 只实现 vpn-manager/ser2mq/ser2tcp/ser2udp，
/// HTTP 隧道走 server `action=restart` 会被拒绝（server 500 → 本端 502）。改为按本机
/// 生效配置 upsert 重放（保留既有 domain/para 等字段、`enabled=true`），由 server 重新
/// 持久化、推送 client 并刷新运行态。在线列表缺失时读持久化记录（client 离线）：
/// 仍尝试 upsert（server 若支持离线写则直接生效）；当前 server 对离线节点返回 404，
/// 映射为可行动的 409 而非 502。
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
    let tunnel_name =
        subdomain::tunnel_name(&cfg.mapping_name).map_err(LifecycleError::Rejected)?;
    let api = ServerApi::connect(cfg, lux).await?;
    let (existing, node_online) = match api.find_tunnel(&tunnel_name, &client_id).await? {
        Some(tunnel) => (tunnel, true),
        None => match persisted_tunnel(&api, &client_id, &tunnel_name).await? {
            Some((tunnel, online)) => (tunnel, online),
            None => {
                return Err(LifecycleError::Rejected(format!(
                    "无本机隧道 {tunnel_name}（节点 {client_id}）；先执行「启用并建隧道」"
                )))
            }
        },
    };
    let ex_type = existing.get("type").and_then(Value::as_str);
    if ex_type.is_some_and(|t| t != "http") {
        return Err(LifecycleError::Rejected(format!(
            "隧道 {tunnel_name} 类型为 {ex_type:?}（非本机管理的 http 隧道），拒绝重放"
        )));
    }
    let previous_target = existing.get("target").and_then(Value::as_str);
    let out = match api
        .reapply_tunnel(&tunnel_name, &client_id, &cfg.target, &existing)
        .await
    {
        Ok(out) => out,
        Err(ProbeError::BadStatus(404, _)) if !node_online => {
            return Err(LifecycleError::Rejected(format!(
                "隧道 {tunnel_name}（节点 {client_id}）存在于 server 持久层，但节点当前离线，无法重放配置；请待 client 上线后再试（或先执行「启用并建隧道」）"
            )));
        }
        Err(error) => return Err(error.into()),
    };
    warn_if_client_not_synced(&tunnel_name, "重放", &out);
    tracing::info!(
        target: super::LOG_TARGET,
        "[audit] mole restart_tunnel：重放隧道 {tunnel_name}（node={client_id}，target={} → {}）",
        previous_target.unwrap_or("<未知>"),
        cfg.target
    );
    Ok(out)
}

/// 重启受管 client（仅 managed 且由 rs-iot 监督；外部进程拒绝）。
pub(crate) async fn restart_client(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    hwid: &str,
    data_dir: &Path,
) -> Result<RestartReport, LifecycleError> {
    gates(cfg)?;
    if cfg.runtime_mode != "managed" {
        return Err(LifecycleError::Rejected(
            "delegated 模式由 warden/systemd 管理 mole client；rs-iot 不重启外部进程".into(),
        ));
    }
    let client_id = require_client_id(cfg, hwid)?;
    // 先解析 server API 凭据（本机操作，不出网）：token 缺失时不重启受管进程。
    let api = ServerApi::connect(cfg, lux).await?;
    if !managed::is_supervising().await && client_rest_reachable(&cfg.client_rest).await {
        return Err(LifecycleError::Rejected(
            "检测到外部 mole client（非 rs-iot 拉起），拒绝重启；请改用 delegated 或在宿主侧重启"
                .into(),
        ));
    }
    let process = managed::restart(cfg, lux, data_dir, hwid).await?;
    let node_id = wait_for_node(&api, &client_id, REGISTER_WAIT).await?;
    tracing::info!(
        target: super::LOG_TARGET,
        "[audit] mole restart_client：node={node_id} pid={:?}",
        process.pid
    );
    Ok(RestartReport { node_id, process })
}

/// 启动时自动启用（仅当生效配置 enabled && auto_start；失败退避重试，shutdown 取消）。
pub(crate) async fn spawn_auto_start(
    app: Arc<AppConfig>,
    hwid: &str,
    lux: lux::EmbeddedClient,
    shutdown: CancellationToken,
) -> Option<JoinHandle<()>> {
    let first = config::effective(&app.networking, &lux).await;
    if !first.enabled || !first.auto_start {
        return None;
    }
    let cancel = CancellationToken::new();
    *auto_start_cancel_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
    let hwid = hwid.to_string();
    Some(tokio::spawn(async move {
        let data_dir = std::path::PathBuf::from(&app.lux.data_dir);
        let mut delay = Duration::from_secs(5);
        loop {
            if shutdown.is_cancelled() || cancel.is_cancelled() {
                break;
            }
            let cfg = config::effective(&app.networking, &lux).await;
            if !cfg.enabled || !cfg.auto_start {
                break;
            }
            match enable(&cfg, &lux, &hwid, &data_dir).await {
                Ok(report) => {
                    if cancel.is_cancelled() {
                        // 自动启用进行中遇到手动停用：回滚本次结果，避免把刚撤销的隧道又建回来。
                        if let Err(error) = disable(&cfg, &lux, &hwid).await {
                            tracing::warn!(
                                target: super::LOG_TARGET,
                                "[auto_start] 手动停用竞态回滚失败：{error}"
                            );
                        }
                        break;
                    }
                    tracing::info!(
                        target: super::LOG_TARGET,
                        "[auto_start] mole 已启用：隧道 {}（host={}，managed={}）",
                        report.name,
                        report.host_prefix,
                        report.managed
                    );
                    break;
                }
                Err(error) => {
                    tracing::warn!(
                        target: super::LOG_TARGET,
                        "[auto_start] mole 自动启用失败（{} 秒后重试）：{error}",
                        delay.as_secs()
                    );
                }
            }
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(delay) => {}
            }
            delay = (delay * 2).min(Duration::from_secs(60));
        }
    }))
}

fn pick_node(ids: &std::collections::BTreeSet<String>) -> Option<String> {
    ids.iter().next().cloned()
}

/// server 返回 `client_synced=false`（隧道已落 server 但推送 client 失败）时记告警；
/// 不使 enable 失败（隧道配置已持久化，client 重连后仍会同步）。
fn warn_if_client_not_synced(tunnel_name: &str, action: &str, response: &Value) {
    if response.get("client_synced").and_then(Value::as_bool) != Some(false) {
        return;
    }
    let warning = response
        .get("warning")
        .and_then(Value::as_str)
        .unwrap_or("未知原因");
    tracing::warn!(
        target: super::LOG_TARGET,
        "[audit] mole enable：{action}隧道 {tunnel_name} 已写入 server，但下发 client 失败：{}",
        warning.chars().take(200).collect::<String>()
    );
}

fn report_from(
    t: &Value,
    created: bool,
    tunnel_name: &str,
    node_id: &str,
    host_prefix: &str,
    managed: bool,
) -> EnableReport {
    EnableReport {
        name: super::server_api::tunnel_name(t)
            .unwrap_or(tunnel_name)
            .to_string(),
        created,
        domain: t.get("domain").and_then(Value::as_str).map(str::to_string),
        node_id: super::server_api::tunnel_node_id(t).unwrap_or_else(|| node_id.to_string()),
        state: t
            .get("status")
            .or_else(|| t.get("state"))
            .and_then(Value::as_str)
            .map(str::to_string),
        host_prefix: host_prefix.to_string(),
        managed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(server_token: Option<&str>) -> NetworkingConfig {
        NetworkingConfig {
            enabled: true,
            server_url: Some("https://mole.example".into()),
            server_token: server_token.map(str::to_string),
            ..Default::default()
        }
    }

    /// R2.1 弱凭据拒绝：字面短串/公开弱值拒；secret: ref 与长随机串过。
    #[test]
    fn gates_reject_weak_literal_tokens() {
        // 长随机串 → 通过门禁（走到 require_tls 后续/managed 分支均过）。
        assert!(gates(&cfg_with(Some("a1b2c3d4e5f6g7h8i9j0k1l2"))).is_ok());
        // secret: ref → 本端不检查明文（门禁过，值解析在 ServerApi）。
        assert!(gates(&cfg_with(Some("secret:mole_server_token"))).is_ok());
        // 短字面串 → 拒。
        let err = gates(&cfg_with(Some("short"))).unwrap_err().to_string();
        assert!(err.contains("过短"), "{err}");
        // 公开弱值（大小写不敏感）→ 拒（<16 字符命中长度闸，语义同为拒绝）。
        for weak in ["admin", "Password", "CHANGEME", "test"] {
            let err = gates(&cfg_with(Some(weak))).unwrap_err().to_string();
            assert!(err.contains("过短"), "{weak}: {err}");
        }
        // 弱值名单为防御性（名单值均 <16 字符，实际由长度闸拦截；若未来放宽
        // 长度下限，名单兜底）——精确匹配语义：长串含弱词不误拦。
        assert!(gates(&cfg_with(Some("mole-admin-prod-token-0001"))).is_ok());
        // 弱值带前后空白同样拒（trim 后进长度/名单闸）。
        let err = gates(&cfg_with(Some("  changeme  ")))
            .unwrap_err()
            .to_string();
        assert!(err.contains("过短"), "{err}");
        // node_token 同规则（managed 前置）。
        let mut cfg = cfg_with(Some("a1b2c3d4e5f6g7h8i9j0k1l2"));
        cfg.runtime_mode = "managed".into();
        cfg.node_token = Some("short".into());
        let err = gates(&cfg).unwrap_err().to_string();
        assert!(err.contains("node_token") && err.contains("过短"), "{err}");
    }
}
