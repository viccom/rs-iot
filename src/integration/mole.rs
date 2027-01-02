//! mole 反代集成 provider（V2B-11 注册表的第一个实现；状态来自 `netop` 只读快照，
//! 写路径走 `netop::lifecycle`，配置走 `netop::config` 覆盖层 + `db/secrets`）。
//!
//! 通用注册表（`super`）只认 [`Provider`] trait：本文件承载 mole 专属的清单、状态映射、
//! 动作可用性、安全门禁与配置脱敏；vnt2 等后续集成另起 provider 文件，不改壳层。
//! 生效配置 = 文件 `[networking]` ⊕ lux 覆盖层（`PUT /config` 写入，进程不重启）。

use super::{
    ActionSpec, ConfigField, ConfigSection, Ctx, IntegrationError, IntegrationManifest,
    IntegrationStatus, LogsSpec, PanelSpec, ProbeReport, ProbeSpec, Provider, RuntimeSpec,
    SecurityGate, SecuritySummary,
};
use crate::config::NetworkingConfig;
use crate::netop;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::OnceLock;

/// mole provider 单例（无状态；注册表以 `&'static dyn Provider` 持有）。
pub(crate) static MOLE: MoleProvider = MoleProvider;

/// mole 反代 provider。
pub(crate) struct MoleProvider;

/// 生效配置（文件 ⊕ lux 覆盖层）。
async fn effective(ctx: &Ctx<'_>) -> NetworkingConfig {
    netop::config::effective(&ctx.config.networking, ctx.lux).await
}

#[async_trait]
impl Provider for MoleProvider {
    fn id(&self) -> &'static str {
        "mole-reverse-proxy"
    }

    fn manifest(&self) -> &'static IntegrationManifest {
        static MANIFEST: OnceLock<IntegrationManifest> = OnceLock::new();
        MANIFEST.get_or_init(mole_manifest)
    }

    async fn status(&self, ctx: &Ctx<'_>) -> IntegrationStatus {
        mole_status(ctx, self.manifest()).await
    }

    async fn view(&self, ctx: &Ctx<'_>, panel: &str) -> Result<Value, IntegrationError> {
        match panel {
            "tunnels" => {
                let cfg = effective(ctx).await;
                let net = netop::snapshot(&cfg, ctx.hwid, ctx.lux).await;
                let tunnel_name = netop::subdomain::tunnel_name(&cfg.mapping_name).ok();
                let host_prefix = net
                    .client_id
                    .as_deref()
                    .and_then(|c| netop::subdomain::host_prefix(&cfg.mapping_name, c).ok());
                Ok(json!({
                    "tunnels": net.tunnels,
                    "state": net.state,
                    "client_id": net.client_id,
                    "mapping_name": cfg.mapping_name,
                    "tunnel_name": tunnel_name,
                    // 预期子域名前缀（完整域名由部署侧泛域名决定）。
                    "expected_host_prefix": host_prefix,
                    "managed": net.managed,
                }))
            }
            other => Err(IntegrationError::NotFound(format!(
                "mole-reverse-proxy/view/{other}"
            ))),
        }
    }

    async fn config(&self, ctx: &Ctx<'_>) -> Value {
        redacted_config(&effective(ctx).await)
    }

    async fn write_config(&self, ctx: &Ctx<'_>, body: &Value) -> Result<Value, IntegrationError> {
        let cfg = netop::config::write(&ctx.config.networking, ctx.lux, body)
            .await
            .map_err(|error| match error {
                netop::config::ConfigError::Validation(message) => IntegrationError::Rejected {
                    status: 400,
                    code: "validation_failed".into(),
                    message,
                    details: json!({}),
                },
                netop::config::ConfigError::Internal(message) => IntegrationError::Rejected {
                    status: 500,
                    code: "internal_error".into(),
                    message,
                    details: json!({}),
                },
            })?;
        let server_secret_ok = secret_ready(ctx.lux, cfg.server_token.as_deref()).await;
        let node_secret_ok =
            cfg.runtime_mode != "managed" || secret_ready(ctx.lux, cfg.node_token.as_deref()).await;
        Ok(json!({
            "status": "ok",
            "config": redacted_config(&cfg),
            // 安全门禁在保存后即时回告（前端不必再拉一次详情）。
            "security": security_gates(
                &cfg,
                netop::effective_client_id(&cfg, ctx.hwid).as_deref(),
                server_secret_ok,
                node_secret_ok,
            ),
        }))
    }

    async fn run_action(&self, ctx: &Ctx<'_>, action: &str) -> Result<Value, IntegrationError> {
        let cfg = effective(ctx).await;
        match action {
            "enable" | "disable" | "restart_tunnel" | "restart" => {
                lifecycle_action(&cfg, ctx, action).await
            }
            // 默认关零出网：关闭态不触发 client 自更新（rest-api §4.22：
            // enabled=false 时不发任何出站请求；自更新还是危险动作）。
            "check-update" | "self-update" => {
                if !cfg.enabled {
                    return Err(IntegrationError::Rejected {
                        status: 409,
                        code: "action_rejected".into(),
                        message: "功能未启用（[networking].enabled=false）；先保存配置启用".into(),
                        details: json!({ "action": action }),
                    });
                }
                client_passthrough(&cfg, action).await
            }
            other => Err(IntegrationError::NotFound(format!(
                "mole-reverse-proxy/actions/{other}"
            ))),
        }
    }
}

