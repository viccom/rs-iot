//! vnt2 组网集成 provider（V2B-13，ADR `docs/decisions/2026-12-26-vnt2-integration.md`）。
//!
//! rs-iot 只做编排壳层（薄委托 `vnt2_web` 本地管理 API）：manifest + 探针
//! （version/instances/info）+ 动作（start/stop/restart/remove 透传）+ 面板
//! （peers/routes/config 透传）+ 日志归一化（V2B-14：`/api/instance/logs`
//! → 日志环 `integration:vnt2`）。组网数据面全在 vnt2_web/vnt-core，rs-iot
//! 不复制配置编辑器（D3/D5）。
//!
//! 契约事实源：`networking/vnt2/docs/web-api.md`（跨仓文字引用；envelope
//! `{code:0,msg,data}`、HTTP 恒 200、401 除外）。需 `lua-http`（reqwest）。

use super::{
    ActionSpec, ConfigField, ConfigSection, Ctx, IntegrationError, IntegrationManifest,
    IntegrationStatus, LogsSpec, PanelSpec, ProbeReport, ProbeSpec, Provider, RuntimeSpec,
    SecurityGate, SecuritySummary,
};
use crate::config::Vnt2Config;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::OnceLock;

/// vnt2 provider 单例（无状态；注册表以 `&'static dyn Provider` 持有）。
pub(crate) static VNT2: Vnt2Provider = Vnt2Provider;

/// vnt2 组网 provider。
pub(crate) struct Vnt2Provider;

/// 集成日志 target（与 manifest `logs.target` 同源）。
const LOG_TARGET: &str = "integration:vnt2";

/// 生效配置（文件 ⊕ lux 覆盖层，field=`vnt2`）。
async fn effective(ctx: &Ctx<'_>) -> Vnt2Config {
    super::read_override_effective(ctx, "vnt2", &ctx.config.vnt2).await
}

