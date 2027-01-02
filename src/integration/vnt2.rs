//! vnt2 组网集成 provider（V2B-13，ADR `docs/decisions/2026-12-26-vnt2-integration.md`）。
//!
//! rs-iot 只做编排壳层（薄委托 `vnt2_web` 本地管理 API）：manifest + 探针
//! （version/instances/info）+ 动作（start/stop/restart/remove 透传）+ 面板
//! （peers/routes/config 透传）+ 日志归一化（V2B-14：`/api/instance/logs`
//! → 日志环 `integration:vnt2`）。组网数据面全在 vnt2_web/vnt-core，rs-iot
//! 不复制配置编辑器（D3/D5）。
//!
//! 契约事实源：`networking/vnt2/docs/web-api.md`（跨仓文字引用；envelope
//! `{code:0,msg,data}`、HTTP 恒 200、401 除外）。提取器口径（`vnt-web/src/
//! service_http.rs`，2026-12-26 对真机 2.0.12 实测）：`start/stop/restart` 是
//! `Json<FileReq>`（必须 JSON body，query-only 会被 415 拒），`peers/routes/
//! logs/config` 与 `remove` 是 `Query<FileReq>`（缺 `file_name` 即 400）。
//! 需 `lua-http`（reqwest）。

use super::{
    ActionSpec, ConfigField, ConfigSection, Ctx, IntegrationError, IntegrationManifest,
    IntegrationStatus, LogsSpec, PanelSpec, ProbeReport, ProbeSpec, Provider, RuntimeSpec,
    SecurityGate, SecuritySummary,
};
use crate::config::Vnt2Config;
use async_trait::async_trait;
use serde_json::{json, Value};
#[cfg(feature = "lua-http")]
use std::collections::{HashSet, VecDeque};
#[cfg(feature = "lua-http")]
use std::sync::Mutex;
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
        // 默认关零出网（ADR §3）：enabled=false 时面板只回空态，不访问 vnt2_web。
        if !cfg.enabled {
            return match panel {
                "peers" | "routes" | "config" => Ok(json!({
                    "unavailable": "未启用（[vnt2].enabled=false；默认关零出网）",
                    "instance": cfg.instance,
                })),
                other => Err(IntegrationError::NotFound(format!("vnt2/view/{other}"))),
            };
        }
        // 门禁与探针/动作同口径：非法配置（非 loopback / 非法 instance）不访问上游，
        // 避免带 Bearer 凭据打到非本机地址。
        if let Err(message) = validate(&cfg) {
            return match panel {
                "peers" | "routes" | "config" => Ok(json!({
                    "unavailable": message,
                    "instance": cfg.instance,
                })),
                other => Err(IntegrationError::NotFound(format!("vnt2/view/{other}"))),
            };
        }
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
            "peers" => match api_get_instance(&cfg, ctx, "/api/peers").await {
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
            "routes" => match api_get_instance(&cfg, ctx, "/api/routes").await {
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
            "config" => match api_get_instance(&cfg, ctx, "/api/instance/config").await {
                // 真实契约：`{"code":0,"msg":"success","data":"<TOML 文本>"}`——data 是
                // envelope 内的 JSON 字符串，解包后才是 TOML 文本（不能把整段 envelope
                // 当 TOML 返回）。
                Ok(value) => match value.as_str() {
                    Some(toml_text) => Ok(json!({
                        "instance": cfg.instance,
                        "config_toml": toml_text,
                    })),
                    None => Err(reject(
                        502,
                        "upstream_error",
                        "vnt2_web /api/instance/config 的 data 非字符串",
                    )),
                },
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
        let bad_request = |message: String| IntegrationError::Rejected {
            status: 400,
            code: "validation_failed".into(),
            message,
            details: json!({}),
        };
        let cfg = super::write_override(
            ctx,
            "vnt2",
            body,
            // 白名单看原始键：`clear_web_token` 显式列入；`clear_enabled` 这类
            // 不存在的清空形态拒绝（不靠剥前缀放行）。
            |key| {
                matches!(
                    key,
                    "enabled"
                        | "web_addr"
                        | "web_token"
                        | "clear_web_token"
                        | "instance"
                        | "probe_secs"
                )
            },
            // 校验在 write_override 内**先于写盘**：400 请求零副作用。
            |effective| {
                let vnt2: Vnt2Config = serde_json::from_value(effective.clone())
                    .map_err(|e| bad_request(format!("配置合并后非法：{e}")))?;
                validate(&vnt2).map_err(bad_request)
            },
        )
        .await?;
        // write_override 已校验合并结果；保留错误映射以防未来放宽校验。
        let vnt2: Vnt2Config =
            serde_json::from_value(cfg).map_err(|e| bad_request(format!("配置合并后非法：{e}")))?;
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
        if !self.manifest().actions.iter().any(|a| a.id == action) {
            return Err(IntegrationError::NotFound(format!("vnt2/actions/{action}")));
        }
        // 默认关零出网（ADR §3）：关闭态不执行任何动作（含 start/stop/restart/remove）。
        if !cfg.enabled {
            return Err(IntegrationError::Rejected {
                status: 409,
                code: "action_rejected".into(),
                message: "功能未启用（[vnt2].enabled=false）；先保存配置启用".into(),
                details: json!({ "action": action }),
            });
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
    // vnt2_web 契约（vnt-web/src/service_http.rs）：start/stop/restart 用
    // `Json<FileReq>`（必须 JSON body，缺 Content-Type 即 415）；remove 用
    // `Query<FileReq>`。按真实提取器分别组装请求，query-only 的 POST 会被拒。
    let (method, path, json_body) = match action {
        "start" => ("POST", "/api/start", true),
        "stop" => ("POST", "/api/stop", true),
        "restart" => ("POST", "/api/restart", true),
        "remove" => ("DELETE", "/api/instance", false),
        other => return Err(IntegrationError::NotFound(format!("vnt2/actions/{other}"))),
    };
    let value = if json_body {
        let body = json!({ "file_name": cfg.instance });
        api_request(cfg, ctx, method, path, None, Some(&body)).await?
    } else {
        api_request(
            cfg,
            ctx,
            method,
            path,
            Some(("file_name", cfg.instance.as_str())),
            None,
        )
        .await?
    };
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

/// 规范化 `web_addr` 为本机 HTTP 基址（`host:port` 或 `http://host:port`）。
///
/// vnt2_web 本地管理面只提供明文 HTTP 且地址只到 host:port：接受可选的
/// `http://` 前缀（与 `netop::builtin_http_addr` 同习惯），拒绝 `https://` 与
/// 路径/查询——否则 `api_request` 会拼出 `http://http://…` 或把路径叠进 API 前缀。
fn normalize_web_addr(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err("web_addr 不能为空且不含空白（vnt2_web 管理面 host:port）".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Err("web_addr 仅支持 http:// 或 host:port（vnt2_web 本地管理面无 TLS）".into());
    }
    let without_scheme = if lower.starts_with("http://") {
        &trimmed["http://".len()..]
    } else {
        trimmed
    };
    let addr = without_scheme.trim_end_matches('/');
    if addr.is_empty() || addr.contains(['/', '?', '#']) {
        return Err("web_addr 须为 host:port（不能带路径、查询或片段）".into());
    }
    Ok(addr.to_string())
}

/// 配置校验（loopback 门禁 + 实例名合法；可行动文案）。
fn validate(cfg: &Vnt2Config) -> Result<(), String> {
    let web_addr = normalize_web_addr(&cfg.web_addr)?;
    if !super::is_loopback_addr(&web_addr) {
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
    api_request(cfg, ctx, "GET", path, None, None).await
}

/// vnt2_web GET（按 `file_name` 定位实例；peers/routes/config/logs 契约要求 query）。
#[cfg(feature = "lua-http")]
async fn api_get_instance(
    cfg: &Vnt2Config,
    ctx: &Ctx<'_>,
    path: &str,
) -> Result<Value, IntegrationError> {
    api_request(
        cfg,
        ctx,
        "GET",
        path,
        Some(("file_name", cfg.instance.as_str())),
        None,
    )
    .await
}

/// 统一 vnt2_web 请求：envelope 解包 + 状态码映射（query 携带 file_name；
/// `body` 供 `Json<FileReq>` 契约的 POST 动作使用）。
#[cfg(feature = "lua-http")]
async fn api_request(
    cfg: &Vnt2Config,
    ctx: &Ctx<'_>,
    method: &str,
    path: &str,
    query: Option<(&str, &str)>,
    body: Option<&Value>,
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
    // validate 已规范化；这里再兜底一次（直接调用 api_request 时也不拼出双 scheme）。
    let web_addr = normalize_web_addr(&cfg.web_addr)
        .unwrap_or_else(|_| cfg.web_addr.trim().trim_end_matches('/').to_string());
    let mut url = format!("http://{web_addr}{path}");
    if let Some((key, value)) = query {
        url.push_str(&format!("?{key}={}", urlencode(value)));
    }
    let mut req = match method {
        "POST" => client.post(&url),
        "DELETE" => client.delete(&url),
        _ => client.get(&url),
    };
    if let Some(body) = body {
        req = req.json(body);
    }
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
    // 响应体上限 1 MiB（peers/routes/logs/config 都是小 JSON；防异常上游打爆内存）。
    let bytes = crate::netop::read_body_limited(resp, crate::netop::MAX_UPSTREAM_BODY)
        .await
        .map_err(|e| reject(502, "upstream_error", &format!("{url} {e}")))?;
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
    // configured = 必填配置齐套（loopback web_addr + 合法 instance），与 enabled
    // 无关：enabled=false 时卡片应显示「已配置但未启用」，而不是伪装成未配置。
    let validation = validate(&cfg);
    let configured = validation.is_ok();
    if cfg.enabled {
        if let Err(message) = validation {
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
            #[cfg(feature = "lua-http")]
            {
                let (ver, instances) = tokio::join!(
                    api_get(&cfg, ctx, "/api/version"),
                    api_get(&cfg, ctx, "/api/instances"),
                );
                let failure = match (ver, instances) {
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
                        None
                    }
                    // 失败探针按真实来源标注（此前 instances 失败也记成 version）。
                    (Err(error), _) => Some(("version", error)),
                    (Ok(_), Err(error)) => Some(("instance", error)),
                };
                if let Some((probe_id, error)) = failure {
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
                        id: probe_id.to_string(),
                        state: state.clone(),
                        summary: message,
                        version: None,
                        detail: Value::Null,
                    });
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
/// 失败静默（探针主路径不受影响）。**按 (instance,time,level,message) 去重**：
/// status 每次轮询都会拉最近 50 条会话日志，不去重会把同一批反复灌入日志环
/// （容量 2000，很快挤掉真实日志）；保留最近 512 个键，超限逐出最旧。
#[cfg(feature = "lua-http")]
async fn ingest_instance_logs(cfg: &Vnt2Config, ctx: &Ctx<'_>) {
    let Ok(raw) = api_get_instance(cfg, ctx, "/api/instance/logs").await else {
        return;
    };
    let Some(entries) = raw.as_array() else {
        return;
    };
    let today = chrono::Utc::now().format("%Y-%m-%dT").to_string();
    let mut seen = seen_log_keys().lock().unwrap_or_else(|e| e.into_inner());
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
        if !seen.insert(format!("{}/{time}/{level}/{message}", cfg.instance)) {
            continue;
        }
        ctx.logs.push(crate::types::LogEntry {
            ts: format!("{today}{time}Z"),
            level: level.to_ascii_uppercase(),
            target: LOG_TARGET.into(),
            message: format!("[{}] {}", cfg.instance, message),
            fields: Default::default(),
        });
    }
}

/// 已入日志环的 vnt2 日志键（`instance/time/level/message`）去重表。
///
/// 进程级单例（v2 多实例 v0 只编排一个 instance；键含 instance 以防未来复用）。
/// 无需跨会话复位：进程重启后日志环本身也清空。登记见 `docs/architecture.md`。
#[cfg(feature = "lua-http")]
fn seen_log_keys() -> &'static Mutex<LogDedup> {
    static SEEN: OnceLock<Mutex<LogDedup>> = OnceLock::new();
    SEEN.get_or_init(|| Mutex::new(LogDedup::default()))
}

/// 有界去重集：`keys` 判重，`order` 按 FIFO 逐出最旧（上限 512）。
#[cfg(feature = "lua-http")]
#[derive(Default)]
struct LogDedup {
    keys: HashSet<String>,
    order: VecDeque<String>,
}

#[cfg(feature = "lua-http")]
impl LogDedup {
    fn insert(&mut self, key: String) -> bool {
        if !self.keys.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > 512 {
            match self.order.pop_front() {
                Some(old) => {
                    self.keys.remove(&old);
                }
                None => break,
            }
        }
        true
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

    #[test]
    fn web_addr_normalizes_http_and_rejects_https_or_path() {
        assert_eq!(
            normalize_web_addr(&Vnt2Config::default().web_addr).unwrap(),
            "127.0.0.1:19099"
        );
        assert_eq!(
            normalize_web_addr(" http://127.0.0.1:59880/ ").unwrap(),
            "127.0.0.1:59880"
        );
        assert_eq!(
            normalize_web_addr("HTTP://LOCALHOST:59880").unwrap(),
            "LOCALHOST:59880"
        );
        let cfg = |addr: &str| Vnt2Config {
            web_addr: addr.into(),
            ..Default::default()
        };
        assert!(validate(&cfg("http://127.0.0.1:59880")).is_ok());
        for bad in [
            "",
            " ",
            "https://127.0.0.1:59880",
            "127.0.0.1:59880/api",
            "127.0.0.1:59880?x=1",
            "127.0.0.1:59880#frag",
            "127.0.0.1:59880 extra",
        ] {
            assert!(validate(&cfg(bad)).is_err(), "{bad:?} 应拒绝");
        }
    }

    #[cfg(feature = "lua-http")]
    #[test]
    fn urlencode_basic() {
        assert_eq!(urlencode("default.toml"), "default.toml");
        assert_eq!(urlencode("a b"), "a%20b");
    }

    #[cfg(feature = "lua-http")]
    #[test]
    fn log_dedup_dedupes_and_evicts_oldest() {
        let mut dedup = LogDedup::default();
        assert!(dedup.insert("a".into()), "首次插入");
        assert!(!dedup.insert("a".into()), "重复键应被去重");
        for i in 0..600 {
            assert!(dedup.insert(format!("k{i}")));
        }
        // 超过 512 上限后最旧的 "a" 被逐出，可再次插入（有界，不无限增长）。
        assert!(dedup.insert("a".into()), "逐出后应可重新插入");
        assert!(
            dedup.keys.len() <= 512,
            "去重集必须有界：{}",
            dedup.keys.len()
        );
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
            config: std::sync::Arc::new(cfg.clone()),
            hwid: "hw",
            lux: &client,
            logs: &ring,
        };
        let started = std::time::Instant::now();
        let status = VNT2.status(&ctx).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(status.state, "disabled");
        // configured 表示必填配置齐套（loopback + instance），与 enabled 无关。
        assert!(status.configured);
    }

    /// 未知面板 404；启用后视图/动作走 provider（未配置网络时 502 offline）。
    #[tokio::test]
    async fn view_unknown_panel_and_actions_404() {
        let cfg = crate::config::AppConfig::default();
        let client = lux_client("view").await;
        let ring = crate::log_ringbuffer::LogRingBuffer::new(8);
        let ctx = Ctx {
            config: std::sync::Arc::new(cfg.clone()),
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
