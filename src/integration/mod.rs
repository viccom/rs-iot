//! 外部集成注册表（V2B-11）：声明式集成清单（manifest）+ 薄聚合层 + 统一 REST 语义。
//!
//! 外部集成是**控制面**外部程序（mole 反代 client / vnt2 VPN / 未来其他）的编排壳层，
//! 与数据面 `plugin/`、`InstConfig`、采样管道无关。本模块只做两件事：
//! 1. **manifest 注册表**：内置 provider 的声明式清单（配置 schema / 探针 / 动作 / 面板 /
//!    日志过滤），前端按清单渲染卡片、配置表单与面板，新增 provider 不改前端壳层；
//! 2. **状态聚合与写路径委托**：把各 provider 的状态汇总成统一 `IntegrationStatus`；
//!    `PUT config` / `POST actions/{action}` 经 [`Provider`] 的 `write_config` / `run_action`
//!    委托到具体 provider（未实现写路径的 provider 由 trait 缺省返回 `NotImplemented`）。
//!
//! 分层：`integration → netop/config/db/log_ringbuffer`；`api::routes_integration` 调本模块
//! 公开面，本模块**不依赖 api**（避免 `api ↔ integration` 模块环）。
//!
//! 前向兼容：未知 manifest 字段由 serde 忽略；未知面板/动作 id 以 404 拒绝，不整页失败。

use crate::config::AppConfig;
use crate::log_ringbuffer::{LogQuery, LogRingBuffer};

pub(crate) mod mole;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use std::sync::OnceLock;

/// 集成日志 target 前缀（`integration:<id>`，与既有日志环 / SSE 共用）。
pub const LOG_TARGET_PREFIX: &str = "integration:";
/// 集成写操作审计日志 target（配置写入 / 动作；与 provider 日志分开，避免污染探针日志）。
pub const AUDIT_TARGET: &str = "integration:audit";

/// 集成日志查询上限（与 `/logs/recent` 同口径）。
const LOGS_LIMIT_MAX: usize = 1000;

/// 单探针报告（REST 直出；`state` 为 provider 词汇的 snake_case 字符串，如
/// `ok` / `offline` / `auth_failed` / `not_configured` / `disabled` / `unavailable`）。
#[derive(Debug, Clone, Serialize)]
pub struct ProbeReport {
    /// 探针 id（如 `client` / `server`）。
    pub id: String,
    /// 探测状态（snake_case）。
    pub state: String,
    /// 一行可读摘要（脱敏：绝不含 token）。
    pub summary: String,
    /// 版本（client 探针可给；其余 None）。
    pub version: Option<String>,
    /// 上游原始响应的有界子集（调试/面板用；不含凭据）。
    pub detail: Value,
}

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

/// 动作声明（标准动作 + 插件动作；`available=false` 时由 provider 给出原因）。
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

/// 安全门禁项（provider 强制执行；前端据此提示）。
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
    /// 是否阻断（mole 写动作会强制 TLS / token 等门禁）。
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
    /// 最新版本（check-update 动作结果尚未回填，当前恒 None）。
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
    /// 非敏感生效配置（文件 ⊕ 运行时覆盖层；secret 以 `<key>_configured` 布尔替代）。
    pub config: Value,
}