#[async_trait]
impl Provider for Vnt2Provider {
    fn id(&self) -> &'static str {
        "vnt2"
    }

    fn manifest(&self) -> &'static IntegrationManifest {
        static MANIFEST: OnceLock<IntegrationManifest> = OnceLock::new();
        MANIFEST.get_or_init(vnt2_manifest)
    }

    async fn status(&self, ctx: &Ctx<'_>) -> IntegrationStatus {
        vnt2_status(ctx, self.manifest()).await
    }

    async fn view(&self, ctx: &Ctx<'_>, panel: &str) -> Result<Value, IntegrationError> {
        let cfg = effective(ctx).await;
        // 无 lua-http（reqwest）时网络面板统一 unavailable（探针/动作同样）。
        #[cfg(not(feature = "lua-http"))]
        {
            let _ = &cfg;
            return match panel {
                "peers" | "routes" | "config" => Ok(json!({
                    "unavailable": "编译未含 lua-http（reqwest），无法访问 vnt2_web",
                    "instance": cfg.instance,
                })),
                other => Err(IntegrationError::NotFound(format!("vnt2/view/{other}"))),
            };
        }
        #[cfg(feature = "lua-http")]
        match panel {
            // 对端列表（实例非 running → 空态而非报错，D3）。
            "peers" => match api_get(&cfg, ctx, "/api/peers").await {
                Ok(v) => Ok(json!({ "peers": v, "instance": cfg.instance })),
                Err(IntegrationError::Rejected {
                    status: 502,
                    code,
                    message,
                    ..
                }) if code == "vnt_not_running" => {
                    Ok(json!({ "peers": [], "unavailable": message, "instance": cfg.instance }))
                }
                Err(error) => Err(error),
            },
            "routes" => match api_get(&cfg, ctx, "/api/routes").await {
                Ok(v) => Ok(json!({ "routes": v, "instance": cfg.instance })),
                Err(IntegrationError::Rejected {
                    status: 502,
                    code,
                    message,
                    ..
                }) if code == "vnt_not_running" => {
                    Ok(json!({ "routes": [], "unavailable": message, "instance": cfg.instance }))
                }
                Err(error) => Err(error),
            },
            // 生效配置 TOML 快照（只读展示；改配置走 vnt2_web UI，D3/D5）。
            "config" => match api_get_text(&cfg, ctx, "/api/instance/config").await {
                Ok(toml_text) => Ok(json!({ "instance": cfg.instance, "config_toml": toml_text })),
                Err(IntegrationError::Rejected {
                    status: 502,
                    code,
                    message,
                    ..
                }) if code == "vnt_not_running" => {
                    Ok(json!({ "unavailable": message, "instance": cfg.instance }))
                }
                Err(error) => Err(error),
            },
            other => Err(IntegrationError::NotFound(format!("vnt2/view/{other}"))),
        }
    }

    async fn config(&self, ctx: &Ctx<'_>) -> Value {
        redacted_config(&effective(ctx).await)
    }

    async fn write_config(&self, ctx: &Ctx<'_>, body: &Value) -> Result<Value, IntegrationError> {
        let cfg = super::write_override(ctx, "vnt2", body, |key| {
            matches!(
                key,
                "enabled" | "web_addr" | "web_token" | "instance" | "probe_secs"
            )
        })
        .await?;
        let vnt2: Vnt2Config =
            serde_json::from_value(cfg).map_err(|e| IntegrationError::Rejected {
                status: 400,
                code: "validation_failed".into(),
                message: format!("配置合并后非法：{e}"),
                details: json!({}),
            })?;
        validate(&vnt2).map_err(|message| IntegrationError::Rejected {
            status: 400,
            code: "validation_failed".into(),
            message,
            details: json!({}),
        })?;
        Ok(json!({
            "status": "ok",
            "config": redacted_config(&vnt2),
            "security": security_gates(&vnt2),
        }))
    }

    async fn run_action(&self, ctx: &Ctx<'_>, action: &str) -> Result<Value, IntegrationError> {
        let cfg = effective(ctx).await;
        validate(&cfg).map_err(|message| IntegrationError::Rejected {
            status: 409,
            code: "action_rejected".into(),
            message,
            details: json!({ "action": action }),
        })?;
        // 未知动作恒 404（manifest 校验；两种构建一致——路由层已按 manifest
        // 404，这里 provider 内再拦一次防直调）。已知动作但无 lua-http → 501。
        if !self
            .manifest()
            .actions
            .iter()
            .any(|a| a.id == action)
        {
            return Err(IntegrationError::NotFound(format!("vnt2/actions/{action}")));
        }
        #[cfg(not(feature = "lua-http"))]
        {
            let _ = &cfg;
            return Err(reject(
                501,
                "not_implemented",
                "动作需 lua-http（reqwest）；当前构建未含",
            ));
        }
        #[cfg(feature = "lua-http")]
        run_action_inner(&cfg, ctx, action).await
    }
}

/// 动作透传（lua-http 构建）。
#[cfg(feature = "lua-http")]
async fn run_action_inner(
    cfg: &Vnt2Config,
    ctx: &Ctx<'_>,
    action: &str,
) -> Result<Value, IntegrationError> {
    let (method, path) = match action {
        "start" => ("POST", "/api/start"),
        "stop" => ("POST", "/api/stop"),
        "restart" => ("POST", "/api/restart"),
        "remove" => ("DELETE", "/api/instance"),
        other => return Err(IntegrationError::NotFound(format!("vnt2/actions/{other}"))),
    };
    let query = Some(("file_name", cfg.instance.as_str()));
    let value = api_request(cfg, ctx, method, path, query).await?;
    tracing::info!(
        target: LOG_TARGET,
        "[audit] vnt2 动作 {action}（instance {}）成功",
        cfg.instance
    );
    Ok(json!({
        "action": action,
        "instance": cfg.instance,
        "summary": format!("vnt2 实例 {} {action} 完成", cfg.instance),
        "result": value,
    }))
}

