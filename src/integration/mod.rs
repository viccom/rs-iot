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
pub(crate) mod vnt2;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};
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
    /// 应用配置（可热替换快照；Arc 克隆零成本）。
    pub config: std::sync::Arc<AppConfig>,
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

// ---------- 通用覆盖层 helper（V2B-13 起 provider 共用；mole 专属逻辑仍在 netop::config） ----------

/// 读指定集成的 lux `integration_config` 覆盖层（`Ok(None)` = 未配置/坏值，回退文件配置）。
///
/// netop::config::load_override 的泛化版（mole 专属逻辑留原处；vnt2 等 provider 走本函数）。
async fn load_override(
    lux: &lux::EmbeddedClient,
    field: &str,
) -> Result<Option<serde_json::Map<String, Value>>, String> {
    let v = lux
        .execute_value("HGET", &[crate::netop::config::HASH, field])
        .await
        .map_err(|e| format!("读取 integration_config[{field}] 失败：{e}"))?;
    let Some(raw) = crate::db::embedded_to_string_allow_empty(v) else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        other => {
            tracing::warn!(target: AUDIT_TARGET, "integration_config[{field}] 非对象，忽略: {other:?}");
            Ok(None)
        }
    }
}

/// 生效配置（文件 ⊕ 覆盖层，字段级替换；显式 `null` 清空 Option）。
///
/// `file` 为该 provider 的文件配置序列化基线（如 `ctx.config.vnt2`）。
pub(crate) async fn read_override_effective<T: serde::de::DeserializeOwned + Serialize + Clone>(
    ctx: &Ctx<'_>,
    field: &str,
    file: &T,
) -> T {
    let over = match load_override(ctx.lux, field).await {
        Ok(Some(over)) => over,
        Ok(None) => return file.clone(),
        Err(e) => {
            tracing::warn!(target: AUDIT_TARGET, "integration_config[{field}] 读取失败，回退文件配置: {e}");
            return file.clone();
        }
    };
    let Ok(Value::Object(base)) = serde_json::to_value(file) else {
        return file.clone();
    };
    let mut merged = base;
    for (key, value) in over {
        merged.insert(key, value);
    }
    match serde_json::from_value(Value::Object(merged)) {
        Ok(cfg) => cfg,
        Err(e) => {
            tracing::warn!(target: AUDIT_TARGET, "integration_config[{field}] 合并失败，回退文件配置: {e}");
            file.clone()
        }
    }
}

