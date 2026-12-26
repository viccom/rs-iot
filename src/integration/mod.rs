//! 外部集成注册表（V2B-11）：声明式集成清单（manifest）+ 薄聚合层 + 统一 REST 语义。
//!
//! 外部集成是**控制面**外部程序（mole 反代 client / vnt2 VPN / 未来其他）的编排壳层，
//! 与数据面 `plugin/`、`InstConfig`、采样管道无关。本模块只做两件事：
//! 1. **manifest 注册表**：内置 provider 的声明式清单（配置 schema / 探针 / 动作 / 面板 /
//!    日志过滤），前端按清单渲染卡片、配置表单与面板，新增 provider 不改前端壳层；
//! 2. **状态聚合**：把各 provider 的只读状态（P0）汇总成统一 `IntegrationStatus`。
//!
//! 分层：`integration → netop/config/db/log_ringbuffer`；`api::routes_integration` 调本模块
//! 公开面，本模块**不依赖 api**（避免 `api ↔ integration` 模块环）。动作/配置写入在
//! P0 只读阶段统一返回 `NotImplemented`（随 RPX P1 / vnt2 ADR 落地）。
//!
//! 前向兼容：未知 manifest 字段由 serde 忽略；未知面板/动作 id 以 404 拒绝，不整页失败。

use crate::config::AppConfig;
use crate::log_ringbuffer::{LogQuery, LogRingBuffer};
use crate::netop::{self, ProbeReport};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::OnceLock;

/// 集成日志 target 前缀（`integration:<id>`，与既有日志环 / SSE 共用）。
pub const LOG_TARGET_PREFIX: &str = "integration:";

/// 集成日志查询上限（与 `/logs/recent` 同口径）。
const LOGS_LIMIT_MAX: usize = 1000;

/// 运行方式：`managed`（rs-iot 拉起并监督）/ `delegated`（warden/systemd 已管，只探测）/
/// `remote`（只调远端 API）。
#[derive(Debug, Clone, Serialize)]
pub struct RuntimeSpec {
    /// 运行方式。
    pub mode: &'static str,
    /// 二进制名（managed 用；P0 仅展示）。
    pub binary: Option<&'static str>,
    /// 探测端点（展示用）。
    pub detect: Option<&'static str>,
}

/// 配置字段（与数据面插件 schema 同字段词汇：string / secret / number / bool / select /
/// textarea）。
#[derive(Debug, Clone, Serialize)]
pub struct ConfigField {
    /// 配置键。
    pub key: &'static str,
    /// 展示标签。
    pub label: &'static str,
    /// 字段类型（wire 名 `type`）。
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// 是否必填。
    pub required: bool,
    /// 默认值（展示用）。
    pub default: Option<Value>,
    /// 帮助文字。
    pub help: Option<&'static str>,
    /// select 选项。
    pub options: Option<Vec<&'static str>>,
}

/// 配置分段。
#[derive(Debug, Clone, Serialize)]
pub struct ConfigSection {
    /// 分段标题。
    pub section: &'static str,
    /// 字段表。
    pub fields: Vec<ConfigField>,
}

/// 探针声明。
#[derive(Debug, Clone, Serialize)]
pub struct ProbeSpec {
    /// 探针 id。
    pub id: &'static str,
    /// 探测类型（`http` / `process` / `port` …）。
    pub kind: &'static str,
    /// 探测地址模板（`{client_rest}` 等占位由后端替换；仅展示）。
    pub url: &'static str,
}

/// 动作声明（标准动作 + 插件动作；P0 只读阶段 `available=false` 并给出原因）。
#[derive(Debug, Clone, Serialize)]
pub struct ActionSpec {
    /// 动作 id。
    pub id: &'static str,
    /// 按钮文案。
    pub label: &'static str,
    /// 是否需要二次确认。
    pub confirm: bool,
    /// 是否危险动作。
    pub danger: bool,
    /// 当前是否可用（false 时前端禁用并显示 reason）。
    pub available: bool,
    /// 不可用原因。
    pub reason: Option<&'static str>,
}

/// 自定义面板声明（声明式类型；前端构建期内置组件渲染，不加载远端 JS）。
#[derive(Debug, Clone, Serialize)]
pub struct PanelSpec {
    /// 面板 id。
    pub id: &'static str,
    /// 面板标题。
    pub label: &'static str,
    /// 面板类型（`table` / `kv` / `checklist` …）。
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// 数据端点（`{id}` 占位）。
    pub endpoint: &'static str,
}

/// 日志过滤声明。
#[derive(Debug, Clone, Serialize)]
pub struct LogsSpec {
    /// 日志环精确 target（`integration:<id>`）。
    pub target: String,
}

