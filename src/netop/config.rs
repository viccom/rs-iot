//! `[networking]` 运行时配置覆盖层（RPX P1 R1.4：`PUT /integrations/{id}/config`）。
//!
//! `AppConfig` 以 `Arc` 持有、进程内不可变，且不记 toml 路径——运行期写配置不能改
//! 文件。本模块把覆盖层存 lux Hash `integration_config`（field = 集成 id，value =
//! `NetworkingConfig` 字段 JSON，仅非敏感字段 + `secret:` 引用），**生效配置 =
//! 文件配置 ⊕ 覆盖层**（字段级替换；文件后续改动的未覆盖字段仍跟随）。
//! `server_token` / `node_token` 明文只经 `db/secrets` 落库（固定 ref
//! [`SERVER_TOKEN_REF`] / [`NODE_TOKEN_REF`]），覆盖层与响应里只出现 ref / `*_configured`。

use crate::config::NetworkingConfig;
use crate::db::secrets;
use lux::EmbeddedClient;
use serde_json::{Map, Value};

/// 覆盖层 lux Hash 名（登记见 `db/identity.rs` 表清单）。
pub(crate) const HASH: &str = "integration_config";
/// mole 集成的覆盖层 field（= 集成 id）。
pub(crate) const FIELD: &str = "mole-reverse-proxy";
/// `server_token` 在 `db/secrets` 的固定 ref（写入 / 清除都走它；覆盖层只存此 ref）。
pub(crate) const SERVER_TOKEN_REF: &str = "secret:mole_server_token";
/// `node_token` 在 `db/secrets` 的固定 ref（managed client `-token`）。
pub(crate) const NODE_TOKEN_REF: &str = "secret:mole_node_token";

/// 配置写入错误：校验失败映射 400，持久化失败映射 500。
#[derive(Debug)]
pub(crate) enum ConfigError {
    /// 请求字段 / 合并后配置非法。
    Validation(String),
    /// lux / secrets 读写失败。
    Internal(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(message) | Self::Internal(message) => f.write_str(message),
        }
    }
}

/// 读覆盖层；`Ok(None)` = 未配置或坏值（按文件配置生效），`Err` = lux 读取失败。
async fn load_override(lux: &EmbeddedClient) -> Result<Option<Map<String, Value>>, String> {
    let v = lux
        .execute_value("HGET", &[HASH, FIELD])
        .await
        .map_err(|e| format!("读取 integration_config 失败：{e}"))?;
    let Some(raw) = crate::db::embedded_to_string_allow_empty(v) else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        other => {
            tracing::warn!(target: crate::netop::LOG_TARGET, "integration_config 覆盖层非对象，忽略: {other:?}");
            Ok(None)
        }
    }
}