/// `enable` / `disable` / `restart_tunnel` / `restart` → `netop::lifecycle`。
#[cfg(feature = "lua-http")]
async fn lifecycle_action(
    cfg: &NetworkingConfig,
    ctx: &Ctx<'_>,
    action: &str,
) -> Result<Value, IntegrationError> {
    use netop::lifecycle::{disable, enable, restart_client, restart_tunnel};
    let data_dir = std::path::Path::new(&ctx.config.lux.data_dir);
    let outcome = match action {
        "enable" => enable(cfg, ctx.lux, ctx.hwid, data_dir)
            .await
            .map(|r| json!(r)),
        "disable" => disable(cfg, ctx.lux, ctx.hwid).await.map(|r| json!(r)),
        "restart" => restart_client(cfg, ctx.lux, ctx.hwid, data_dir)
            .await
            .map(|r| json!(r)),
        _ => restart_tunnel(cfg, ctx.lux, ctx.hwid).await,
    };
    outcome.map_err(|e| map_lifecycle_error(e, action))
}

/// 无 `lua-http`（reqwest）时写路径不可用：501 `not_implemented`（配置面仍可读写）。
#[cfg(not(feature = "lua-http"))]
async fn lifecycle_action(
    _cfg: &NetworkingConfig,
    _ctx: &Ctx<'_>,
    action: &str,
) -> Result<Value, IntegrationError> {
    Err(IntegrationError::Rejected {
        status: 501,
        code: "not_implemented".into(),
        message: format!("动作 {action} 需 lua-http（reqwest）；当前构建未含"),
        details: json!({}),
    })
}

/// `check-update` / `self-update` 透传 mole client 内置 REST（更新由 client 自己执行）。
#[cfg(feature = "lua-http")]
async fn client_passthrough(
    cfg: &NetworkingConfig,
    action: &str,
) -> Result<Value, IntegrationError> {
    let outcome = if action == "check-update" {
        netop::client_rest::check_update(&cfg.client_rest).await
    } else {
        netop::client_rest::self_update(&cfg.client_rest).await
    };
    outcome.map_err(|e| map_lifecycle_error(netop::lifecycle::LifecycleError::Probe(e), action))
}

#[cfg(not(feature = "lua-http"))]
async fn client_passthrough(
    _cfg: &NetworkingConfig,
    action: &str,
) -> Result<Value, IntegrationError> {
    Err(IntegrationError::Rejected {
        status: 501,
        code: "not_implemented".into(),
        message: format!("动作 {action} 需 lua-http（reqwest）；当前构建未含"),
        details: json!({}),
    })
}

/// 编排错误 → REST 语义：门禁/前置 409 `action_rejected`；凭据未配 409 `not_configured`；
/// 上游不可达 / 鉴权 / 非 2xx → 502。
#[cfg(feature = "lua-http")]
fn map_lifecycle_error(error: netop::lifecycle::LifecycleError, action: &str) -> IntegrationError {
    use netop::lifecycle::LifecycleError;
    use netop::ProbeError;
    match error {
        LifecycleError::Rejected(message) => IntegrationError::Rejected {
            status: 409,
            code: "action_rejected".into(),
            message,
            details: json!({ "action": action }),
        },
        LifecycleError::Internal(message) => IntegrationError::Rejected {
            status: 500,
            code: "internal_error".into(),
            message,
            details: json!({ "action": action }),
        },
        LifecycleError::Probe(ProbeError::NotConfigured(message)) => IntegrationError::Rejected {
            status: 409,
            code: "not_configured".into(),
            message,
            details: json!({ "action": action }),
        },
        LifecycleError::Probe(ProbeError::AuthFailed(message)) => IntegrationError::Rejected {
            status: 502,
            code: "upstream_auth_failed".into(),
            message,
            details: json!({ "action": action }),
        },
        LifecycleError::Probe(ProbeError::Offline(message)) => IntegrationError::Rejected {
            status: 502,
            code: "upstream_unreachable".into(),
            message,
            details: json!({ "action": action }),
        },
        LifecycleError::Probe(ProbeError::BadStatus(status, message)) => {
            IntegrationError::Rejected {
                status: 502,
                code: "upstream_error".into(),
                message,
                details: json!({ "action": action, "upstream_status": status }),
            }
        }
        LifecycleError::Probe(ProbeError::Invalid(message)) => IntegrationError::Rejected {
            status: 502,
            code: "upstream_error".into(),
            message,
            details: json!({ "action": action }),
        },
    }
}