/// 集成清单（设计标准 §6.5.2）。
#[derive(Debug, Clone, Serialize)]
pub struct IntegrationManifest {
    /// 清单 schema 版本。
    pub schema_version: u32,
    /// 稳定 id（kebab-case）。
    pub id: &'static str,
    /// 展示名。
    pub name: &'static str,
    /// 短标记（图标位）。
    pub mark: &'static str,
    /// 分类。
    pub category: &'static str,
    /// 两行描述。
    pub description: &'static str,
    /// 运行方式。
    pub runtime: RuntimeSpec,
    /// 能力标签。
    pub capabilities: Vec<&'static str>,
    /// 配置 schema。
    pub config_schema: Vec<ConfigSection>,
    /// 需存 `db/secrets` 的 key（API 只回「已配置/未配置」）。
    pub secrets: Vec<&'static str>,
    /// 探针声明。
    pub probes: Vec<ProbeSpec>,
    /// 动作声明。
    pub actions: Vec<ActionSpec>,
    /// 自定义面板。
    pub panels: Vec<PanelSpec>,
    /// 日志过滤。
    pub logs: LogsSpec,
}

/// 安全门禁项（P0 仅展示；enable 强制随 RPX P1）。
#[derive(Debug, Clone, Serialize)]
pub struct SecurityGate {
    /// 门禁 id。
    pub id: &'static str,
    /// 展示名。
    pub label: &'static str,
    /// 是否通过。
    pub passed: bool,
    /// 说明。
    pub detail: String,
}

/// 安全门禁汇总。
#[derive(Debug, Clone, Serialize)]
pub struct SecuritySummary {
    /// 全部门禁是否通过。
    pub all_passed: bool,
    /// P0 是否阻断（只读阶段恒 false；写动作落地后按 RPX P2 置 true）。
    pub blocking: bool,
    /// 门禁项。
    pub items: Vec<SecurityGate>,
}

/// 集成状态摘要（`GET /api/v1/integrations` 列表项）。
#[derive(Debug, Clone, Serialize)]
pub struct IntegrationStatus {
    /// 集成 id。
    pub id: &'static str,
    /// 展示名。
    pub name: &'static str,
    /// 短标记。
    pub mark: &'static str,
    /// 分类。
    pub category: &'static str,
    /// 描述。
    pub description: &'static str,
    /// 状态：`running` / `stopped` / `not_configured` / `disabled` / `degraded` /
    /// `offline` / `auth_failed` / `unavailable`。
    pub state: String,
    /// 一行摘要。
    pub summary: String,
    /// 当前版本。
    pub version: Option<String>,
    /// 最新版本（P0 无 check-update，恒 None）。
    pub latest: Option<String>,
    /// 运行方式。
    pub runtime_mode: &'static str,
    /// 是否已配置（必填配置齐套）。
    pub configured: bool,
    /// 能力标签。
    pub capabilities: Vec<&'static str>,
    /// 探针结果。
    pub probes: Vec<ProbeReport>,
    /// 安全门禁。
    pub security: SecuritySummary,
    /// 动作声明（含可用性）。
    pub actions: Vec<ActionSpec>,
    /// 面板声明。
    pub panels: Vec<PanelSpec>,
    /// 日志 target。
    pub logs_target: String,
}

/// 单集成详情（`GET /api/v1/integrations/{id}`）。
#[derive(Debug, Clone, Serialize)]
pub struct IntegrationDetail {
    /// 清单。
    pub manifest: IntegrationManifest,
    /// 状态摘要。
    pub status: IntegrationStatus,
    /// 非敏感配置（secret 以 `<key>_configured` 布尔替代，绝不回显明文）。
    pub config: Value,
}

/// 注册表错误（REST 映射 404 / 501）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrationError {
    /// 未知集成 id / 面板 id。
    NotFound(String),
    /// P0 只读阶段未落地的写动作 / 配置写入。
    NotImplemented(&'static str),
}

/// 聚合上下文（由 API 层构造；避免 integration 反向依赖 api::AppState）。
pub struct Ctx<'a> {
    /// 应用配置。
    pub config: &'a AppConfig,
    /// 网关 hwid（client_id 回退）。
    pub hwid: &'a str,
    /// 配置库客户端（解析 `secret:<ref>`）。
    pub lux: &'a lux::EmbeddedClient,
    /// 日志环（集成日志查询）。
    pub logs: &'a LogRingBuffer,
}

/// 手写 Debug：`EmbeddedClient` 无 Debug；配置含 `server_token`，不以 Debug 整体打印。
impl std::fmt::Debug for Ctx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ctx")
            .field("config", &"AppConfig")
            .field("hwid", &self.hwid)
            .field("lux", &"EmbeddedClient")
            .field("logs", &self.logs)
            .finish()
    }
}