/// 生效配置：文件配置 ⊕ 覆盖层（覆盖层键缺省继承文件；显式 `null` 清空 Option）。
pub(crate) async fn effective(file: &NetworkingConfig, lux: &EmbeddedClient) -> NetworkingConfig {
    let over = match load_override(lux).await {
        Ok(Some(over)) => over,
        Ok(None) => return file.clone(),
        Err(e) => {
            tracing::warn!(target: crate::netop::LOG_TARGET, "integration_config 读取失败，回退文件配置: {e}");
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
    match serde_json::from_value::<NetworkingConfig>(Value::Object(merged)) {
        Ok(cfg) => cfg,
        Err(e) => {
            tracing::warn!(target: crate::netop::LOG_TARGET, "integration_config 覆盖层合并失败，回退文件配置: {e}");
            file.clone()
        }
    }
}

/// 写覆盖层：先完成全部字段校验，再写 secret 与覆盖层，返回生效配置。
///
/// body 为 `NetworkingConfig` 字段子集；秘密字段 `server_token` / `node_token` 为字面明文
/// （**只写不回显**）——留空保持原值，显式清除走 `clear_<field>: true` 或 `<field>: null`。
/// 未知键拒绝（防拼写错误静默失效）。`runtime_mode` 支持 `delegated` / `managed`。
pub(crate) async fn write(
    file: &NetworkingConfig,
    lux: &EmbeddedClient,
    body: &Value,
) -> Result<NetworkingConfig, ConfigError> {
    let Value::Object(patch) = body else {
        return Err(ConfigError::Validation(
            "body 必须是 JSON 对象（NetworkingConfig 字段子集）".into(),
        ));
    };
    let mut over = match load_override(lux).await {
        Ok(Some(over)) => over,
        Ok(None) => Map::new(),
        Err(e) => return Err(ConfigError::Internal(e)),
    };
    let mut server_secret = SecretStage::new("server_token", SERVER_TOKEN_REF);
    let mut node_secret = SecretStage::new("node_token", NODE_TOKEN_REF);
    for (key, value) in patch {
        match key.as_str() {
            "server_token" => server_secret.stage_value(value, &mut over)?,
            "node_token" => node_secret.stage_value(value, &mut over)?,
            "clear_server_token" => server_secret.stage_clear(value, &mut over)?,
            "clear_node_token" => node_secret.stage_clear(value, &mut over)?,
            "enabled" | "server_url" | "client_id" | "mapping_name" | "client_rest" | "target"
            | "client_server" | "client_binary" | "runtime_mode" | "probe_secs" | "auto_start" => {
                over.insert(key.clone(), value.clone());
            }
            other => {
                return Err(ConfigError::Validation(format!(
                    "未知配置键 {other:?}（NetworkingConfig 无此字段）"
                )))
            }
        }
    }
    if let Some(mode) = over.get("runtime_mode").and_then(Value::as_str) {
        if !matches!(mode, "delegated" | "managed") {
            return Err(ConfigError::Validation(format!(
                "runtime_mode={mode:?} 非法（仅支持 delegated / managed）"
            )));
        }
    }
    let merged = {
        let Value::Object(base) =
            serde_json::to_value(file).map_err(|e| ConfigError::Internal(e.to_string()))?
        else {
            return Err(ConfigError::Internal("文件配置序列化失败".into()));
        };
        let mut merged = base;
        for (key, value) in &over {
            merged.insert(key.clone(), value.clone());
        }
        merged
    };
    let cfg: NetworkingConfig = serde_json::from_value(Value::Object(merged))
        .map_err(|e| ConfigError::Validation(format!("配置合并后非法：{e}")))?;
    validate(&cfg).map_err(ConfigError::Validation)?;
    server_secret.apply(lux).await?;
    node_secret.apply(lux).await?;
    let field_count = over.len();
    let raw = serde_json::to_string(&Value::Object(over))
        .map_err(|e| ConfigError::Internal(e.to_string()))?;
    crate::db::execute_write(lux, "HSET", &[HASH, FIELD, &raw])
        .await
        .map_err(|e| ConfigError::Internal(format!("integration_config 写入失败：{e}")))?;
    tracing::info!(target: crate::netop::LOG_TARGET, "[audit] mole config 写入（覆盖层 {field_count} 字段；secret 不落日志）");
    // 运行态收敛：写入后生效配置若不再满足「受管启用」条件（关闭功能、切回
    // delegated、清空必要令牌等），停止 rs-iot 自己监督的 client——避免遗留进程
    // 继续持旧令牌运行、占用节点/内置 REST 端口，或与外部委托进程冲突。
    #[cfg(feature = "lua-http")]
    {
        let managed_runnable =
            cfg.runtime_mode == "managed" && crate::netop::lifecycle::gates(&cfg).is_ok();
        if !managed_runnable && crate::netop::managed::stop_if_owned().await {
            tracing::info!(
                target: crate::netop::LOG_TARGET,
                "[audit] mole config 写入：生效配置不再满足受管启用条件，已停止受管 client"
            );
        }
        if !cfg.enabled || !cfg.auto_start {
            crate::netop::lifecycle::cancel_auto_start();
        }
    }
    Ok(cfg)
}

/// 待执行的 secret 操作（校验全部通过后才落库，避免 400 请求产生副作用）。
#[derive(Default)]
enum TokenOp {
    #[default]
    None,
    Set(String),
    Clear,
}

/// 单个 secret 字段的暂存写入（留空保持；显式 clear / null 清除）。
struct SecretStage {
    field: &'static str,
    reference: &'static str,
    op: TokenOp,
}

impl SecretStage {
    fn new(field: &'static str, reference: &'static str) -> Self {
        Self {
            field,
            reference,
            op: TokenOp::None,
        }
    }

    fn stage_value(
        &mut self,
        value: &Value,
        over: &mut Map<String, Value>,
    ) -> Result<(), ConfigError> {
        match value {
            Value::String(s) if !s.trim().is_empty() => {
                if matches!(self.op, TokenOp::Clear) {
                    return Err(ConfigError::Validation(format!(
                        "{} 与 clear_{}=true 不能同时提供",
                        self.field, self.field
                    )));
                }
                self.op = TokenOp::Set(s.trim().to_string());
                over.insert(self.field.into(), Value::String(self.reference.into()));
            }
            Value::String(_) => {}
            Value::Null => {
                if matches!(self.op, TokenOp::Set(_)) {
                    return Err(ConfigError::Validation(format!(
                        "{} 不能同时提供明文与 null",
                        self.field
                    )));
                }
                self.op = TokenOp::Clear;
                over.insert(self.field.into(), Value::Null);
            }
            other => {
                return Err(ConfigError::Validation(format!(
                    "{} 类型非法：{other}",
                    self.field
                )))
            }
        }
        Ok(())
    }

    fn stage_clear(
        &mut self,
        value: &Value,
        over: &mut Map<String, Value>,
    ) -> Result<(), ConfigError> {
        match value {
            Value::Bool(true) => {
                if matches!(self.op, TokenOp::Set(_)) {
                    return Err(ConfigError::Validation(format!(
                        "{} 与 clear_{}=true 不能同时提供",
                        self.field, self.field
                    )));
                }
                self.op = TokenOp::Clear;
                over.insert(self.field.into(), Value::Null);
            }
            Value::Bool(false) => {}
            other => {
                return Err(ConfigError::Validation(format!(
                    "clear_{} 类型非法（须为 bool）：{other}",
                    self.field
                )))
            }
        }
        Ok(())
    }

    async fn apply(&self, lux: &EmbeddedClient) -> Result<(), ConfigError> {
        match &self.op {
            TokenOp::None => Ok(()),
            TokenOp::Set(value) => secrets::set(lux, self.reference, value).await.map_err(|e| {
                ConfigError::Internal(format!("{} 写入 secrets 失败：{e}", self.field))
            }),
            TokenOp::Clear => secrets::del(lux, self.reference)
                .await
                .map_err(|e| ConfigError::Internal(format!("{} 清除失败：{e}", self.field))),
        }
    }
}

/// 字段级校验（给可行动文案）。
fn validate(cfg: &NetworkingConfig) -> Result<(), String> {
    if let Some(url) = cfg.server_url.as_deref().filter(|u| !u.trim().is_empty()) {
        let u = url.trim();
        let ok = u.starts_with("http://") || u.starts_with("https://") || !u.contains("://");
        if !ok || u.chars().any(char::is_whitespace) {
            return Err(format!(
                "server_url 非法：{url:?}（须为 https://host 或 host:port）"
            ));
        }
        let after_scheme = u.split_once("://").map_or(u, |(_, rest)| rest);
        let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return Err(format!(
                "server_url 非法：{url:?}（须含主机名且不得内嵌用户名/密码；凭据用 server_token）"
            ));
        }
    }
    if !matches!(cfg.runtime_mode.as_str(), "delegated" | "managed") {
        return Err(format!(
            "runtime_mode={:?} 非法（仅支持 delegated / managed）",
            cfg.runtime_mode
        ));
    }
    super::subdomain::mapping_name(&cfg.mapping_name)?;
    if let Some(c) = cfg.client_id.as_deref().filter(|c| !c.trim().is_empty()) {
        super::subdomain::node_id(c)?;
    }
    if let Some(raw) = cfg
        .client_server
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parse_client_server(raw)?;
    }
    if let Some(binary) = cfg.client_binary.as_deref() {
        if binary.trim().is_empty() {
            return Err("client_binary 不能为空串（留空请省略或传 null 使用默认值）".into());
        }
    }
    if cfg.client_rest.trim().is_empty() || cfg.client_rest.chars().any(char::is_whitespace) {
        return Err("client_rest 不能为空且不含空白".into());
    }
    if cfg.runtime_mode == "managed" {
        builtin_http_addr(&cfg.client_rest)?;
        if cfg
            .server_url
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || cfg
                .client_server
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            client_endpoint(cfg)?;
        }
    }
    if cfg.target.trim().is_empty() || cfg.target.chars().any(char::is_whitespace) {
        return Err("target 不能为空且不含空白".into());
    }
    if cfg.probe_secs < 5 {
        return Err(format!("probe_secs={} 过小（下限 5）", cfg.probe_secs));
    }
    Ok(())
}