async fn mole_status(ctx: &Ctx<'_>, m: &IntegrationManifest) -> IntegrationStatus {
    let cfg = effective(ctx).await;
    let net = netop::snapshot(&cfg, ctx.hwid, ctx.lux).await;
    #[cfg_attr(not(feature = "lua-http"), expect(unused_mut))]
    let mut probes: Vec<ProbeReport> = net
        .client
        .iter()
        .chain(net.server.iter())
        .map(|p| ProbeReport {
            id: p.id.to_string(),
            state: probe_state_name(p.state),
            summary: p.summary.clone(),
            version: p.version.clone(),
            detail: p.detail.clone(),
        })
        .collect();
    #[cfg(feature = "lua-http")]
    if let Some(process) = &net.managed {
        probes.push(ProbeReport {
            id: "process".into(),
            state: if process.running {
                "ok"
            } else if process.supervising {
                "degraded"
            } else {
                "offline"
            }
            .into(),
            summary: managed_summary(process),
            version: None,
            detail: serde_json::to_value(process).unwrap_or(Value::Null),
        });
    }
    let client_id = net.client_id.as_deref();
    let tunnel_name = netop::subdomain::tunnel_name(&cfg.mapping_name).ok();
    let has_tunnel = tunnel_name.as_deref().is_some_and(|name| {
        net.tunnels.iter().any(|t| {
            t.name == name
                && client_id.is_some_and(|id| t.node_id.as_deref() == Some(id))
                && t.mine != Some(false)
        })
    });
    let client_ok = net
        .client
        .as_ref()
        .is_some_and(|c| c.state == netop::ProbeState::Ok);
    // secret ref 是否已写入（字面值视为已写入）：`configured` 与动作可用性据此判定，
    // 避免「配置了 ref 但未写值」被当成可启用（此前点 enable 才 409）。
    let server_secret_ok = secret_ready(ctx.lux, cfg.server_token.as_deref()).await;
    let node_secret_ok =
        cfg.runtime_mode != "managed" || secret_ready(ctx.lux, cfg.node_token.as_deref()).await;
    let runtime_mode: &'static str = if cfg.runtime_mode == "managed" {
        "managed"
    } else {
        "delegated"
    };
    let configured = net.configured
        && has_token(&cfg)
        && server_secret_ok
        && client_id_valid(client_id)
        && (cfg.runtime_mode != "managed" || (has_node_token(&cfg) && node_secret_ok));
    let facts = ActionFacts {
        has_tunnel,
        client_ok,
        server_secret_ok,
        node_secret_ok,
    };
    IntegrationStatus {
        id: m.id,
        name: m.name,
        mark: m.mark,
        category: m.category,
        description: m.description,
        state: net.state.clone(),
        summary: summarize_mole(&net),
        version: net.client_version.clone(),
        latest: None,
        runtime_mode,
        configured,
        capabilities: m.capabilities.clone(),
        probes,
        security: security_gates(&cfg, client_id, server_secret_ok, node_secret_ok),
        actions: actions_for(
            m,
            &cfg,
            client_id,
            &facts,
            #[cfg(feature = "lua-http")]
            net.managed.as_ref(),
            #[cfg(not(feature = "lua-http"))]
            None,
        ),
        panels: m.panels.clone(),
        logs_target: m.logs.target.clone(),
    }
}

#[cfg(feature = "lua-http")]
fn managed_summary(process: &netop::managed::ManagedStatus) -> String {
    if process.running {
        let pid = process
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "?".into());
        format!("受管进程运行中（PID {pid}，重启 {} 次）", process.restarts)
    } else if process.supervising {
        let detail = process
            .last_error
            .as_deref()
            .map(|e| format!("：{e}"))
            .unwrap_or_default();
        format!("受管进程监督中（等待重启{detail}）")
    } else if let Some(error) = &process.last_error {
        format!("受管进程未运行：{error}")
    } else if let Some(exit) = &process.last_exit {
        format!("受管进程已停止（{exit}）")
    } else {
        "受管进程未运行".into()
    }
}