/// 内置 provider 清单（当前仅 mole；vnt2 另立 ADR 后追加）。
pub fn manifests() -> &'static [IntegrationManifest] {
    static MANIFESTS: OnceLock<Vec<IntegrationManifest>> = OnceLock::new();
    MANIFESTS.get_or_init(|| vec![mole_manifest()])
}

/// 按 id 取清单。
pub fn manifest(id: &str) -> Option<&'static IntegrationManifest> {
    manifests().iter().find(|m| m.id == id)
}

/// 列表：逐 provider 聚合状态（P0 仅 mole，按 id 分发；新增 provider 加一支 match）。
pub async fn list(ctx: &Ctx<'_>) -> Vec<IntegrationStatus> {
    let mut out = Vec::new();
    for m in manifests() {
        if let Some(status) = status_for(ctx, m).await {
            out.push(status);
        }
    }
    out
}

/// 详情：清单 + 状态 + 脱敏配置。
pub async fn detail(ctx: &Ctx<'_>, id: &str) -> Result<IntegrationDetail, IntegrationError> {
    let m = manifest(id).ok_or_else(|| IntegrationError::NotFound(id.to_string()))?;
    let status = status_for(ctx, m)
        .await
        .ok_or_else(|| IntegrationError::NotFound(id.to_string()))?;
    Ok(IntegrationDetail {
        manifest: m.clone(),
        status,
        config: redacted_config(&ctx.config.networking),
    })
}

/// 自定义面板数据（P0：`tunnels` → 只读隧道投影；未知面板 404）。
pub async fn view(ctx: &Ctx<'_>, id: &str, panel: &str) -> Result<Value, IntegrationError> {
    let m = manifest(id).ok_or_else(|| IntegrationError::NotFound(id.to_string()))?;
    if !m.panels.iter().any(|p| p.id == panel) {
        return Err(IntegrationError::NotFound(format!("{id}/view/{panel}")));
    }
    match (id, panel) {
        ("mole-reverse-proxy", "tunnels") => {
            let net = netop::snapshot(&ctx.config.networking, ctx.hwid, ctx.lux).await;
            Ok(json!({
                "tunnels": net.tunnels,
                "state": net.state,
                "client_id": net.client_id,
                "mapping_name": net.mapping_name,
            }))
        }
        _ => Err(IntegrationError::NotFound(format!("{id}/view/{panel}"))),
    }
}

/// 集成日志：按 `integration:<id>` 精确 target 查日志环，再按关键字过滤。
pub fn logs(
    ctx: &Ctx<'_>,
    id: &str,
    level: Option<&str>,
    q: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<Value>, IntegrationError> {
    let m = manifest(id).ok_or_else(|| IntegrationError::NotFound(id.to_string()))?;
    let target = format!("{LOG_TARGET_PREFIX}{}", m.id);
    let limit = limit.unwrap_or(200).clamp(1, LOGS_LIMIT_MAX);
    let needle = q
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    Ok(ctx
        .logs
        .query(
            LogQuery {
                level,
                target: Some(&target),
                inst_id: None,
            },
            // 过滤先于 limit：关键字在环内全窗口匹配，再截断（与 /logs/recent 同口径）。
            LOGS_LIMIT_MAX,
        )
        .into_iter()
        .filter(|entry| {
            needle
                .as_deref()
                .is_none_or(|n| entry.message.to_ascii_lowercase().contains(n))
        })
        .take(limit)
        .map(|entry| serde_json::to_value(entry).unwrap_or(Value::Null))
        .collect())
}

/// 写配置：P0 只读阶段统一 501（随 RPX P1 / vnt2 ADR 落地）。
pub fn validate_write_target(id: &str) -> Result<&'static IntegrationManifest, IntegrationError> {
    manifest(id).ok_or_else(|| IntegrationError::NotFound(id.to_string()))
}

async fn status_for(ctx: &Ctx<'_>, m: &IntegrationManifest) -> Option<IntegrationStatus> {
    match m.id {
        "mole-reverse-proxy" => Some(mole_status(ctx, m).await),
        _ => None,
    }
}

async fn mole_status(ctx: &Ctx<'_>, m: &IntegrationManifest) -> IntegrationStatus {
    let net = netop::snapshot(&ctx.config.networking, ctx.hwid, ctx.lux).await;
    let probes = net
        .client
        .clone()
        .into_iter()
        .chain(net.server.clone())
        .collect();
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
        configured: net.configured,
        capabilities: m.capabilities.clone(),
        probes,
        security: security_gates(&ctx.config.networking),
        actions: m.actions.clone(),
        panels: m.panels.clone(),
        logs_target: m.logs.target.clone(),
    }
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