/// 受管 mole client 的控制连接参数（映射到 client JSON 的 server_addr/transport/tls）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClientEndpoint {
    /// mole client `-server` / `server_addr`。
    pub addr: String,
    /// `tcp` 或 `ws`。
    pub transport: &'static str,
    /// 是否启用 TLS（`tls://` / `wss://`）。
    pub tls: bool,
}

/// 解析受管 mole client 控制地址：显式 `client_server` 优先，否则从 `server_url` 主机 + `:9981` 推导。
pub(crate) fn client_endpoint(cfg: &NetworkingConfig) -> Result<ClientEndpoint, String> {
    if let Some(raw) = cfg
        .client_server
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return parse_client_server(raw);
    }
    let server = cfg
        .server_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "缺少 client_server（且无法从 server_url 推导控制地址）".to_string())?;
    let host =
        url_host(server).ok_or_else(|| format!("无法从 server_url 提取主机名：{server:?}"))?;
    let addr = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:9981")
    } else {
        format!("{host}:9981")
    };
    Ok(ClientEndpoint {
        addr,
        transport: "tcp",
        tls: false,
    })
}

fn parse_client_server(raw: &str) -> Result<ClientEndpoint, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        return Err("client_server 不能为空且不含空白".into());
    }
    if let Some(rest) = raw.strip_prefix("ws://") {
        return parse_ws_client_server(raw, rest, false);
    }
    if let Some(rest) = raw.strip_prefix("wss://") {
        return parse_ws_client_server(raw, rest, true);
    }
    if let Some(rest) = raw.strip_prefix("tcp://") {
        validate_host_port(rest, "client_server")?;
        return Ok(ClientEndpoint {
            addr: rest.to_string(),
            transport: "tcp",
            tls: false,
        });
    }
    if let Some(rest) = raw.strip_prefix("tls://") {
        validate_host_port(rest, "client_server")?;
        return Ok(ClientEndpoint {
            addr: rest.to_string(),
            transport: "tcp",
            tls: true,
        });
    }
    if raw.contains("://") {
        return Err(format!(
            "client_server={raw:?} 协议不受支持（仅支持 host:port / tcp:// / tls:// / ws:// / wss://）"
        ));
    }
    validate_host_port(raw, "client_server")?;
    Ok(ClientEndpoint {
        addr: raw.to_string(),
        transport: "tcp",
        tls: false,
    })
}

