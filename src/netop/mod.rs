//! mole 反代编排域（RPX P0 只读 + P1 写路径 + T3 受管进程/auto_start；默认关、无配置零变化）。
//!
//! 与 `plugin/`（数据面 Source/Sink）平级但**不是数据面**：本域只做控制面编排
//! ——`client_rest`（client 内置 REST，本机无鉴权，回读 + 自更新透传）、`server_api`
//! （server REST，Bearer token；隧道权威源，读 + 写）、`config`（运行时覆盖层 + secrets）、
//! `subdomain`（`<mapping>-<nodeId>` 前缀）、`lifecycle`（enable/disable/restart_tunnel/
//! restart_client/auto_start）、`managed`（T3 受管 mole client 子进程监督）。委托优先：
//! delegated 模式不 spawn；managed 模式仅在未发现外部 client 时拉起并监督。不维护隧道本地副本。
//!
//! 依赖方向：`netop → config/db(secrets)`；`api` 经 `integration`/`routes_*` 调本域
//! 公开面，本域绝不反向依赖 api（分层门禁 `scripts/check_layers.py`）。
//! 出站 HTTP 复用 `lua-http` 已引入的 reqwest——无该 feature 时探针返回
//! `Unavailable`（注册表/配置面仍可用），零新增依赖。

#[cfg(feature = "lua-http")]
pub(crate) mod client_rest;
pub(crate) mod config;
#[cfg(feature = "lua-http")]
pub(crate) mod lifecycle;
pub mod managed;
#[cfg(feature = "lua-http")]
pub(crate) mod server_api;
pub(crate) mod subdomain;

use crate::config::NetworkingConfig;
use serde::Serialize;
use serde_json::Value;

/// 集成日志 target（与 `integration::mole-reverse-proxy` 的 manifest `logs.filter` 一致）。
pub const LOG_TARGET: &str = "integration:mole-reverse-proxy";

/// 集成写路径（`PUT config` / `actions` / `auto_start`）进程内串行锁。
///
/// 覆盖层写是「读-改-写」，动作与 auto_start 可能交错；统一串行化避免丢更新与
/// 「刚 disable 又被 enable 建回」。放在 netop（低层）供 `api::routes_integration`
/// 与 `netop::lifecycle` 共用；纯锁无运行态，测试间无需复位（登记见
/// `docs/architecture.md` §四）。
pub(crate) async fn mutation_guard() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

/// 上游响应体上限（探针/动作回读都是小 JSON；防异常上游把内存打爆）。
#[cfg(feature = "lua-http")]
pub(crate) const MAX_UPSTREAM_BODY: usize = 1024 * 1024;