/// 安全门禁（P0 仅展示；TLS / token / 显式 client_id / 委托运行）。
fn security_gates(cfg: &crate::config::NetworkingConfig) -> SecuritySummary {
    let https = cfg
        .server_url
        .as_deref()
        .is_some_and(|u| u.trim().starts_with("https://"));
    let token = cfg
        .server_token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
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
                "server_url 为 https".into()
            } else {
                "server_url 非 https（或未配置）；上公网前必须 TLS".into()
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
        blocking: false,
        items,
    }
}

/// 脱敏配置：移除 `server_token`，以 `server_token_configured` 布尔替代。
fn redacted_config(cfg: &crate::config::NetworkingConfig) -> Value {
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

/// mole 反代 provider 清单（设计标准 §6.5.4；动作在 P0 全部标记不可用）。
fn mole_manifest() -> IntegrationManifest {
    let unavailable =
        |id: &'static str, label: &'static str, confirm: bool, danger: bool| ActionSpec {
            id,
            label,
            confirm,
            danger,
            available: false,
            reason: Some("P0 只读阶段：写动作随 RPX P1 落地"),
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
                        key: "server_url",
                        label: "服务器地址",
                        kind: "string",
                        required: true,
                        default: None,
                        help: Some("mole server 基址，公网必须 https"),
                        options: None,
                    },
                    ConfigField {
                        key: "server_token",
                        label: "访问令牌",
                        kind: "secret",
                        required: true,
                        default: None,
                        help: Some("secret:<ref>（经 db/secrets 解析，绝不回显）"),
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
                        help: Some("子域名前缀：<mapping>-<clientId>.<domain>"),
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
                        help: Some("mole client 内置 REST（无鉴权仅本机，只作回读）"),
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
                        help: Some("delegated = warden/systemd 已管，只探测"),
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
                        help: Some("P0 不生效，保留给 RPX P1"),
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
            unavailable("enable", "启用并建隧道", false, false),
            unavailable("disable", "停用并撤销隧道", true, true),
            unavailable("restart", "重启 client", true, false),
            unavailable("check-update", "检查更新", false, false),
            unavailable("self-update", "自更新", true, true),
        ],
        panels: vec![PanelSpec {
            id: "tunnels",
            label: "隧道",
            kind: "table",
            endpoint: "/api/v1/integrations/{id}/view/tunnels",
        }],
        logs: LogsSpec {
            target: format!("{LOG_TARGET_PREFIX}mole-reverse-proxy"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_mole_and_lookup() {
        let all = manifests();
        assert_eq!(all.len(), 1);
        let m = manifest("mole-reverse-proxy").expect("mole");
        assert_eq!(m.schema_version, 1);
        assert!(m.secrets.contains(&"server_token"));
        assert_eq!(m.panels[0].id, "tunnels");
        assert!(m.actions.iter().all(|a| !a.available), "P0 动作全部不可用");
        assert!(manifest("nope").is_none());
        let v = serde_json::to_value(m).unwrap();
        assert_eq!(v["config_schema"][0]["fields"][1]["type"], "secret");
        assert_eq!(v["panels"][0]["type"], "table");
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
        assert!(!s.all_passed && !s.blocking);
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

    #[tokio::test]
    async fn logs_filter_by_target_and_keyword() {
        let ring = LogRingBuffer::new(16);
        for (target, msg) in [
            ("integration:mole-reverse-proxy", "probe ok"),
            ("integration:mole-reverse-proxy", "probe failed: timeout"),
            ("integration:other", "noise"),
        ] {
            ring.push(crate::types::LogEntry {
                ts: "t".into(),
                level: "INFO".into(),
                target: target.into(),
                message: msg.into(),
                fields: Default::default(),
            });
        }
        let cfg = AppConfig::default();
        let client = lux_test_client().await;
        let ctx = Ctx {
            config: &cfg,
            hwid: "hw",
            lux: &client,
            logs: &ring,
        };
        let all = logs(&ctx, "mole-reverse-proxy", None, None, None).unwrap();
        assert_eq!(all.len(), 2, "按 target 精确过滤：{all:?}");
        let hit = logs(&ctx, "mole-reverse-proxy", None, Some("timeout"), None).unwrap();
        assert_eq!(hit.len(), 1);
        assert!(logs(&ctx, "nope", None, None, None).is_err());
    }

    async fn lux_test_client() -> lux::EmbeddedClient {
        let cfg = AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("integration-{}", std::process::id()))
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