/// ws / wss 控制地址：mole client 对**无 scheme** 地址自动追加升级路径 `/ws`，
/// 对带 scheme 的地址则原样拨号。故仅 `ws://host[:port]`（或根路径）时去掉
/// scheme 交给 client 按 transport/tls 拼 `/ws`；显式写了非根路径才保留完整 URL。
fn parse_ws_client_server(raw: &str, rest: &str, tls: bool) -> Result<ClientEndpoint, String> {
    if rest.is_empty() {
        return Err(format!("client_server={raw:?} 缺少主机地址"));
    }
    let (hostport, path) = match rest.split_once('/') {
        Some((hostport, path)) => (hostport, path),
        None => (rest, ""),
    };
    if hostport.is_empty() {
        return Err(format!("client_server={raw:?} 缺少主机地址"));
    }
    if hostport.contains(':') {
        validate_host_port(hostport, "client_server")?;
    }
    let addr = if path.is_empty() {
        hostport.to_string()
    } else {
        raw.to_string()
    };
    Ok(ClientEndpoint {
        addr,
        transport: "ws",
        tls,
    })
}

/// 受管 client 内置 REST 监听地址（mole client `-http`）：仅允许 loopback，不能为 `off`。
pub(crate) fn builtin_http_addr(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        return Err("client_rest 不能为空且不含空白".into());
    }
    let addr = raw
        .strip_prefix("http://")
        .unwrap_or(raw)
        .trim_end_matches('/');
    if addr.starts_with("https://") {
        return Err("client_rest 为 mole client 内置 HTTP，仅支持 http:// 或 host:port".into());
    }
    if addr.eq_ignore_ascii_case("off") {
        return Err("受管模式 client_rest 不能为 off（需要内置 REST 做探测/回读）".into());
    }
    validate_host_port(addr, "client_rest")?;
    let host = addr
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or_default();
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if !(host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "::1")) {
        return Err(format!(
            "受管模式 client_rest={addr:?} 须为 loopback（内置 REST 无鉴权）"
        ));
    }
    Ok(addr.to_string())
}

fn validate_host_port(value: &str, field: &str) -> Result<(), String> {
    let value = value.trim();
    let Some((host, port)) = value.rsplit_once(':') else {
        return Err(format!("{field}={value:?} 非法：须为 host:port"));
    };
    let ipv6_bracketed = host.starts_with('[') && host.ends_with(']');
    if host.is_empty() || value.contains('/') || (host.contains(':') && !ipv6_bracketed) {
        return Err(format!(
            "{field}={value:?} 非法：须为 host:port（IPv6 用 [addr]:port）"
        ));
    }
    let port: u16 = port
        .parse()
        .map_err(|_| format!("{field}={value:?} 端口非法"))?;
    if port == 0 {
        return Err(format!("{field}={value:?} 端口非法（须为 1..=65535）"));
    }
    Ok(())
}

fn url_host(raw: &str) -> Option<&str> {
    let after_scheme = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if let Some(rest) = authority.strip_prefix('[') {
        return rest.split(']').next().filter(|h| !h.is_empty());
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port))
            if !host.contains(':')
                && !port.is_empty()
                && port.chars().all(|c| c.is_ascii_digit()) =>
        {
            host
        }
        _ => authority,
    };
    (!host.is_empty()).then_some(host)
}

/// loopback 判定（开发 / 本机 mock 允许 http；公网启用仍要求 https）。
pub(crate) fn is_loopback_url(url: &str) -> bool {
    let host = url_host(url.trim()).unwrap_or_default();
    host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "::1")
}

/// 公网必须 https；loopback 开发 / 本机 mock 允许 http。
pub(crate) fn is_https_or_loopback(url: &str) -> bool {
    url.trim().starts_with("https://") || is_loopback_url(url)
}