fn enable_reason(
    cfg: &NetworkingConfig,
    client_id: Option<&str>,
    server_secret_ok: bool,
    node_secret_ok: bool,
) -> Option<&'static str> {
    if !cfg.enabled {
        Some("功能未启用（先保存配置 enabled=true）")
    } else if !matches!(cfg.runtime_mode.as_str(), "delegated" | "managed") {
        Some("runtime_mode 仅支持 delegated / managed")
    } else if cfg
        .server_url
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        Some("缺少 server_url")
    } else if !has_token(cfg) {
        Some("缺少 server_token（mole server API 令牌）")
    } else if let Some(reason) = netop::config::weak_token_reason(cfg) {
        // 与 enable 门禁同口径（R2.1 弱凭据拒绝）：UI 直接禁用并显示原因。
        Some(reason)
    } else if !server_secret_ok {
        Some("server_token 的 secret:<ref> 未写入（POST /api/v1/secret/set）")
    } else if !cfg
        .server_url
        .as_deref()
        .is_some_and(netop::config::is_https_or_loopback)
    {
        Some("安全门禁：server_url 非 https（loopback 开发例外）")
    } else if !client_id_valid(client_id) {
        Some("缺少合法 client_id（mole 节点 ID：8 位小写字母数字，首字符字母）")
    } else if netop::subdomain::mapping_name(&cfg.mapping_name).is_err() {
        Some("mapping_name 非法（须为小写字母数字，无连字符/点）")
    } else if cfg.runtime_mode == "managed" && !has_node_token(cfg) {
        Some("managed 模式缺少 node_token")
    } else if cfg.runtime_mode == "managed" && !node_secret_ok {
        Some("node_token 的 secret:<ref> 未写入（POST /api/v1/secret/set）")
    } else if cfg.runtime_mode == "managed" && netop::config::client_endpoint(cfg).is_err() {
        Some("受管模式 client_server / server_url 无法确定控制地址")
    } else if cfg.runtime_mode == "managed"
        && netop::config::builtin_http_addr(&cfg.client_rest).is_err()
    {
        Some("受管模式 client_rest 须为 loopback host:port")
    } else {
        None
    }
}

fn client_id_valid(client_id: Option<&str>) -> bool {
    client_id.is_some_and(|id| netop::subdomain::node_id(id).is_ok())
}

/// token 值是否可用：字面值视为已写入；`secret:<ref>` 须在 lux secrets 中有非空值。
async fn secret_ready(lux: &lux::EmbeddedClient, value: Option<&str>) -> bool {
    let Some(raw) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    crate::db::secrets::resolve_ref(Some(raw), lux)
        .await
        .ok()
        .flatten()
        .is_some_and(|v| !v.trim().is_empty())
}

/// 动作可用性判定所需的运行态事实（与配置态分开，避免参数过多）。
struct ActionFacts {
    has_tunnel: bool,
    client_ok: bool,
    server_secret_ok: bool,
    node_secret_ok: bool,
}

/// 动作可用性按当前配置 / 运行态动态计算（前端据此禁用并显示 reason）。
fn actions_for(
    m: &IntegrationManifest,
    cfg: &NetworkingConfig,
    client_id: Option<&str>,
    facts: &ActionFacts,
    #[cfg(feature = "lua-http")] managed: Option<&netop::managed::ManagedStatus>,
    #[cfg(not(feature = "lua-http"))] _managed: Option<()>,
) -> Vec<ActionSpec> {
    #[cfg(feature = "lua-http")]
    let managed_owned = managed.is_some_and(|p| p.supervising);
    #[cfg(not(feature = "lua-http"))]
    let managed_owned = false;
    let enable_reason = enable_reason(cfg, client_id, facts.server_secret_ok, facts.node_secret_ok);
    m.actions
        .iter()
        .cloned()
        .map(|mut a| {
            let unavailable: Option<&'static str> = match a.id {
                "enable" => enable_reason,
                "disable" => {
                    if facts.has_tunnel {
                        None
                    } else {
                        Some("无本机隧道（先执行「启用并建隧道」）")
                    }
                }
                "restart_tunnel" => {
                    if !cfg.enabled {
                        Some("功能未启用（[networking].enabled=false）")
                    } else if facts.has_tunnel {
                        None
                    } else {
                        Some("无本机隧道（先执行「启用并建隧道」）")
                    }
                }
                "check-update" | "self-update" => {
                    if !cfg.enabled {
                        Some("功能未启用（[networking].enabled=false）")
                    } else if facts.client_ok {
                        None
                    } else {
                        Some("mole client 不可达（client_rest 探针失败）")
                    }
                }
                "restart" => {
                    if cfg.runtime_mode != "managed" {
                        Some("delegated 模式由 warden/systemd 管理进程；rs-iot 不重启 client")
                    } else if enable_reason.is_some() {
                        Some("受管模式配置不完整（需 enabled/server_url/server_token/node_token/client_id）")
                    } else if facts.client_ok && !managed_owned {
                        Some("检测到外部 mole client，不受 rs-iot 管理")
                    } else {
                        None
                    }
                }
                _ => None,
            };
            a.available = unavailable.is_none();
            a.reason = unavailable;
            a
        })
        .collect()
}

