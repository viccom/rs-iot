//! `[networking]` 运行时配置覆盖层（RPX P1 R1.4：`PUT /integrations/{id}/config`）。
//!
//! `AppConfig` 以 `Arc` 持有、进程内不可变，且不记 toml 路径——运行期写配置不能改
//! 文件。本模块把覆盖层存 lux Hash `integration_config`（field = 集成 id，value =
//! `NetworkingConfig` 字段 JSON，仅非敏感字段 + `secret:` 引用），**生效配置 =
//! 文件配置 ⊕ 覆盖层**（字段级替换；文件后续改动的未覆盖字段仍跟随）。
//! `server_token` 明文只经 `db/secrets` 落库（固定 ref [`SERVER_TOKEN_REF`]），覆盖层
//! 与响应里只出现 ref / `*_configured` 布尔。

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
/// body 为 `NetworkingConfig` 字段子集；额外键：`clear_server_token: true`（删除 secret）。
/// `server_token` 为字面明文（**只写不回显**）——留空保持原值，显式清除走
/// `clear_server_token: true` 或 `server_token: null`。未知键拒绝（防拼写错误静默失效）。
/// `runtime_mode` 当前仅支持 `delegated`（managed 进程监督未落地）。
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
    let mut token_op = TokenOp::None;
    for (key, value) in patch {
        match key.as_str() {
            "server_token" => match value {
                Value::String(s) if !s.trim().is_empty() => {
                    if matches!(token_op, TokenOp::Clear) {
                        return Err(ConfigError::Validation(
                            "server_token 与 clear_server_token=true 不能同时提供".into(),
                        ));
                    }
                    token_op = TokenOp::Set(s.trim().to_string());
                    over.insert(
                        "server_token".into(),
                        Value::String(SERVER_TOKEN_REF.into()),
                    );
                }
                Value::String(_) => {}
                Value::Null => {
                    if matches!(token_op, TokenOp::Set(_)) {
                        return Err(ConfigError::Validation(
                            "server_token 不能同时提供明文与 null".into(),
                        ));
                    }
                    token_op = TokenOp::Clear;
                    over.insert("server_token".into(), Value::Null);
                }
                other => {
                    return Err(ConfigError::Validation(format!(
                        "server_token 类型非法：{other}"
                    )))
                }
            },
            "clear_server_token" => match value {
                Value::Bool(true) => {
                    if matches!(token_op, TokenOp::Set(_)) {
                        return Err(ConfigError::Validation(
                            "server_token 与 clear_server_token=true 不能同时提供".into(),
                        ));
                    }
                    token_op = TokenOp::Clear;
                    over.insert("server_token".into(), Value::Null);
                }
                Value::Bool(false) => {}
                other => {
                    return Err(ConfigError::Validation(format!(
                        "clear_server_token 类型非法（须为 bool）：{other}"
                    )))
                }
            },
            "enabled" | "server_url" | "client_id" | "mapping_name" | "client_rest" | "target"
            | "runtime_mode" | "probe_secs" | "auto_start" => {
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
        if mode != "delegated" {
            return Err(ConfigError::Validation(format!(
                "runtime_mode={mode:?} 尚不支持（当前仅 delegated；managed 进程监督随 RPX 后续期）"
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
    match token_op {
        TokenOp::None => {}
        TokenOp::Set(value) => {
            secrets::set(lux, SERVER_TOKEN_REF, &value)
                .await
                .map_err(|e| {
                    ConfigError::Internal(format!("server_token 写入 secrets 失败：{e}"))
                })?;
        }
        TokenOp::Clear => {
            secrets::del(lux, SERVER_TOKEN_REF)
                .await
                .map_err(|e| ConfigError::Internal(format!("server_token 清除失败：{e}")))?;
        }
    }
    let field_count = over.len();
    let raw = serde_json::to_string(&Value::Object(over))
        .map_err(|e| ConfigError::Internal(e.to_string()))?;
    crate::db::execute_write(lux, "HSET", &[HASH, FIELD, &raw])
        .await
        .map_err(|e| ConfigError::Internal(format!("integration_config 写入失败：{e}")))?;
    tracing::info!(target: crate::netop::LOG_TARGET, "[audit] mole config 写入（覆盖层 {field_count} 字段；secret 不落日志）");
    Ok(cfg)
}

/// 待执行的 secret 操作（校验全部通过后才落库，避免 400 请求产生副作用）。
enum TokenOp {
    None,
    Set(String),
    Clear,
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
    if !valid_label(cfg.mapping_name.trim(), 32) {
        return Err(format!(
            "mapping_name 非法：{:?}（仅 [A-Za-z0-9-]，1..=32）",
            cfg.mapping_name
        ));
    }
    if let Some(c) = cfg.client_id.as_deref().filter(|c| !c.trim().is_empty()) {
        super::subdomain::host_prefix(&cfg.mapping_name, c.trim())
            .map_err(|e| format!("client_id / mapping_name 非法：{e}"))?;
    }
    if cfg.client_rest.trim().is_empty() || cfg.client_rest.chars().any(char::is_whitespace) {
        return Err("client_rest 不能为空且不含空白".into());
    }
    if cfg.target.trim().is_empty() || cfg.target.chars().any(char::is_whitespace) {
        return Err("target 不能为空且不含空白".into());
    }
    if cfg.probe_secs < 5 {
        return Err(format!("probe_secs={} 过小（下限 5）", cfg.probe_secs));
    }
    Ok(())
}

/// DNS label：`[A-Za-z0-9-]`、不以 `-` 开头/结尾、长度 1..=max。
fn valid_label(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// loopback 判定（开发 / 本机 mock 允许 http；公网启用仍要求 https）。
pub(crate) fn is_loopback_url(url: &str) -> bool {
    let trimmed = url.trim();
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    // 丢弃 userinfo，防止 `localhost:80@evil.com` 被误判为 loopback。
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match authority.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => match authority.rsplit_once(':') {
            Some((host, port))
                if !host.contains(':')
                    && !port.is_empty()
                    && port.chars().all(|c| c.is_ascii_digit()) =>
            {
                host
            }
            _ => authority,
        },
    };
    host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "::1")
}

/// 公网必须 https；loopback 开发 / 本机 mock 允许 http。
pub(crate) fn is_https_or_loopback(url: &str) -> bool {
    url.trim().starts_with("https://") || is_loopback_url(url)
}