/// 分块读取上游响应体并施加字节上限（`reqwest` 未启用 `stream` feature，
/// 用 `chunk()` 循环；超限即报错，不把整段读进内存再判断）。
#[cfg(feature = "lua-http")]
pub(crate) async fn read_body_limited(
    mut resp: reqwest::Response,
    max: usize,
) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        let chunk = resp.chunk().await.map_err(|e| format!("读响应体: {e}"))?;
        let Some(chunk) = chunk else { break };
        if body.len() + chunk.len() > max {
            return Err(format!("响应体超过 {max} 字节上限"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// 单探针状态（前端徽标映射见前端设计标准 §6.5.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeState {
    /// 探测成功。
    Ok,
    /// 目标不可达 / 超时 / 非 2xx。
    Offline,
    /// 401/403 或凭据缺失。
    AuthFailed,
    /// 配置缺失（无 server_url / token 未写入）。
    NotConfigured,
    /// `[networking].enabled=false`，未探测。
    Disabled,
    /// 编译期缺少出站能力（无 `lua-http`）。
    Unavailable,
}

/// 单探针报告（REST 直出；`detail` 为上游原始 JSON 的有界子集）。
#[derive(Debug, Clone, Serialize)]
pub struct ProbeReport {
    /// 探针 id（`client` / `server`）。
    pub id: &'static str,
    /// 探测状态。
    pub state: ProbeState,
    /// 一行可读摘要（脱敏：绝不含 token）。
    pub summary: String,
    /// 版本（client `/api/version`；server 探针为 None）。
    pub version: Option<String>,
    /// 上游原始响应（调试/面板用；不含凭据）。
    pub detail: Value,
}

/// 隧道摘要（server `/api/v1/tunnels` 只读投影）。
#[derive(Debug, Clone, Serialize)]
pub struct TunnelSummary {
    /// 隧道名。
    pub name: String,
    /// 派生域名（server 侧返回）。
    pub domain: Option<String>,
    /// 运行态（running/stopped/…，原样）。
    pub state: Option<String>,
    /// 是否启用。
    pub enabled: Option<bool>,
    /// 所属节点 id。
    pub node_id: Option<String>,
    /// 反代目标。
    pub target: Option<String>,
    /// 是否属于本机 client（无法判定时 None）。
    pub mine: Option<bool>,
}

/// netop 只读状态快照（`GET /api/v1/integrations/{id}` 与 `/view/tunnels` 的数据源）。
#[derive(Debug, Clone, Serialize)]
pub struct NetopState {
    /// `[networking].enabled`。
    pub enabled: bool,
    /// server_url 已配置。
    pub configured: bool,
    /// 聚合状态：`disabled` / `not_configured` / `running` / `degraded` / `offline` /
    /// `auth_failed` / `unavailable`。
    pub state: String,
    /// `delegated`（warden/systemd 已管）或 `managed`（rs-iot 受管子进程）。
    pub runtime_mode: String,
    /// 生效 client_id（显式配置或 hwid 回退）。
    pub client_id: Option<String>,
    /// mappingName（子域名前缀）。
    pub mapping_name: String,
    /// 反代目标。
    pub target: String,
    /// client 内置 REST 探针。
    pub client: Option<ProbeReport>,
    /// server REST 探针。
    pub server: Option<ProbeReport>,
    /// client 版本。
    pub client_version: Option<String>,
    /// 隧道列表（只读）。
    pub tunnels: Vec<TunnelSummary>,
    /// 非阻断提示（如 token 走字面值、client_id 回退 hwid）。
    pub warnings: Vec<String>,
    /// 受管 mole client 进程状态：有监督任务在跑时总是给出；已停止时仅在
    /// managed 且 enabled 下保留最近一次状态（供展示退出原因）——delegated /
    /// disabled 且无受管进程时为 None，避免陈旧状态污染聚合；无 `lua-http` 恒 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed: Option<ManagedStatus>,
}

/// 受管进程状态别名（`lua-http` 缺席时为空占位，保持 `NetopState` 形状稳定）。
#[cfg(not(feature = "lua-http"))]
pub type ManagedStatus = serde_json::Value;
#[cfg(feature = "lua-http")]
pub use managed::ManagedStatus;

/// 探针错误（REST 层不暴露 500 裸错，映射为状态徽标）。
#[derive(Debug)]
#[cfg(feature = "lua-http")]
pub(crate) enum ProbeError {
    /// 不可达 / 超时。
    Offline(String),
    /// 401/403。
    AuthFailed(String),
    /// 凭据未配置（`secret:<ref>` 未写入）。
    NotConfigured(String),
    /// 非 2xx（含状态码）。
    BadStatus(u16, String),
    /// 响应体非法。
    Invalid(String),
}

#[cfg(feature = "lua-http")]
impl ProbeError {
    pub(crate) fn state(&self) -> ProbeState {
        match self {
            Self::Offline(_) => ProbeState::Offline,
            Self::AuthFailed(_) => ProbeState::AuthFailed,
            Self::NotConfigured(_) => ProbeState::NotConfigured,
            Self::BadStatus(_, _) | Self::Invalid(_) => ProbeState::Offline,
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::Offline(m) | Self::AuthFailed(m) | Self::NotConfigured(m) | Self::Invalid(m) => {
                m.clone()
            }
            Self::BadStatus(code, m) => format!("HTTP {code}: {m}"),
        }
    }
}

/// 采集只读快照。**未启用直接返回，不做任何网络请求**（默认关零变化）。
pub async fn snapshot(cfg: &NetworkingConfig, hwid: &str, lux: &lux::EmbeddedClient) -> NetopState {
    let client_id = effective_client_id(cfg, hwid);
    #[cfg(feature = "lua-http")]
    let managed = managed::status_for(cfg.enabled && cfg.runtime_mode == "managed").await;
    #[cfg(not(feature = "lua-http"))]
    let managed: Option<ManagedStatus> = None;
    if !cfg.enabled {
        return NetopState {
            enabled: false,
            configured: cfg
                .server_url
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
            state: "disabled".into(),
            runtime_mode: cfg.runtime_mode.clone(),
            client_id,
            mapping_name: cfg.mapping_name.clone(),
            target: cfg.target.clone(),
            client: Some(ProbeReport {
                id: "client",
                state: ProbeState::Disabled,
                summary: "未启用（[networking].enabled=false）".into(),
                version: None,
                detail: Value::Null,
            }),
            server: None,
            client_version: None,
            tunnels: Vec::new(),
            warnings: Vec::new(),
            managed,
        };
    }
    let configured = cfg
        .server_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if !configured {
        return NetopState {
            enabled: true,
            configured: false,
            state: "not_configured".into(),
            runtime_mode: cfg.runtime_mode.clone(),
            client_id,
            mapping_name: cfg.mapping_name.clone(),
            target: cfg.target.clone(),
            client: None,
            server: Some(ProbeReport {
                id: "server",
                state: ProbeState::NotConfigured,
                summary: "缺少 server_url（[networking].server_url）".into(),
                version: None,
                detail: Value::Null,
            }),
            client_version: None,
            tunnels: Vec::new(),
            warnings: Vec::new(),
            managed,
        };
    }
    probe_all(cfg, lux, client_id, managed).await
}

/// 生效 client_id（= mole node ID）：显式配置优先；缺省仅当 hwid 本身满足 8 位节点 ID
/// 规则时才回退（普通 `eiot`+8hex hwid 不满足，故 managed 应显式配置）。
pub fn effective_client_id(cfg: &NetworkingConfig, hwid: &str) -> Option<String> {
    let explicit = cfg
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if explicit.is_some() {
        return explicit;
    }
    subdomain::node_id(hwid).ok()
}

/// 把 `host:port` / `http(s)://host` 归一为带 scheme、无尾斜杠的基址。
#[cfg(feature = "lua-http")]
pub(crate) fn normalize_base(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

/// 聚合状态（纯函数便于单测）：disabled → not_configured → auth_failed →
/// degraded（受管进程退避/停止，或仅单侧可达）→ offline（双侧不可达）→ running。
pub fn aggregate_state(
    enabled: bool,
    configured: bool,
    client: Option<ProbeState>,
    server: Option<ProbeState>,
    managed: Option<ProbeState>,
) -> &'static str {
    if !enabled {
        return "disabled";
    }
    if !configured {
        return "not_configured";
    }
    if matches!(server, Some(ProbeState::AuthFailed)) {
        return "auth_failed";
    }
    if matches!(managed, Some(ProbeState::Offline | ProbeState::Unavailable)) {
        return "degraded";
    }
    let offline = |s: Option<ProbeState>| {
        matches!(
            s,
            Some(ProbeState::Offline | ProbeState::Unavailable | ProbeState::NotConfigured)
        )
    };
    if offline(client) && offline(server) {
        return "offline";
    }
    let ok = |s: Option<ProbeState>| matches!(s, Some(ProbeState::Ok) | None);
    if ok(client) && ok(server) {
        "running"
    } else {
        "degraded"
    }
}

/// 配置派生摘要（`sysstatus.netop` 用；**不做网络探测**，避免热路径出网）。
/// 按生效配置（文件 ⊕ lux 覆盖层）计算：一次进程内 HGET，不出网。
pub async fn config_summary(
    cfg: &NetworkingConfig,
    hwid: &str,
    lux: &lux::EmbeddedClient,
) -> Value {
    let cfg = config::effective(cfg, lux).await;
    config_summary_of(&cfg, hwid)
}

/// 纯配置摘要（已解析生效配置；便于复用）。
pub(crate) fn config_summary_of(cfg: &NetworkingConfig, hwid: &str) -> Value {
    let configured = cfg
        .server_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    serde_json::json!({
        "enabled": cfg.enabled,
        "configured": configured,
        // 热路径只报配置态；实时探针见 GET /api/v1/integrations/mole-reverse-proxy。
        "state": if !cfg.enabled { "disabled" } else if !configured { "not_configured" } else { "configured" },
        "runtime_mode": cfg.runtime_mode,
        "client_id": effective_client_id(cfg, hwid),
        "mapping_name": cfg.mapping_name,
        "target": cfg.target,
    })
}

#[cfg(feature = "lua-http")]
async fn probe_all(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    client_id: Option<String>,
    managed: Option<managed::ManagedStatus>,
) -> NetopState {
    let (client, server) = tokio::join!(
        client_rest::probe(&cfg.client_rest),
        server_api::probe(cfg, lux, client_id.as_deref())
    );
    let mut warnings = Vec::new();
    if cfg
        .server_token
        .as_deref()
        .is_some_and(|t| !t.starts_with(crate::db::secrets::REF_PREFIX))
    {
        warnings.push("server_token 为字面值（建议改用 secret:<ref>，避免明文落配置）".into());
    }
    if cfg
        .node_token
        .as_deref()
        .is_some_and(|t| !t.starts_with(crate::db::secrets::REF_PREFIX))
    {
        warnings.push("node_token 为字面值（建议改用 secret:<ref>，避免明文落配置）".into());
    }
    match cfg.client_id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => {
            if let Err(e) = subdomain::node_id(id) {
                warnings.push(format!("client_id 非合法 mole 节点 ID：{e}"));
            }
        }
        _ => warnings.push(
            "client_id 未配置（mole 节点 ID 须为 8 位小写字母数字且首字符字母；默认 hwid 不满足，managed 必须显式配置）"
                .into(),
        ),
    }
    let client_version = client.as_ref().ok().and_then(|c| c.report.version.clone());
    let tunnels = server
        .as_ref()
        .ok()
        .map(|s| s.tunnels.clone())
        .unwrap_or_default();
    let client_report = client
        .map(|p| p.report)
        .unwrap_or_else(|e| error_report("client", &e));
    let server_report = server
        .map(|p| p.report)
        .unwrap_or_else(|e| error_report("server", &e));
    let managed_probe_state = managed.as_ref().map(|p| {
        if p.running {
            ProbeState::Ok
        } else if p.supervising {
            ProbeState::Offline
        } else {
            ProbeState::Unavailable
        }
    });
    let state = aggregate_state(
        true,
        true,
        Some(client_report.state),
        Some(server_report.state),
        managed_probe_state,
    );
    // 失败落 debug：status 被前端周期轮询，info 会把日志环/SSE 刷满
    // （失败摘要已在探针报告里，卡片直接可见）；成功落 debug。
    if client_report.state != ProbeState::Ok {
        tracing::debug!(target: LOG_TARGET, "mole client 探针失败: {}", client_report.summary);
    }
    if server_report.state != ProbeState::Ok {
        tracing::debug!(target: LOG_TARGET, "mole server 探针失败: {}", server_report.summary);
    }
    if state == "running" {
        tracing::debug!(target: LOG_TARGET, "mole 探针正常: client={:?} tunnels={}", client_version, tunnels.len());
    }
    NetopState {
        enabled: true,
        configured: true,
        state: state.into(),
        runtime_mode: cfg.runtime_mode.clone(),
        client_id,
        mapping_name: cfg.mapping_name.clone(),
        target: cfg.target.clone(),
        client: Some(client_report),
        server: Some(server_report),
        client_version,
        tunnels,
        warnings,
        managed,
    }
}

/// 探针失败 → 报告（状态/文案来自 [`ProbeError`]，detail 为空）。
#[cfg(feature = "lua-http")]
fn error_report(id: &'static str, error: &ProbeError) -> ProbeReport {
    ProbeReport {
        id,
        state: error.state(),
        summary: error.message(),
        version: None,
        detail: Value::Null,
    }
}

#[cfg(not(feature = "lua-http"))]
async fn probe_all(
    _cfg: &NetworkingConfig,
    _lux: &lux::EmbeddedClient,
    client_id: Option<String>,
    managed: Option<managed::ManagedStatus>,
) -> NetopState {
    NetopState {
        enabled: true,
        configured: true,
        state: "unavailable".into(),
        runtime_mode: _cfg.runtime_mode.clone(),
        client_id,
        mapping_name: _cfg.mapping_name.clone(),
        target: _cfg.target.clone(),
        client: Some(ProbeReport {
            id: "client",
            state: ProbeState::Unavailable,
            summary: "编译未含 lua-http（reqwest），无法探测 mole client".into(),
            version: None,
            detail: Value::Null,
        }),
        server: Some(ProbeReport {
            id: "server",
            state: ProbeState::Unavailable,
            summary: "编译未含 lua-http（reqwest），无法探测 mole server".into(),
            version: None,
            detail: Value::Null,
        }),
        client_version: None,
        tunnels: Vec::new(),
        warnings: Vec::new(),
        managed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_id_explicit_overrides_hwid() {
        let mut cfg = NetworkingConfig::default();
        assert_eq!(
            effective_client_id(&cfg, "node0001").as_deref(),
            Some("node0001"),
            "hwid 本身为合法 8 位节点 ID 时可回退"
        );
        assert_eq!(
            effective_client_id(&cfg, "hw-1").as_deref(),
            None,
            "普通 hwid 不满足 mole 节点 ID 规则"
        );
        cfg.client_id = Some("node0002".into());
        assert_eq!(
            effective_client_id(&cfg, "node0001").as_deref(),
            Some("node0002")
        );
        cfg.client_id = Some("   ".into());
        assert_eq!(
            effective_client_id(&cfg, "node0001").as_deref(),
            Some("node0001"),
            "空白视为未配置"
        );
        assert_eq!(
            effective_client_id(&cfg, "").as_deref(),
            None,
            "hwid 也空 → None"
        );
    }

    #[test]
    fn aggregate_state_matrix() {
        use ProbeState::{AuthFailed, NotConfigured, Offline, Ok};
        assert_eq!(
            aggregate_state(false, true, Some(Ok), Some(Ok), None),
            "disabled"
        );
        assert_eq!(
            aggregate_state(true, false, Some(Ok), Some(Ok), None),
            "not_configured"
        );
        assert_eq!(
            aggregate_state(true, true, Some(Ok), Some(AuthFailed), None),
            "auth_failed"
        );
        assert_eq!(
            aggregate_state(true, true, Some(Offline), Some(Offline), None),
            "offline"
        );
        assert_eq!(
            aggregate_state(true, true, Some(Offline), Some(NotConfigured), None),
            "offline"
        );
        assert_eq!(
            aggregate_state(true, true, Some(Ok), Some(Offline), None),
            "degraded"
        );
        assert_eq!(
            aggregate_state(true, true, Some(Offline), Some(Ok), None),
            "degraded"
        );
        assert_eq!(
            aggregate_state(true, true, Some(Ok), Some(Ok), None),
            "running"
        );
        assert_eq!(
            aggregate_state(true, true, None, Some(Ok), None),
            "running",
            "单侧缺席按 ok 聚合"
        );
        assert_eq!(
            aggregate_state(true, true, Some(Ok), Some(Ok), Some(Offline)),
            "degraded",
            "受管进程退避中 → degraded"
        );
    }

    #[tokio::test]
    async fn disabled_snapshot_does_not_probe() {
        // client_rest 指向黑洞端口：若误探测会等到超时；disabled 必须瞬间返回。
        let cfg = NetworkingConfig {
            client_rest: "127.0.0.1:9".into(),
            server_url: Some("http://127.0.0.1:9".into()),
            ..Default::default()
        };
        let client = test_client("netop-disabled").await;
        let started = std::time::Instant::now();
        let state = snapshot(&cfg, "hw", &client).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(state.state, "disabled");
        assert_eq!(
            state.client.as_ref().map(|c| c.state),
            Some(ProbeState::Disabled)
        );
        assert!(state.tunnels.is_empty());
    }

    /// 唯一临时 lux（disabled 路径不触网，但签名需要 client）。
    async fn test_client(tag: &str) -> lux::EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("netop-{tag}-{}", std::process::id()))
                    .to_str()
                    .unwrap()
                    .to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("lux");
        let client = handle.client();
        std::mem::forget(handle);
        client
    }
}