/// `server_token` 是否配置（`secret:<ref>` 是否已写入 lux 由探针判定，这里只看配置面）。
fn has_token(cfg: &NetworkingConfig) -> bool {
    cfg.server_token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty())
}

/// `node_token` 是否配置（managed client 的节点接入令牌）。
fn has_node_token(cfg: &NetworkingConfig) -> bool {
    cfg.node_token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty())
}

/// `netop::ProbeState` → wire 字符串（与 serde snake_case 同口径；序列化不可达时保守 offline）。
fn probe_state_name(state: netop::ProbeState) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "offline".into())
}

/// 一行摘要（脱敏；状态友好文案）。
fn summarize_mole(net: &netop::NetopState) -> String {
    match net.state.as_str() {
        "disabled" => "未启用（[networking].enabled=false；默认关、零出网）".into(),
        "not_configured" => "已启用但缺少 server_url".into(),
        "auth_failed" => "server 鉴权失败（检查 server_token / 权限）".into(),
        "offline" => "mole client / server 均不可达".into(),
        "degraded" => "部分探针失败（client 与 server 仅一侧可达）".into(),
        "unavailable" => "编译未含 lua-http，无法探测（配置面仍可读）".into(),
        _ => {
            let ver = net
                .client_version
                .as_deref()
                .map(|v| format!("client v{v}"))
                .unwrap_or_else(|| "client 在线".into());
            format!("{ver} · server 可达 · 隧道 {} 条", net.tunnels.len())
        }
    }
}

/// 安全门禁（TLS / API 令牌 / 节点令牌 / 弱凭据 / 合法 client_id / 运行方式）。
/// `client_id` 须为生效值（显式配置或 hwid 回退），与 enable 门禁同口径；
/// secret ref 未写入与弱凭据都算门禁未过（此前仅看配置面，UI 会误报可启用）。
fn security_gates(
    cfg: &NetworkingConfig,
    client_id: Option<&str>,
    server_secret_ok: bool,
    node_secret_ok: bool,
) -> SecuritySummary {
    let https = cfg
        .server_url
        .as_deref()
        .is_some_and(netop::config::is_https_or_loopback);
    let weak = netop::config::weak_token_reason(cfg);
    let token = has_token(cfg) && server_secret_ok && weak.is_none();
    let node_token_ok = cfg.runtime_mode != "managed" || (has_node_token(cfg) && node_secret_ok);
    let client_id_ok = client_id.is_some_and(|id| netop::subdomain::node_id(id).is_ok());
    let runtime_ok = matches!(cfg.runtime_mode.as_str(), "delegated" | "managed");
    let items = vec![
        SecurityGate {
            id: "tls",
            label: "TLS",
            passed: https,
            detail: if https {
                "server_url 为 https（或 loopback 开发例外）".into()
            } else {
                "server_url 非 https（或未配置）；公网启用被拒".into()
            },
        },
        SecurityGate {
            id: "token",
            label: "server API 令牌",
            passed: token,
            detail: if let Some(reason) = weak {
                reason.to_string()
            } else if !has_token(cfg) {
                "server_token 未配置".into()
            } else if !server_secret_ok {
                "server_token 的 secret:<ref> 未写入（POST /api/v1/secret/set）".into()
            } else {
                "server_token 已配置（JWT 或全局 AccessKey）".into()
            },
        },
        SecurityGate {
            id: "node_token",
            label: "节点接入令牌",
            passed: node_token_ok,
            detail: if cfg.runtime_mode != "managed" {
                "delegated 模式由外部 mole client 持有节点 token".into()
            } else if !has_node_token(cfg) {
                "managed 模式缺少 node_token".into()
            } else if !node_secret_ok {
                "node_token 的 secret:<ref> 未写入（POST /api/v1/secret/set）".into()
            } else if has_node_token(cfg) {
                "node_token 已配置（managed client -token）".into()
            } else {
                "managed 模式缺少 node_token".into()
            },
        },
        SecurityGate {
            id: "weak_token",
            label: "弱凭据",
            passed: weak.is_none(),
            detail: match weak {
                Some(reason) => reason.to_string(),
                None => "字面 token 未命中弱值名单（secret:<ref> 不在此检查）".into(),
            },
        },
        SecurityGate {
            id: "client_id",
            label: "合法节点 ID",
            passed: client_id_ok,
            detail: if client_id_ok {
                "client_id 为合法 mole 节点 ID".into()
            } else {
                "需配置 8 位小写字母数字节点 ID（首字符字母）".into()
            },
        },
        SecurityGate {
            id: "runtime",
            label: "运行方式",
            passed: runtime_ok,
            detail: match cfg.runtime_mode.as_str() {
                "delegated" => "delegated（warden/systemd 已管，rs-iot 只探测）".into(),
                "managed" => "managed（rs-iot 拉起并监督 moleagent-client）".into(),
                other => format!("runtime_mode={other:?} 非法"),
            },
        },
    ];
    SecuritySummary {
        all_passed: items.iter().all(|g| g.passed),
        // enable / restart 强制 tls、server/node token、合法 client_id 与运行方式。
        blocking: true,
        items,
    }
}