/// 写覆盖层（字段子集 + secret 落 `db/secrets`），返回合并后的生效配置 JSON。
///
/// - `allowed(key)` 判定该 key 是否为 provider 的配置字段（未知键拒绝，防拼写静默失效）；
///   接收**原始键**（含 `clear_` 前缀）——调用方须显式列出 `clear_<secret>`，
///   `clear_enabled` 这类不存在的清空形态不会被静默写进覆盖层；
/// - secret 字段 `web_token`：字面明文只写不回显（固定 ref `secret:<field>_<key>`），
///   留空保持，`clear_web_token:true` / `null` 清除；
/// - `validate_effective` 对**合并后的生效配置**做业务校验，**先于任何写盘**：
///   400 请求不得产生 secret / 覆盖层副作用（此前先写后校验，一次被拒的 PUT
///   会把集成打进坏配置态且 secret 已落库）。
pub(crate) async fn write_override(
    ctx: &Ctx<'_>,
    field: &str,
    body: &Value,
    allowed: impl Fn(&str) -> bool,
    validate_effective: impl FnOnce(&Value) -> Result<(), IntegrationError>,
) -> Result<Value, IntegrationError> {
    let Value::Object(patch) = body else {
        return Err(IntegrationError::Rejected {
            status: 400,
            code: "validation_failed".into(),
            message: "body 必须是 JSON 对象（配置字段子集）".into(),
            details: json!({}),
        });
    };
    // 未知键先拒（防拼写错误静默失效）。allowed 看原始键：`clear_` 形态
    // 必须由调用方显式列入白名单，不能靠剥前缀放行。
    for key in patch.keys() {
        if !allowed(key) {
            return Err(IntegrationError::Rejected {
                status: 400,
                code: "validation_failed".into(),
                message: format!("未知配置键 {key:?}"),
                details: json!({}),
            });
        }
    }
    // 组装覆盖层（基于现值做字段级替换）。
    let mut over = load_override(ctx.lux, field)
        .await
        .map_err(|e| IntegrationError::Rejected {
            status: 500,
            code: "internal_error".into(),
            message: e,
            details: json!({}),
        })?
        .unwrap_or_default();
    // secret 暂存（全部校验通过才落库）。
    let mut secret_set: Option<String> = None;
    let mut secret_clear = false;
    for (key, value) in patch {
        match key.as_str() {
            "web_token" => match value {
                Value::String(s) if !s.trim().is_empty() => {
                    if secret_clear {
                        return Err(validation("web_token 与 clear_web_token=true 不能同时提供"));
                    }
                    secret_set = Some(s.trim().to_string());
                    over.insert(
                        "web_token".into(),
                        Value::String("secret:vnt2_web_token".into()),
                    );
                }
                Value::String(_) => {}
                Value::Null => {
                    if secret_set.is_some() {
                        return Err(validation("web_token 不能同时提供明文与 null"));
                    }
                    secret_clear = true;
                    over.insert("web_token".into(), Value::Null);
                }
                other => return Err(validation(format!("web_token 类型非法：{other}"))),
            },
            "clear_web_token" => match value {
                Value::Bool(true) => {
                    if secret_set.is_some() {
                        return Err(validation("web_token 与 clear_web_token=true 不能同时提供"));
                    }
                    secret_clear = true;
                    over.insert("web_token".into(), Value::Null);
                }
                Value::Bool(false) => {}
                other => return Err(validation(format!("clear_web_token 类型非法：{other}"))),
            },
            _ => {
                over.insert(key.clone(), value.clone());
            }
        }
    }
    // 合并文件配置得生效值（供 provider 二次校验）。
    let effective = {
        let file = match field {
            "vnt2" => serde_json::to_value(&ctx.config.vnt2)
                .map_err(|e| internal(format!("文件配置序列化失败：{e}")))?,
            other => return Err(internal(format!("write_override 未支持集成 {other}"))),
        };
        let mut merged = file;
        for (key, value) in &over {
            merged[key] = value.clone();
        }
        merged
    };
    // 业务校验先于写盘：合并后的配置非法 → 400 且 secret/overlay 均未动。
    validate_effective(&effective)?;
    // 落 secret（先）与覆盖层（后）；覆盖层写失败时回滚 secret（避免 500 副作用）。
    const SECRET_REF: &str = "secret:vnt2_web_token";
    let old_secret = crate::db::secrets::get(ctx.lux, SECRET_REF)
        .await
        .ok()
        .flatten();
    if secret_clear {
        crate::db::secrets::del(ctx.lux, SECRET_REF)
            .await
            .map_err(|e| internal(format!("清除 web_token 失败：{e}")))?;
    }
    if let Some(plain) = &secret_set {
        crate::db::secrets::set(ctx.lux, SECRET_REF, plain)
            .await
            .map_err(|e| internal(format!("web_token 写入 secrets 失败：{e}")))?;
    }
    let field_count = over.len();
    let raw = serde_json::to_string(&Value::Object(over))
        .map_err(|e| internal(format!("覆盖层序列化失败：{e}")))?;
    if let Err(error) =
        crate::db::execute_write(ctx.lux, "HSET", &[crate::netop::config::HASH, field, &raw]).await
    {
        restore_secret(ctx.lux, SECRET_REF, old_secret).await;
        return Err(internal(format!("integration_config 写入失败：{error}")));
    }
    tracing::info!(
        target: AUDIT_TARGET,
        "[audit] integration={field} config 写入（覆盖层 {field_count} 字段；secret 不落日志）"
    );
    Ok(effective)
}

/// 把 secret 恢复到写入前值（`None` = 原先未配置 → 删除）。
async fn restore_secret(lux: &lux::EmbeddedClient, reference: &str, old: Option<String>) {
    let result = match old {
        Some(value) => crate::db::secrets::set(lux, reference, &value).await,
        None => crate::db::secrets::del(lux, reference).await,
    };
    if let Err(error) = result {
        tracing::warn!(
            target: AUDIT_TARGET,
            "secret 回滚 {reference} 失败: {error}"
        );
    }
}

fn validation(message: impl Into<String>) -> IntegrationError {
    IntegrationError::Rejected {
        status: 400,
        code: "validation_failed".into(),
        message: message.into(),
        details: json!({}),
    }
}

fn internal(message: impl Into<String>) -> IntegrationError {
    IntegrationError::Rejected {
        status: 500,
        code: "internal_error".into(),
        message: message.into(),
        details: json!({}),
    }
}