/// 注册表错误（REST 映射：NotFound→404、NotImplemented→501、Rejected→携带的状态码）。
#[derive(Debug, Clone, PartialEq)]
pub enum IntegrationError {
    /// 未知集成 id / 面板 id / 动作 id。
    NotFound(String),
    /// provider 未实现写路径（vnt2 等 P0 只读 provider）。
    NotImplemented(&'static str),
    /// 业务拒绝 / 上游失败：`status` 为 HTTP 码（409 门禁与前置、502 上游、400 校验），
    /// `code` 供前端分支，`details` 平铺进 `error` 对象（绝不含凭据）。
    Rejected {
        /// HTTP 状态码。
        status: u16,
        /// 错误码（`validation_failed` / `action_rejected` / `action_unavailable` /
        /// `not_configured` / `upstream_unreachable` / `upstream_auth_failed` /
        /// `upstream_error` / `internal_error`）。
        code: String,
        /// 可读文案。
        message: String,
        /// 附加明细。
        details: Value,
    },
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

/// 集成 provider 契约：一个外部程序 = 一份 manifest + 状态 + 面板 + 脱敏配置 + 写路径。
///
/// 注册表只认本 trait——新增 vnt2 等集成只需实现 provider 并在 [`providers`] 追加一行，
/// 壳层（卡片 / 配置表单 / 日志 / 404 / 501）零改动；只读 provider 不实现 `write_config` /
/// `run_action` 即可（trait 缺省返回 `NotImplemented` → REST 501）。
#[async_trait]
pub trait Provider: Send + Sync {
    /// 集成 id（= manifest.id）。
    fn id(&self) -> &'static str;
    /// 声明式清单（进程内不可变）。
    fn manifest(&self) -> &'static IntegrationManifest;
    /// 当前只读状态（含探针与安全门禁；探针失败不得返回 Err，映射进 `probes[].state`）。
    async fn status(&self, ctx: &Ctx<'_>) -> IntegrationStatus;
    /// 自定义面板数据（未知面板 → `NotFound`）。
    async fn view(&self, ctx: &Ctx<'_>, panel: &str) -> Result<Value, IntegrationError>;
    /// 非敏感生效配置（secret 只以 `*_configured` 布尔出现，绝不回显明文/ref）。
    async fn config(&self, ctx: &Ctx<'_>) -> Value;

    /// 写配置（P1）：body 为 manifest `config_schema` 字段子集 + secret 字段（明文只写
    /// 不回显）。缺省 501（P0 只读 provider）。
    async fn write_config(&self, _ctx: &Ctx<'_>, _body: &Value) -> Result<Value, IntegrationError> {
        Err(IntegrationError::NotImplemented("config write"))
    }

    /// 执行动作（P1）：动作 id 已由路由层按 manifest 校验存在；不可用 / 前置不满足
    /// 返回 `Rejected{409, action_unavailable|action_rejected}`。缺省 501。
    async fn run_action(&self, _ctx: &Ctx<'_>, _action: &str) -> Result<Value, IntegrationError> {
        Err(IntegrationError::NotImplemented("action"))
    }
}

/// 按 id 取动作声明（路由层用于 404）。
pub fn action_spec(id: &str, action: &str) -> Result<&'static ActionSpec, IntegrationError> {
    let m = manifest(id).ok_or_else(|| IntegrationError::NotFound(id.to_string()))?;
    m.actions
        .iter()
        .find(|a| a.id == action)
        .ok_or_else(|| IntegrationError::NotFound(format!("{id}/actions/{action}")))
}

/// 内置 provider 注册表（当前仅 mole；vnt2 另立 ADR 后追加）。
///
/// 进程级不可变单例（`OnceLock`，无复位需求）——登记见 `docs/architecture.md` §四。
pub fn providers() -> &'static [&'static dyn Provider] {
    static PROVIDERS: OnceLock<[&'static dyn Provider; 1]> = OnceLock::new();
    PROVIDERS.get_or_init(|| [&mole::MOLE])
}

/// 按 id 取 provider。
pub fn provider(id: &str) -> Option<&'static dyn Provider> {
    providers().iter().copied().find(|p| p.id() == id)
}

/// 按 id 取清单。
pub fn manifest(id: &str) -> Option<&'static IntegrationManifest> {
    provider(id).map(Provider::manifest)
}

/// 列表：逐 provider 聚合状态。
pub async fn list(ctx: &Ctx<'_>) -> Vec<IntegrationStatus> {
    let mut out = Vec::new();
    for p in providers() {
        out.push(p.status(ctx).await);
    }
    out
}

/// 详情：清单 + 状态 + 脱敏配置。
pub async fn detail(ctx: &Ctx<'_>, id: &str) -> Result<IntegrationDetail, IntegrationError> {
    let p = provider(id).ok_or_else(|| IntegrationError::NotFound(id.to_string()))?;
    let status = p.status(ctx).await;
    Ok(IntegrationDetail {
        manifest: p.manifest().clone(),
        status,
        config: p.config(ctx).await,
    })
}

/// 自定义面板数据（委托 provider；未知面板由 provider 判 404）。
pub async fn view(ctx: &Ctx<'_>, id: &str, panel: &str) -> Result<Value, IntegrationError> {
    let p = provider(id).ok_or_else(|| IntegrationError::NotFound(id.to_string()))?;
    p.view(ctx, panel).await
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
                level_exact: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lookup_via_provider_trait() {
        assert_eq!(providers().len(), 1);
        assert_eq!(providers()[0].id(), "mole-reverse-proxy");
        let m = manifest("mole-reverse-proxy").expect("mole");
        assert_eq!(m.id, providers()[0].manifest().id);
        assert!(provider("nope").is_none());
        assert!(manifest("nope").is_none());
        assert!(action_spec("nope", "enable").is_err());
        assert!(action_spec("mole-reverse-proxy", "bogus").is_err());
        assert!(action_spec("mole-reverse-proxy", "enable").is_ok());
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