/// 配置校验（loopback 门禁 + 实例名合法；可行动文案）。
fn validate(cfg: &Vnt2Config) -> Result<(), String> {
    if !super::is_loopback_addr(&cfg.web_addr) {
        return Err(format!(
            "安全门禁：web_addr 非 loopback（{}）；vnt2_web Bearer 是本机管理面凭据，远程组网管理属 vnts2 平台职责",
            cfg.web_addr
        ));
    }
    if cfg.instance.is_empty() || cfg.instance.contains('/') || cfg.instance.contains("..") {
        return Err("instance 非法（vnt2_web 配置文件名，如 default.toml）".into());
    }
    Ok(())
}

/// vnt2_web GET（JSON envelope 解包；`/api/*` 语义见 web-api.md）。
#[cfg(feature = "lua-http")]
async fn api_get(cfg: &Vnt2Config, ctx: &Ctx<'_>, path: &str) -> Result<Value, IntegrationError> {
    api_request(cfg, ctx, "GET", path, None).await
}

/// vnt2_web GET 纯文本（`/api/instance/config` TOML 快照）。
#[cfg(feature = "lua-http")]
async fn api_get_text(
    cfg: &Vnt2Config,
    ctx: &Ctx<'_>,
    path: &str,
) -> Result<String, IntegrationError> {
    let token = resolve_token(cfg, ctx).await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|e| IntegrationError::Rejected {
            status: 500,
            code: "internal_error".into(),
            message: format!("构建 HTTP client 失败: {e}"),
            details: json!({}),
        })?;
    let url = format!("http://{}{path}", cfg.web_addr.trim_end_matches('/'));
    let mut req = client.get(&url);
    if let Some(token) = &token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.map_err(|e| IntegrationError::Rejected {
        status: 502,
        code: "upstream_unreachable".into(),
        message: format!("请求 {url}: {e}"),
        details: json!({}),
    })?;
    let status = resp.status().as_u16();
    if status == 401 {
        return Err(reject(
            502,
            "upstream_auth_failed",
            "vnt2_web 鉴权失败（web_token 无效）",
        ));
    }
    if !resp.status().is_success() {
        return Err(reject(
            502,
            "upstream_error",
            &format!("请求 {url}: HTTP {status}"),
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| reject(502, "upstream_error", &format!("{url} 读响应体: {e}")))?;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

/// 统一 vnt2_web 请求：envelope 解包 + 状态码映射（query 携带 file_name）。
#[cfg(feature = "lua-http")]
async fn api_request(
    cfg: &Vnt2Config,
    ctx: &Ctx<'_>,
    method: &str,
    path: &str,
    query: Option<(&str, &str)>,
) -> Result<Value, IntegrationError> {
    let token = resolve_token(cfg, ctx).await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|e| IntegrationError::Rejected {
            status: 500,
            code: "internal_error".into(),
            message: format!("构建 HTTP client 失败: {e}"),
            details: json!({}),
        })?;
    let mut url = format!("http://{}{path}", cfg.web_addr.trim_end_matches('/'));
    if let Some((key, value)) = query {
        url.push_str(&format!("?{key}={}", urlencode(value)));
    }
    let mut req = match method {
        "POST" => client.post(&url),
        "DELETE" => client.delete(&url),
        _ => client.get(&url),
    };
    if let Some(token) = &token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.map_err(|e| IntegrationError::Rejected {
        status: 502,
        code: "upstream_unreachable".into(),
        message: format!("请求 {url}: {e}"),
        details: json!({}),
    })?;
    let status = resp.status().as_u16();
    if status == 401 {
        return Err(reject(
            502,
            "upstream_auth_failed",
            "vnt2_web 鉴权失败（web_token 无效）",
        ));
    }
    if !resp.status().is_success() {
        return Err(reject(
            502,
            "upstream_error",
            &format!("请求 {url}: HTTP {status}"),
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| reject(502, "upstream_error", &format!("{url} 读响应体: {e}")))?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| reject(502, "upstream_error", &format!("{url} 响应体非 JSON: {e}")))?;
    unwrap_envelope(value, &url)
}

/// envelope 解包：`{code:0,...,data}` → data；`code=-1` → 业务错误（vnt2_web
/// HTTP 恒 200，成败看 code）。「VNT not running」特殊映射（面板空态用）。
#[cfg(feature = "lua-http")]
fn unwrap_envelope(value: Value, url: &str) -> Result<Value, IntegrationError> {
    let is_envelope = value
        .as_object()
        .is_some_and(|obj| obj.contains_key("code"));
    if !is_envelope {
        return Ok(value);
    }
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(-1);
    let msg = value
        .get("msg")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    if code == 0 {
        return Ok(value.get("data").cloned().unwrap_or(Value::Null));
    }
    if msg.contains("not running") || msg.contains("未运行") {
        return Err(reject(
            502,
            "vnt_not_running",
            &format!("vnt2 实例未运行：{msg}"),
        ));
    }
    Err(reject(
        502,
        "upstream_error",
        &format!("请求 {url}: vnt2_web 业务失败（{}）", truncate(&msg, 200)),
    ))
}

fn reject(status: u16, code: &str, message: &str) -> IntegrationError {
    IntegrationError::Rejected {
        status,
        code: code.into(),
        message: message.into(),
        details: json!({}),
    }
}

#[cfg(feature = "lua-http")]
fn truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// 极简 percent-encode（file_name 是受限字符集，只防保留字符）。
#[cfg(feature = "lua-http")]
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 解析 web_token（`secret:<ref>` → lux；字面值原样；未配置且 loopback → None——
/// 对齐 vnt2_web loopback 免 token 语义）。
#[cfg(feature = "lua-http")]
async fn resolve_token(
    cfg: &Vnt2Config,
    ctx: &Ctx<'_>,
) -> Result<Option<String>, IntegrationError> {
    match &cfg.web_token {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(None),
        Some(raw) => crate::db::secrets::resolve_ref(Some(raw.as_str()), ctx.lux)
            .await
            .map_err(|e| reject(500, "internal_error", &format!("web_token 解析失败：{e}")))?
            .filter(|t| !t.trim().is_empty())
            .map(Some)
            .ok_or_else(|| {
                reject(
                    409,
                    "not_configured",
                    "web_token 配置了 secret:<ref> 但 ref 未写入（POST /api/v1/secret/set）",
                )
            }),
    }
}

/// vnt2 组网 provider 清单（动作可用性基线声明；remove 危险动作）。
fn vnt2_manifest() -> IntegrationManifest {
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
        id: "vnt2",
        name: "vnt2 组网客户端",
        mark: "VN",
        category: "网络",
        description: "多站点私有局域网（L3 组网）编排壳层：实例启停/重启、对端与路由面板、实例日志透传；组网数据面全在 vnt2_web（本地管理 API），配置编辑与订阅管理走 vnt2_web UI / vnts2 平台。",
        runtime: RuntimeSpec {
            mode: "remote",
            binary: Some("vnt2_web"),
            detect: Some("/api/version"),
        },
        capabilities: vec!["vpn-mesh", "peers-view", "routes-view"],
        config_schema: vec![ConfigSection {
            section: "连接（vnt2_web）",
            fields: vec![
                ConfigField {
                    key: "enabled",
                    label: "启用功能",
                    kind: "bool",
                    required: false,
                    default: Some(json!(false)),
                    help: Some("功能开关（探针 + 动作）；默认关零出网"),
                    options: None,
                },
                ConfigField {
                    key: "web_addr",
                    label: "vnt2_web 地址",
                    kind: "string",
                    required: false,
                    default: Some(json!("127.0.0.1:19099")),
                    help: Some("vnt2_web 管理面 host:port；必须 loopback（Bearer 是本机管理面凭据）"),
                    options: None,
                },
                ConfigField {
                    key: "web_token",
                    label: "Bearer token",
                    kind: "secret",
                    required: false,
                    default: None,
                    help: Some("vnt2_web --token / VNT_WEB_TOKEN；写入 db/secrets（secret:vnt2_web_token），留空保持不变；loopback 无 token 部署可不配"),
                    options: None,
                },
                ConfigField {
                    key: "instance",
                    label: "编排实例",
                    kind: "string",
                    required: false,
                    default: Some(json!("default.toml")),
                    help: Some("vnt2_web 配置文件名（多实例模型；启停/面板都指向它）"),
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
            ],
        }],
        secrets: vec!["web_token"],
        probes: vec![
            ProbeSpec {
                id: "version",
                kind: "http",
                url: "http://{web_addr}/api/version",
            },
            ProbeSpec {
                id: "instance",
                kind: "http",
                url: "http://{web_addr}/api/instances",
            },
        ],
        // 无 check-update/self-update（ADR D4：vnt2_web 无该接口，升级走发版分发）。
        actions: vec![
            action("start", "启动实例", false, false),
            action("stop", "停止实例", false, false),
            action("restart", "重启实例", false, false),
            action("remove", "移除实例卡片", true, true),
        ],
        panels: vec![
            PanelSpec {
                id: "peers",
                label: "对端",
                kind: "table",
                endpoint: "/api/v1/integrations/{id}/view/peers",
            },
            PanelSpec {
                id: "routes",
                label: "路由",
                kind: "table",
                endpoint: "/api/v1/integrations/{id}/view/routes",
            },
            PanelSpec {
                id: "config",
                label: "生效配置",
                kind: "kv",
                endpoint: "/api/v1/integrations/{id}/view/config",
            },
        ],
        logs: LogsSpec {
            target: LOG_TARGET.to_string(),
        },
    }
}

/// 探针 + 状态聚合（enabled=false 不出网）。
async fn vnt2_status(ctx: &Ctx<'_>, m: &IntegrationManifest) -> IntegrationStatus {
    let cfg = effective(ctx).await;
    let mut probes: Vec<ProbeReport> = Vec::new();
    let mut state = "disabled".to_string();
    let mut summary = "未启用（[vnt2].enabled=false；默认关、零出网）".to_string();
    // version 仅 lua-http 构建赋值：无该 feature 时赋值路径不存在（mut 由
    // probes 同款 cfg_attr 豁免覆盖不到 Option 字段，这里用条件编译统一）。
    #[cfg_attr(not(feature = "lua-http"), expect(unused_mut))]
    let mut version: Option<String> = None;
    let mut configured = cfg.enabled;
    if cfg.enabled {
        if let Err(message) = validate(&cfg) {
            state = "unavailable".into();
            summary = message;
            probes.push(ProbeReport {
                id: "version".to_string(),
                state: "unavailable".into(),
                summary: summary.clone(),
                version: None,
                detail: Value::Null,
            });
        } else {
            configured = true;
            #[cfg(feature = "lua-http")]
            {
                let (ver, instances) = tokio::join!(
                    api_get(&cfg, ctx, "/api/version"),
                    api_get(&cfg, ctx, "/api/instances"),
                );
                match (ver, instances) {
                    (Ok(v), Ok(list)) => {
                        version = v.as_str().map(str::to_string);
                        let (inst_state, inst_summary) = summarize_instances(&list, &cfg.instance);
                        state = inst_state;
                        summary = inst_summary;
                        probes.push(ProbeReport {
                            id: "version".to_string(),
                            state: "ok".into(),
                            summary: format!(
                                "vnt2_web 可达（版本 {}）",
                                version.as_deref().unwrap_or("?")
                            ),
                            version: version.clone(),
                            detail: json!({ "version": version }),
                        });
                        probes.push(ProbeReport {
                            id: "instance".to_string(),
                            state: if state == "running" { "ok" } else { "degraded" }.into(),
                            summary: summary.clone(),
                            version: None,
                            detail: list,
                        });
                    }
                    (Err(error), _) | (_, Err(error)) => {
                        let (code, message) = match &error {
                            IntegrationError::Rejected { code, message, .. } => {
                                (code.clone(), message.clone())
                            }
                            other => ("internal_error".into(), format!("{other:?}")),
                        };
                        state = if code == "upstream_auth_failed" {
                            "auth_failed".into()
                        } else if code == "upstream_unreachable" {
                            "offline".into()
                        } else {
                            "degraded".into()
                        };
                        summary = message.clone();
                        probes.push(ProbeReport {
                            id: "version".to_string(),
                            state: state.clone(),
                            summary: message,
                            version: None,
                            detail: Value::Null,
                        });
                    }
                }
                // 探针顺带归一化实例日志入日志环（V2B-14：vnt2_web 日志是会话级
                // 内存环，落环后与其他集成日志统一检索口径；失败不阻断探针）。
                ingest_instance_logs(&cfg, ctx).await;
            }
            #[cfg(not(feature = "lua-http"))]
            {
                state = "unavailable".into();
                summary = "编译未含 lua-http（reqwest），无法探测 vnt2_web".into();
            }
        }
    }
    IntegrationStatus {
        id: m.id,
        name: m.name,
        mark: m.mark,
        category: m.category,
        description: m.description,
        state,
        summary,
        version,
        latest: None,
        runtime_mode: m.runtime.mode,
        configured,
        capabilities: m.capabilities.clone(),
        probes,
        security: security_gates(&cfg),
        actions: m.actions.clone(),
        panels: m.panels.clone(),
        logs_target: m.logs.target.clone(),
    }
}

/// 实例摘要 → 聚合状态与一行文案（纯函数，单测锁）。
///
/// 编排目标实例（`instance`）决定主状态；running → running，starting → degraded，
/// stopped/缺席 → degraded。清单里其他实例只计数。
#[cfg(feature = "lua-http")]
fn summarize_instances(list: &Value, target: &str) -> (String, String) {
    let items = list.as_array().cloned().unwrap_or_default();
    let total = items.len();
    let mine = items
        .iter()
        .find(|item| item.get("file_name").and_then(Value::as_str) == Some(target));
    let status = mine
        .and_then(|item| item.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("absent");
    let state = match status {
        "running" => "running",
        "starting" => "degraded",
        _ => "degraded",
    };
    let summary = match status {
        "running" => format!("实例 {target} 运行中（vnt2_web 实例共 {total} 个）"),
        "starting" => format!("实例 {target} 启动中（vnt2_web 实例共 {total} 个）"),
        "stopped" => format!("实例 {target} 已停止（vnt2_web 实例共 {total} 个）"),
        _ => format!("实例 {target} 未注册（vnt2_web 实例共 {total} 个）"),
    };
    (state.to_string(), summary)
}

/// 拉取实例日志并归一化入日志环（V2B-14）。
///
/// vnt2 `{level,message,time}` → rs-iot `LogEntry{ts,target,message}`；`time`
/// 是 `HH:MM:SS`（当日），ts 垫当日日期前缀（与日志环 ISO8601 口径对齐的近似）。
/// 失败静默（探针主路径不受影响）。
#[cfg(feature = "lua-http")]
async fn ingest_instance_logs(cfg: &Vnt2Config, ctx: &Ctx<'_>) {
    let Ok(raw) = api_get(cfg, ctx, "/api/instance/logs").await else {
        return;
    };
    let Some(entries) = raw.as_array() else {
        return;
    };
    let today = chrono::Utc::now().format("%Y-%m-%dT").to_string();
    for entry in entries.iter().rev() {
        let level = entry.get("level").and_then(Value::as_str).unwrap_or("INFO");
        let message = entry.get("message").and_then(Value::as_str).unwrap_or("");
        if message.is_empty() {
            continue;
        }
        let time = entry
            .get("time")
            .and_then(Value::as_str)
            .unwrap_or("00:00:00");
        ctx.logs.push(crate::types::LogEntry {
            ts: format!("{today}{time}Z"),
            level: level.to_ascii_uppercase(),
            target: LOG_TARGET.into(),
            message: format!("[{}] {}", cfg.instance, message),
            fields: Default::default(),
        });
    }
}

/// 安全门禁（loopback / token 可选性）。
fn security_gates(cfg: &Vnt2Config) -> SecuritySummary {
    let loopback = super::is_loopback_addr(&cfg.web_addr);
    let items = vec![
        SecurityGate {
            id: "loopback",
            label: "loopback 管理面",
            passed: loopback,
            detail: if loopback {
                "web_addr 为 loopback（Bearer 凭据不出本机）".into()
            } else {
                "web_addr 非 loopback；动作/探针被拒（远程组网管理属 vnts2 平台）".into()
            },
        },
        SecurityGate {
            id: "token",
            label: "Bearer token",
            passed: true,
            detail: if cfg.web_token.is_some() {
                "web_token 已配置（db/secrets）".into()
            } else {
                "web_token 未配置（loopback 无 token 部署合法；--auth-strict 部署必须配置）".into()
            },
        },
    ];
    SecuritySummary {
        all_passed: items.iter().all(|g| g.passed),
        blocking: true,
        items,
    }
}

/// 脱敏配置：移除 `web_token`，以 `web_token_configured` 布尔替代。
fn redacted_config(cfg: &Vnt2Config) -> Value {
    let mut v = serde_json::to_value(cfg).unwrap_or_else(|_| json!({}));
    if let Some(obj) = v.as_object_mut() {
        let configured = obj
            .get("web_token")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        obj.remove("web_token");
        obj.insert("web_token_configured".into(), json!(configured));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integration::Ctx;

    #[test]
    fn manifest_shape_no_update_action() {
        let m = VNT2.manifest();
        assert_eq!(m.id, "vnt2");
        assert_eq!(m.schema_version, 1);
        assert!(m.secrets.contains(&"web_token"));
        // D4：无 check-update/self-update（vnt2_web 无该接口）。
        assert!(!m.actions.iter().any(|a| a.id.contains("update")));
        assert!(m.actions.iter().any(|a| a.id == "start"));
        assert!(m.actions.iter().any(|a| a.id == "remove" && a.danger));
        assert_eq!(m.logs.target, "integration:vnt2");
        assert_eq!(m.panels.len(), 3);
    }

    #[cfg(feature = "lua-http")]
    #[test]
    fn envelope_unwrap_and_error_mapping() {
        assert_eq!(
            unwrap_envelope(json!({"code":0,"msg":"success","data":[1,2]}), "u").unwrap(),
            json!([1, 2])
        );
        // 非 envelope 原样（防御）。
        assert_eq!(unwrap_envelope(json!("raw"), "u").unwrap(), json!("raw"));
        // code=-1 → 业务错误。
        let err =
            unwrap_envelope(json!({"code":-1,"msg":"Config file not found"}), "u").unwrap_err();
        assert!(matches!(
            err,
            IntegrationError::Rejected { status: 502, ref code, .. } if code == "upstream_error"
        ));
        // VNT not running → 专用码（面板空态）。
        let err = unwrap_envelope(json!({"code":-1,"msg":"VNT not running"}), "u").unwrap_err();
        assert!(matches!(
            err,
            IntegrationError::Rejected { status: 502, ref code, .. } if code == "vnt_not_running"
        ));
    }

    #[cfg(feature = "lua-http")]
    #[test]
    fn instance_summary_states() {
        let list = json!([
            {"file_name": "default.toml", "config_name": "d", "status": "running"},
            {"file_name": "other.toml", "config_name": "o", "status": "stopped"}
        ]);
        let (state, summary) = summarize_instances(&list, "default.toml");
        assert_eq!(state, "running");
        assert!(summary.contains("运行中"));
        let list = json!([
            {"file_name": "default.toml", "config_name": "d", "status": "stopped"}
        ]);
        let (state, _) = summarize_instances(&list, "default.toml");
        assert_eq!(state, "degraded");
        // 目标实例缺席。
        let (state, summary) = summarize_instances(&json!([]), "default.toml");
        assert_eq!(state, "degraded");
        assert!(summary.contains("未注册"));
    }

    #[test]
    fn redacted_config_never_exposes_token() {
        let cfg = crate::config::Vnt2Config {
            web_token: Some("secret:vnt2_web_token".into()),
            ..Default::default()
        };
        let v = redacted_config(&cfg);
        assert!(v.get("web_token").is_none());
        assert_eq!(v["web_token_configured"], true);
        assert!(!v.to_string().contains("vnt2_web_token"));
        let cfg = crate::config::Vnt2Config::default();
        assert_eq!(redacted_config(&cfg)["web_token_configured"], false);
    }

    #[test]
    fn security_gates_loopback_enforced() {
        assert!(security_gates(&Vnt2Config::default()).all_passed);
        let bad = Vnt2Config {
            web_addr: "10.0.0.5:19099".into(),
            ..Default::default()
        };
        assert!(!security_gates(&bad).all_passed);
        assert!(!validate(&bad).is_ok(), "非 loopback 拒绝");
    }

    #[cfg(feature = "lua-http")]
    #[test]
    fn urlencode_basic() {
        assert_eq!(urlencode("default.toml"), "default.toml");
        assert_eq!(urlencode("a b"), "a%20b");
    }

    /// 唯一临时 lux（未启用路径不触网，签名需要 client）。
    async fn lux_client(tag: &str) -> lux::EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("vnt2-{tag}-{}", std::process::id()))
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

    /// 缺省关：状态 disabled、探针不出网（web_addr 指黑洞也瞬间返回）。
    #[tokio::test]
    async fn disabled_status_does_not_probe() {
        let cfg = crate::config::AppConfig {
            vnt2: crate::config::Vnt2Config {
                web_addr: "127.0.0.1:9".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let client = lux_client("disabled").await;
        let ring = crate::log_ringbuffer::LogRingBuffer::new(8);
        let ctx = Ctx {
            config: &cfg,
            hwid: "hw",
            lux: &client,
            logs: &ring,
        };
        let started = std::time::Instant::now();
        let status = VNT2.status(&ctx).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(status.state, "disabled");
        assert!(!status.configured);
    }

    /// 未知面板 404；启用后视图/动作走 provider（未配置网络时 502 offline）。
    #[tokio::test]
    async fn view_unknown_panel_and_actions_404() {
        let cfg = crate::config::AppConfig::default();
        let client = lux_client("view").await;
        let ring = crate::log_ringbuffer::LogRingBuffer::new(8);
        let ctx = Ctx {
            config: &cfg,
            hwid: "hw",
            lux: &client,
            logs: &ring,
        };
        assert!(matches!(
            VNT2.view(&ctx, "nope").await,
            Err(IntegrationError::NotFound(_))
        ));
        assert!(matches!(
            VNT2.run_action(&ctx, "nope").await,
            Err(IntegrationError::NotFound(_))
        ));
        // 未知动作在 manifest 校验层也会 404（壳层一致）。
        assert!(crate::integration::action_spec("vnt2", "bogus").is_err());
    }
}