/// `host:port` / `http://host:port/...` 是否指向 loopback 管理面（vnt2 门禁用）。
///
/// 只认**精确**的 loopback 主机：`localhost`（大小写不敏感）或可解析为
/// `IpAddr::is_loopback()` 的字面量（`127.0.0.1`、`[::1]`、`::1`）。不做
/// `127.` 前缀匹配（`127.evil.com` 会被 DNS 解析到任意主机），也拒绝
/// userinfo（`127.0.0.1@evil.com` 的实际主机是 `evil.com`）——Bearer 是本机
/// 管理面凭据，误判即凭据外泄。带端口的 IPv6 必须用方括号（与 reqwest 口径
/// 一致），裸 IPv6 字面量（`::1`）按 loopback 接受。
pub(crate) fn is_loopback_addr(addr: &str) -> bool {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return false;
    }
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    // userinfo 一律拒绝：`127.0.0.1@evil.com` 的主机是 evil.com。
    if authority.contains('@') {
        return false;
    }
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        // `[::1]` 或 `[::1]:port`；`]` 后只允许空或 `:port`。
        match bracketed.split_once(']') {
            Some((host, tail))
                if tail.is_empty()
                    || (tail.starts_with(':')
                        && tail.len() > 1
                        && tail[1..].bytes().all(|b| b.is_ascii_digit())) =>
            {
                host
            }
            _ => return false,
        }
    } else if authority.matches(':').count() > 1 {
        // 裸 IPv6 字面量（如 `::1`）；带端口的 IPv6 必须用方括号。
        authority
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                host
            }
            _ => authority,
        }
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// 内置 provider 注册表（当前仅 mole；vnt2 另立 ADR 后追加）。
///
/// 进程级不可变单例（`OnceLock`，无复位需求）——登记见 `docs/architecture.md` §四。
pub fn providers() -> &'static [&'static dyn Provider] {
    static PROVIDERS: OnceLock<[&'static dyn Provider; 2]> = OnceLock::new();
    PROVIDERS.get_or_init(|| [&mole::MOLE, &vnt2::VNT2])
}

/// 按 id 取 provider。
pub fn provider(id: &str) -> Option<&'static dyn Provider> {
    providers().iter().copied().find(|p| p.id() == id)
}

/// 按 id 取清单。
pub fn manifest(id: &str) -> Option<&'static IntegrationManifest> {
    provider(id).map(Provider::manifest)
}

/// 列表：并发聚合各 provider 状态（避免串行叠加探针超时：mole 最长 ~8s +
/// vnt2 最长 ~10s；并发后取最大而不是求和，输出顺序保持注册表顺序）。
pub async fn list(ctx: &Ctx<'_>) -> Vec<IntegrationStatus> {
    futures_util::future::join_all(providers().iter().map(|p| p.status(ctx))).await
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
        assert_eq!(providers().len(), 2);
        assert_eq!(providers()[0].id(), "mole-reverse-proxy");
        // V2B-13：vnt2 provider 注册（第二个集成）。
        assert_eq!(providers()[1].id(), "vnt2");
        let m = manifest("vnt2").expect("vnt2");
        assert_eq!(m.id, "vnt2");
        assert!(action_spec("vnt2", "start").is_ok());
        assert!(
            !action_spec("vnt2", "check-update").is_ok(),
            "D4：无更新动作"
        );
        let m = manifest("mole-reverse-proxy").expect("mole");
        assert_eq!(m.id, providers()[0].manifest().id);
        assert!(provider("nope").is_none());
        assert!(manifest("nope").is_none());
        assert!(action_spec("nope", "enable").is_err());
        assert!(action_spec("mole-reverse-proxy", "bogus").is_err());
        assert!(action_spec("mole-reverse-proxy", "enable").is_ok());
    }

    /// loopback 门禁只认精确主机：`127.` 前缀域名与 userinfo 都不算 loopback
    /// （Bearer 是本机管理面凭据，误判即外泄）。
    #[test]
    fn loopback_addr_exact_match_only() {
        for ok in [
            "127.0.0.1:19099",
            "localhost:19099",
            "LOCALHOST:19099",
            "[::1]:19099",
            "[::1]",
            "::1",
            "http://127.0.0.1:59880/api/version",
            "https://localhost:443/x",
        ] {
            assert!(is_loopback_addr(ok), "{ok:?} 应判 loopback");
        }
        for bad in [
            "127.evil.com:80",
            "127.0.0.1@evil.com:8080",
            "localhost.evil.com:80",
            "10.0.0.1:19099",
            "0.0.0.0:19099",
            "[::1]evil",
            "[::1]:",
            "",
            "   ",
        ] {
            assert!(!is_loopback_addr(bad), "{bad:?} 不应判 loopback");
        }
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
            config: std::sync::Arc::new(cfg.clone()),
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
