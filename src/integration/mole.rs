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
                let host_prefix = net
                    .client_id
                    .as_deref()
                    .and_then(|c| netop::subdomain::host_prefix(&cfg.mapping_name, c).ok());
                Ok(json!({
                    "tunnels": net.tunnels,
                    "state": net.state,
                    "client_id": net.client_id,
                    "mapping_name": cfg.mapping_name,
                    // 预期子域名前缀（完整域名以 server 返回的 tunnel.domain 为权威）。
                    "expected_host_prefix": host_prefix,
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
        Ok(json!({
            "status": "ok",
            "config": redacted_config(&cfg),
            // 安全门禁在保存后即时回告（前端不必再拉一次详情）。
            "security": security_gates(&cfg),
        }))
    }

    async fn run_action(&self, ctx: &Ctx<'_>, action: &str) -> Result<Value, IntegrationError> {
        let cfg = effective(ctx).await;
        match action {
            "enable" | "disable" | "restart_tunnel" => lifecycle_action(&cfg, ctx, action).await,
            "check-update" => client_passthrough(&cfg, action).await,
            "self-update" => client_passthrough(&cfg, action).await,
            "restart" => Err(IntegrationError::Rejected {
                status: 409,
                code: "action_unavailable".into(),
                message: "rs-iot 不重启 mole client 进程（delegated 由 warden/systemd 管理；managed 未落地）；请用「重启隧道」或在宿主侧重启服务".into(),
                details: json!({ "runtime_mode": cfg.runtime_mode }),
            }),
            other => Err(IntegrationError::NotFound(format!(
                "mole-reverse-proxy/actions/{other}"
            ))),
        }
    }
}

/// `enable` / `disable` / `restart_tunnel` → `netop::lifecycle`，错误按语义映射状态码。
#[cfg(feature = "lua-http")]
async fn lifecycle_action(
    cfg: &NetworkingConfig,
    ctx: &Ctx<'_>,
    action: &str,
) -> Result<Value, IntegrationError> {
    use netop::lifecycle::{disable, enable, restart_tunnel};
    let outcome = match action {
        "enable" => enable(cfg, ctx.lux, ctx.hwid).await.map(|r| json!(r)),
        "disable" => disable(cfg, ctx.lux, ctx.hwid).await.map(|r| json!(r)),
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
    let probes = net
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
    let host_prefix = net
        .client_id
        .as_deref()
        .and_then(|c| netop::subdomain::host_prefix(&cfg.mapping_name, c).ok());
    let has_tunnel = host_prefix.as_deref().is_some_and(|prefix| {
        net.tunnels
            .iter()
            .any(|t| t.name == prefix && t.mine != Some(false))
    });
    let client_ok = net
        .client
        .as_ref()
        .is_some_and(|c| c.state == netop::ProbeState::Ok);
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
        runtime_mode: m.runtime.mode,
        // 「已配置」= server_url 与 server_token 均就位（config_schema 两个必填项）。
        configured: net.configured && has_token(&cfg),
        capabilities: m.capabilities.clone(),
        probes,
        security: security_gates(&cfg),
        actions: actions_for(m, &cfg, has_tunnel, client_ok),
        panels: m.panels.clone(),
        logs_target: m.logs.target.clone(),
    }
}

/// 动作可用性按当前配置 / 运行态动态计算（前端据此禁用并显示 reason）。
fn actions_for(
    m: &IntegrationManifest,
    cfg: &NetworkingConfig,
    has_tunnel: bool,
    client_ok: bool,
) -> Vec<ActionSpec> {
    m.actions
        .iter()
        .cloned()
        .map(|mut a| {
            let unavailable: Option<&'static str> = match a.id {
                "enable" => {
                    if !cfg.enabled {
                        Some("功能未启用（先保存配置 enabled=true）")
                    } else if cfg
                        .server_url
                        .as_deref()
                        .is_none_or(|s| s.trim().is_empty())
                    {
                        Some("缺少 server_url")
                    } else if !has_token(cfg) {
                        Some("缺少 server_token")
                    } else if cfg.runtime_mode != "delegated" {
                        Some("runtime_mode 仅支持 delegated（managed 未落地）")
                    } else if !cfg
                        .server_url
                        .as_deref()
                        .is_some_and(netop::config::is_https_or_loopback)
                    {
                        Some("安全门禁：server_url 非 https（loopback 开发例外）")
                    } else {
                        None
                    }
                }
                "disable" | "restart_tunnel" => {
                    if has_tunnel {
                        None
                    } else {
                        Some("无本机隧道（先执行「启用并建隧道」）")
                    }
                }
                "check-update" | "self-update" => {
                    if client_ok {
                        None
                    } else {
                        Some("mole client 不可达（client_rest 探针失败）")
                    }
                }
                // restart（重启 client 进程）：delegated 由 warden/systemd 管；managed 未落地。
                "restart" => Some("delegated 模式由 warden/systemd 管理进程；rs-iot 不重启 client"),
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

/// 安全门禁（TLS / token / 显式 client_id / 委托运行）。
fn security_gates(cfg: &NetworkingConfig) -> SecuritySummary {
    let https = cfg
        .server_url
        .as_deref()
        .is_some_and(netop::config::is_https_or_loopback);
    let token = has_token(cfg);
    let client_id_explicit = cfg
        .client_id
        .as_deref()
        .is_some_and(|c| !c.trim().is_empty());
    let delegated = cfg.runtime_mode == "delegated";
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
            label: "访问令牌",
            passed: token,
            detail: if token {
                "server_token 已配置（secret:<ref> 优先）".into()
            } else {
                "server_token 未配置".into()
            },
        },
        SecurityGate {
            id: "client_id",
            label: "显式 client_id",
            passed: client_id_explicit,
            detail: if client_id_explicit {
                "client_id 显式配置".into()
            } else {
                "回退 hwid（同型号 CPU 可能撞号，多网关须显式配置）".into()
            },
        },
        SecurityGate {
            id: "runtime",
            label: "运行方式",
            passed: delegated,
            detail: if delegated {
                "delegated（warden/systemd 已管，rs-iot 只探测）".into()
            } else {
                "managed 尚未落地（RPX 后续期）".into()
            },
        },
    ];
    SecuritySummary {
        all_passed: items.iter().all(|g| g.passed),
        // enable 动作强制 tls / token / runtime（见 lifecycle::gates）；client_id 仅提示。
        blocking: true,
        items,
    }
}

/// 脱敏配置：移除 `server_token`，以 `server_token_configured` 布尔替代。
fn redacted_config(cfg: &NetworkingConfig) -> Value {
    let mut v = serde_json::to_value(cfg).unwrap_or_else(|_| json!({}));
    if let Some(obj) = v.as_object_mut() {
        let configured = obj
            .get("server_token")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        obj.remove("server_token");
        obj.insert("server_token_configured".into(), json!(configured));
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
        description: "经公网子域名访问本机 admin WEB 的控制面编排；隧道权威源在 mole server，rs-iot 只做编排与只读状态。仅当网关无公网 / NAT 后使用。",
        runtime: RuntimeSpec {
            mode: "delegated",
            binary: Some("molec"),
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
                        label: "访问令牌",
                        kind: "secret",
                        required: true,
                        default: None,
                        help: Some("写入走 db/secrets（secret:mole_server_token），绝不回显；留空保持不变"),
                        options: None,
                    },
                    ConfigField {
                        key: "client_id",
                        label: "节点 client_id",
                        kind: "string",
                        required: false,
                        default: None,
                        help: Some("缺省回退 hwid；多网关接同一 server 须显式配置"),
                        options: None,
                    },
                    ConfigField {
                        key: "mapping_name",
                        label: "mappingName",
                        kind: "string",
                        required: false,
                        default: Some(json!("rsiot")),
                        help: Some("子域名前缀：<mapping>-<clientId>.<domain>（隧道名同前缀）"),
                        options: None,
                    },
                ],
            },
            ConfigSection {
                section: "本机",
                fields: vec![
                    ConfigField {
                        key: "client_rest",
                        label: "client REST",
                        kind: "string",
                        required: false,
                        default: Some(json!("127.0.0.1:59870")),
                        help: Some("mole client 内置 REST（无鉴权仅本机，回读 + 自更新透传）"),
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
                        key: "runtime_mode",
                        label: "运行方式",
                        kind: "select",
                        required: false,
                        default: Some(json!("delegated")),
                        help: Some("delegated = warden/systemd 已管，只探测（managed 未落地）"),
                        options: Some(vec!["delegated"]),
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
                        help: Some("保留给 RPX 后续期（随进程启动自动建隧道尚未接线）"),
                        options: None,
                    },
                ],
            },
        ],
        secrets: vec!["server_token"],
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
        assert_eq!(v["panels"][0]["type"], "table");
        assert_eq!(v["runtime"]["mode"], "delegated");
    }

    #[test]
    fn redacted_config_never_exposes_token() {
        let cfg = crate::config::NetworkingConfig {
            server_token: Some("secret:mole_token".into()),
            ..Default::default()
        };
        let v = redacted_config(&cfg);
        assert!(v.get("server_token").is_none(), "明文/ref 都不得出现：{v}");
        assert_eq!(v["server_token_configured"], true);
        assert!(!v.to_string().contains("mole_token"));
        let cfg = crate::config::NetworkingConfig::default();
        assert_eq!(redacted_config(&cfg)["server_token_configured"], false);
    }

    #[test]
    fn security_gates_reflect_config() {
        let cfg = crate::config::NetworkingConfig::default();
        let s = security_gates(&cfg);
        assert!(!s.all_passed);
        assert!(s.blocking, "enable 动作强制 tls/token 门禁");
        assert_eq!(
            s.items.iter().filter(|g| g.passed).count(),
            1,
            "仅 runtime=delegated 通过"
        );

        let cfg = crate::config::NetworkingConfig {
            server_url: Some("https://mole.example".into()),
            server_token: Some("secret:t".into()),
            client_id: Some("gw-1".into()),
            ..Default::default()
        };
        assert!(security_gates(&cfg).all_passed);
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
            config: &cfg,
            hwid: "hw",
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
        assert_eq!(v["client_id"], "hw");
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