/// 脱敏配置：移除 `server_token` / `node_token`，以各自 `*_configured` 布尔替代。
fn redacted_config(cfg: &NetworkingConfig) -> Value {
    let mut v = serde_json::to_value(cfg).unwrap_or_else(|_| json!({}));
    if let Some(obj) = v.as_object_mut() {
        for (field, flag) in [
            ("server_token", "server_token_configured"),
            ("node_token", "node_token_configured"),
        ] {
            let configured = obj
                .get(field)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            obj.remove(field);
            obj.insert(flag.into(), json!(configured));
        }
    }
    v
}

/// mole 反代 provider 清单（设计标准 §6.5.4；动作可用性由 `actions_for` 动态计算）。
fn mole_manifest() -> IntegrationManifest {
    // 基线声明；可用性在 status 里按配置 / 运行态动态计算（见 `actions_for`）。
    let action = |id: &'static str, label: &'static str, confirm: bool, danger: bool| ActionSpec {
        id,
        label,
        confirm,
        danger,
        available: true,
        reason: None,
    };
    IntegrationManifest {
        schema_version: 1,
        id: "mole-reverse-proxy",
        name: "mole 反代客户端",
        mark: "RP",
        category: "网络",
        description: "经公网子域名访问本机 admin WEB 的控制面编排；隧道权威源在 mole server，rs-iot 委托或受管监督 moleagent-client。仅当网关无公网 / NAT 后使用。",
        runtime: RuntimeSpec {
            mode: "delegated",
            binary: Some("moleagent-client"),
            detect: Some("/api/version"),
        },
        capabilities: vec!["reverse-proxy", "subdomain"],
        config_schema: vec![
            ConfigSection {
                section: "连接（mole server）",
                fields: vec![
                    ConfigField {
                        key: "enabled",
                        label: "启用功能",
                        kind: "bool",
                        required: false,
                        default: Some(json!(false)),
                        help: Some("功能开关（探测 + 动作）；隧道由「启用并建隧道」动作创建"),
                        options: None,
                    },
                    ConfigField {
                        key: "server_url",
                        label: "服务器地址",
                        kind: "string",
                        required: true,
                        default: None,
                        help: Some("mole server 基址，公网必须 https（loopback 开发例外）"),
                        options: None,
                    },
                    ConfigField {
                        key: "server_token",
                        label: "server API 令牌",
                        kind: "secret",
                        required: true,
                        default: None,
                        help: Some("mole server API 的 JWT 或全局 AccessKey；写入 db/secrets（secret:mole_server_token），留空保持不变"),
                        options: None,
                    },
                    ConfigField {
                        key: "node_token",
                        label: "节点接入令牌",
                        kind: "secret",
                        required: false,
                        default: None,
                        help: Some("managed 模式下 mole client -token（用户级接入 Token / 兼容 nodetoken）；写入 db/secrets（secret:mole_node_token），留空保持不变"),
                        options: None,
                    },
                    ConfigField {
                        key: "client_id",
                        label: "节点 ID（client_id）",
                        kind: "string",
                        required: false,
                        default: None,
                        help: Some("mole 节点 ID：8 位小写字母数字且首字符字母；与 Host <mapping>-<nodeId> 及 server node_id 一致"),
                        options: None,
                    },
                    ConfigField {
                        key: "mapping_name",
                        label: "mappingName",
                        kind: "string",
                        required: false,
                        default: Some(json!("rsiot")),
                        help: Some("隧道名 / 子域名前缀：<mapping>-<nodeId>.<domain>（小写字母数字，无连字符/点）"),
                        options: None,
                    },
                ],
            },
            ConfigSection {
                section: "受管进程与本地端点",
                fields: vec![
                    ConfigField {
                        key: "runtime_mode",
                        label: "运行方式",
                        kind: "select",
                        required: false,
                        default: Some(json!("delegated")),
                        help: Some("delegated = warden/systemd 已管；managed = rs-iot 拉起并监督 moleagent-client（发现外部进程时不重复拉起）"),
                        options: Some(vec!["delegated", "managed"]),
                    },
                    ConfigField {
                        key: "client_server",
                        label: "client 控制地址",
                        kind: "string",
                        required: false,
                        default: None,
                        help: Some("managed 连接 server 控制口：host:port / tcp:// / tls:// / ws:// / wss://；留空按 server_url 主机 + :9981 推导"),
                        options: None,
                    },
                    ConfigField {
                        key: "client_binary",
                        label: "client 可执行文件",
                        kind: "string",
                        required: false,
                        default: None,
                        help: Some("受管 mole client 路径或命令名（默认 moleagent-client）"),
                        options: None,
                    },
                    ConfigField {
                        key: "client_rest",
                        label: "client REST",
                        kind: "string",
                        required: false,
                        default: Some(json!("127.0.0.1:59870")),
                        help: Some("mole client 内置 REST（无鉴权，受管模式要求 loopback；回读 + 自更新透传）"),
                        options: None,
                    },
                    ConfigField {
                        key: "target",
                        label: "反代目标",
                        kind: "string",
                        required: false,
                        default: Some(json!("127.0.0.1:20000")),
                        help: Some("隧道回源地址"),
                        options: None,
                    },
                    ConfigField {
                        key: "probe_secs",
                        label: "探针周期（秒）",
                        kind: "number",
                        required: false,
                        default: Some(json!(30)),
                        help: Some("前端轮询参考；服务端不后台定时探测"),
                        options: None,
                    },
                    ConfigField {
                        key: "auto_start",
                        label: "自动启用",
                        kind: "bool",
                        required: false,
                        default: Some(json!(false)),
                        help: Some("随 rs-iot 启动按生效配置拉起（managed）并建隧道；失败退避重试"),
                        options: None,
                    },
                ],
            },
        ],
        secrets: vec!["server_token", "node_token"],
        probes: vec![
            ProbeSpec {
                id: "client",
                kind: "http",
                url: "http://{client_rest}/api/status",
            },
            ProbeSpec {
                id: "server",
                kind: "http",
                url: "{server_url}/api/v1/nodes",
            },
            ProbeSpec {
                id: "process",
                kind: "process",
                url: "{client_binary}",
            },
        ],
        actions: vec![
            action("enable", "启用并建隧道", false, false),
            action("disable", "停用并撤销隧道", true, true),
            action("restart_tunnel", "重启隧道", true, false),
            action("restart", "重启 client", true, false),
            action("check-update", "检查更新", false, false),
            action("self-update", "自更新", true, true),
        ],
        panels: vec![PanelSpec {
            id: "tunnels",
            label: "隧道",
            kind: "table",
            endpoint: "/api/v1/integrations/{id}/view/tunnels",
        }],
        // 日志 target 单一事实源：netop 落日志用的就是它，前端按此过滤日志环。
        logs: LogsSpec {
            target: netop::LOG_TARGET.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_shape_and_single_source_log_target() {
        let m = MOLE.manifest();
        assert_eq!(m.id, "mole-reverse-proxy");
        assert_eq!(m.schema_version, 1);
        assert!(m.secrets.contains(&"server_token"));
        assert!(m.secrets.contains(&"node_token"));
        assert_eq!(m.panels[0].id, "tunnels");
        // P1：动作基线声明可用；真实可用性由 status 按配置/运行态动态计算。
        assert!(m.actions.iter().all(|a| a.available), "manifest 基线可用");
        assert!(m.actions.iter().any(|a| a.id == "restart_tunnel"));
        assert_eq!(
            m.logs.target,
            netop::LOG_TARGET,
            "与 netop 落日志 target 同源"
        );
        let v = serde_json::to_value(m).unwrap();
        assert_eq!(v["config_schema"][0]["fields"][2]["type"], "secret");
        assert_eq!(v["config_schema"][0]["fields"][3]["type"], "secret");
        assert_eq!(v["panels"][0]["type"], "table");
        assert_eq!(v["runtime"]["mode"], "delegated");
    }

    #[test]
    fn redacted_config_never_exposes_token() {
        let cfg = crate::config::NetworkingConfig {
            server_token: Some("secret:mole_token".into()),
            node_token: Some("secret:mole_node".into()),
            ..Default::default()
        };
        let v = redacted_config(&cfg);
        assert!(v.get("server_token").is_none(), "明文/ref 都不得出现：{v}");
        assert!(v.get("node_token").is_none(), "明文/ref 都不得出现：{v}");
        assert_eq!(v["server_token_configured"], true);
        assert_eq!(v["node_token_configured"], true);
        assert!(!v.to_string().contains("mole_token"));
        assert!(!v.to_string().contains("mole_node"));
        let cfg = crate::config::NetworkingConfig::default();
        assert_eq!(redacted_config(&cfg)["server_token_configured"], false);
        assert_eq!(redacted_config(&cfg)["node_token_configured"], false);
    }

    #[test]
    fn security_gates_reflect_config() {
        let cfg = crate::config::NetworkingConfig::default();
        let s = security_gates(&cfg, None, false, false);
        assert!(!s.all_passed);
        assert!(s.blocking, "enable 动作强制 tls/token 门禁");
        assert_eq!(
            s.items.iter().filter(|g| g.passed).count(),
            3,
            "delegated 下 node_token / weak_token / runtime 通过"
        );
        // secret ref 已写入 → token 门禁通过；未写入 → 不通过（与 enable 同口径）。
        let cfg = crate::config::NetworkingConfig {
            server_url: Some("https://mole.example".into()),
            server_token: Some("secret:t".into()),
            ..Default::default()
        };
        assert!(
            !security_gates(&cfg, Some("node0001"), false, false).all_passed,
            "ref 未写入时不得误报可启用"
        );
        let token_gate = |passed: bool| {
            security_gates(&cfg, Some("node0001"), passed, false)
                .items
                .into_iter()
                .find(|g| g.id == "token")
                .expect("token gate")
                .passed
        };
        assert!(!token_gate(false));
        assert!(token_gate(true));

        let cfg = crate::config::NetworkingConfig {
            server_url: Some("https://mole.example".into()),
            server_token: Some("secret:t".into()),
            ..Default::default()
        };
        // 生效 client_id（含 hwid 回退）与 enable 门禁同口径。
        assert!(security_gates(&cfg, Some("node0001"), true, false).all_passed);

        // 弱凭据：enable 门禁与 UI 可用性同口径（R2.1）。
        let cfg = crate::config::NetworkingConfig {
            server_url: Some("https://mole.example".into()),
            server_token: Some("short".into()),
            ..Default::default()
        };
        let s = security_gates(&cfg, Some("node0001"), true, false);
        assert!(!s.all_passed, "弱凭据应使门禁不通过");
        assert!(s.items.iter().any(|g| g.id == "weak_token" && !g.passed));
    }

    #[test]
    fn probe_state_wire_names_are_snake_case() {
        assert_eq!(probe_state_name(netop::ProbeState::Ok), "ok");
        assert_eq!(
            probe_state_name(netop::ProbeState::AuthFailed),
            "auth_failed"
        );
        assert_eq!(
            probe_state_name(netop::ProbeState::NotConfigured),
            "not_configured"
        );
    }

    #[tokio::test]
    async fn view_unknown_panel_is_404_and_tunnels_panel_shape() {
        let cfg = crate::config::AppConfig::default();
        let client = lux_test_client().await;
        let ring = crate::log_ringbuffer::LogRingBuffer::new(8);
        let ctx = Ctx {
            config: std::sync::Arc::new(cfg.clone()),
            hwid: "node0001",
            lux: &client,
            logs: &ring,
        };
        assert!(matches!(
            MOLE.view(&ctx, "nope").await,
            Err(IntegrationError::NotFound(_))
        ));
        // 缺省关：面板仍可读，状态 disabled、隧道为空（零出网）。
        let v = MOLE.view(&ctx, "tunnels").await.unwrap();
        assert_eq!(v["state"], "disabled");
        assert_eq!(v["tunnels"], serde_json::json!([]));
        assert_eq!(v["client_id"], "node0001");
    }

    async fn lux_test_client() -> lux::EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("integration-mole-{}", std::process::id()))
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
