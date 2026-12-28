//! rs-iot REST 后端抽象。
//!
//! 对标 dbx-mcp `backend.rs` 的 `DbxBackend` trait + `WebBackend`/`LocalBackend` 双实现。
//! rs-iot 简化：只有 `WebBackend`（调主进程 loopback REST），无 LocalBackend
//! （rs-iot 是独立常驻进程，MCP 子进程无法直接持 lux 连接，只能走 REST）。
//!
//! 鉴权：预签发 JWT（`Authorization: Bearer`），比 dbx 的 cookie session 流程更简单。
//! token 来源：环境变量 `RSIOT_JWT`（部署时 reasonix.toml 的 env 注入，或主进程签发一次写入）。

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use serde_json::Value;
use thiserror::Error;

/// MCP 调主进程 REST 失败的错误。
///
/// 对外统一 `String`（MCP 工具返回友好文本），内部用本类型区分错误来源便于日志。
#[derive(Debug, Error)]
pub enum BackendError {
    /// 主进程不可达（rs-iot 未启动 / 端口错 / loopback 断）。
    #[error("rs-iot unreachable: {0}")]
    Unreachable(String),
    /// 主进程返非 2xx（含 401 鉴权失败、404 端点不存在、500 内部错）。
    #[error("rs-iot returned {status}: {body}")]
    HttpStatus { status: u16, body: String },
    /// 响应体非合法 JSON（rs-iot 返了非 JSON 内容，理论上不会发生）。
    #[error("invalid JSON response: {0}")]
    Json(String),
}

/// rs-iot REST 后端契约。
///
/// 所有工具方法返 `Result<Value, String>`——成功返 rs-iot REST 的原始 JSON（工具层按需整形），
/// 失败返人类可读字符串（MCP 工具错误以文本回 agent，不走协议级 Err）。
#[async_trait]
pub trait RsiotBackend: Send + Sync {
    /// `GET <base>/api/v1/<path>`，返响应 JSON。
    async fn get(&self, path: &str) -> Result<Value, BackendError>;

    /// `POST <base>/api/v1/<path>` 带 JSON body，返响应 JSON。
    async fn post(&self, path: &str, body: &Value) -> Result<Value, BackendError>;

    /// `PUT <base>/api/v1/<path>` 带 JSON body，返响应 JSON（HMI 文档/集成配置写入口）。
    async fn put(&self, path: &str, body: &Value) -> Result<Value, BackendError>;

    /// `POST <base>/api/v1/<path>` 带**原始字节** + 指定 Content-Type（如 .luapkg 上传）。
    async fn post_bytes(
        &self,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<Value, BackendError>;

    /// `DELETE <base>/api/v1/<path>`（rsiot_stop_packet_trace 关报文 trace 用，query 在 path 拼）。
    async fn delete(&self, path: &str) -> Result<Value, BackendError>;
}

/// 调 rs-iot 主进程 loopback REST 的 WebBackend。
///
/// - `base`：rs-iot 基址，如 `"http://127.0.0.1:8790"`（loopback，MCP 子进程与主进程同机）。
/// - `jwt`：预签发 JWT token（`Authorization: Bearer`）。rs-iot `auth_middleware` 验证。
/// - `client`：reqwest 连接池（复用）。connect_timeout 只覆盖 TCP 握手；**总请求
///   timeout 30s** 兜底进程级 stall（rs-iot 事件循环被 lua 脚本阻塞 / RSIOT_BASE
///   误配为 accept 后不响应的黑洞）——否则工具调用 future 永久挂起、agent 会话卡死。
///
/// 对标 dbx-mcp `WebBackend`，但鉴权从 cookie 改 JWT（更简单，rs-iot 原生支持）。
#[derive(Clone)]
pub struct WebBackend {
    base: String,
    jwt: Arc<String>,
    access_key: Arc<String>,
    client: reqwest::Client,
}

/// 默认连接超时（秒）：loopback/局域网足够；跨公网可用
/// `RSIOT_MCP_CONNECT_TIMEOUT_SECS` 调大。
pub const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 2;
/// 默认总请求超时（秒）：覆盖「连接成功但响应永不到来」的 stall 场景
/// （rs-iot runtime 阻塞 / 中间设备黑洞）。远程 Agent 查历史/大响应可用
/// `RSIOT_MCP_TIMEOUT_SECS` 调大。
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;

impl WebBackend {
    /// 构造 WebBackend（默认超时；仅 JWT 鉴权）。
    ///
    /// `base` 不带尾 `/`（拼路径时统一加）。`jwt` 为空串则不带 Authorization 头
    /// （仅 rs-iot PUBLIC_PATHS 端点如 `/metrics` 可匿名，其余会 401）。
    pub fn new(base: impl Into<String>, jwt: impl Into<String>) -> Result<Self, BackendError> {
        Self::new_with_options(
            base,
            jwt,
            "",
            DEFAULT_CONNECT_TIMEOUT_SECS,
            DEFAULT_REQUEST_TIMEOUT_SECS,
        )
    }

    /// 全参数构造：JWT 与 `X-Access-Key` 可同时/择一提供，超时可调。
    ///
    /// 远程 Agent 推荐 `access_key`（长期有效；JWT 会过期），或定期轮换 JWT。
    pub fn new_with_options(
        base: impl Into<String>,
        jwt: impl Into<String>,
        access_key: impl Into<String>,
        connect_timeout_secs: u64,
        request_timeout_secs: u64,
    ) -> Result<Self, BackendError> {
        // M1：尾斜杠归一化——否则拼路径会变成 `//api/v1/...`（axum 404）。
        // 远程 Agent 配置 `http://host:port/` 极常见，不能要求人工注意。
        let base = base.into();
        let base = base.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            return Err(BackendError::Unreachable(
                "RSIOT_BASE is empty (expected http(s)://host[:port])".into(),
            ));
        }
        let jwt = jwt.into();
        let access_key = access_key.into();
        // L3：构造期校验 header 合法性（换行/控制字符会让 HeaderValue::from_str 失败；
        // 放到构造期报错，避免首个请求在 auth_headers 里 expect panic）。
        if !jwt.is_empty() {
            HeaderValue::from_str(&format!("Bearer {jwt}")).map_err(|e| {
                BackendError::Unreachable(format!("RSIOT_JWT contains invalid header chars: {e}"))
            })?;
        }
        if !access_key.is_empty() {
            HeaderValue::from_str(&access_key).map_err(|e| {
                BackendError::Unreachable(format!(
                    "RSIOT_ACCESS_KEY contains invalid header chars: {e}"
                ))
            })?;
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(connect_timeout_secs.max(1)))
            .timeout(Duration::from_secs(request_timeout_secs.max(1)))
            .build()
            .map_err(|e| BackendError::Unreachable(format!("build reqwest client: {e}")))?;
        Ok(Self {
            base,
            jwt: Arc::new(jwt),
            access_key: Arc::new(access_key),
            client,
        })
    }

    /// 拼鉴权头：JWT（Authorization: Bearer）与 `X-Access-Key` 各自可选。
    fn auth_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        if !self.jwt.is_empty() {
            // unwrap 安全：Bearer <token> 是合法 HeaderValue（JWT 是 base64url+点，ASCII 可见）。
            let hv = HeaderValue::from_str(&format!("Bearer {}", self.jwt))
                .expect("jwt contains invalid header chars");
            h.insert(AUTHORIZATION, hv);
        }
        if !self.access_key.is_empty() {
            let hv = HeaderValue::from_str(&self.access_key)
                .expect("access key contains invalid header chars");
            h.insert(HeaderName::from_static("x-access-key"), hv);
        }
        h
    }

    /// 统一发请求 + 解析响应。
    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, BackendError> {
        self.request_raw(method, path, None, body).await
    }

    /// `request` 的通用形态：可选 Content-Type 覆盖（JSON body 时缺省 application/json）。
    async fn request_raw(
        &self,
        method: reqwest::Method,
        path: &str,
        content_type: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Value, BackendError> {
        let url = format!("{}{}", self.base, path);
        let mut req = self
            .client
            .request(method, &url)
            .headers(self.auth_headers());
        if let Some(b) = body {
            req = req.json(b);
        }
        if let Some(ct) = content_type {
            req = req.header(reqwest::header::CONTENT_TYPE, ct);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| BackendError::Unreachable(format!("{url}: {e}")))?;
        Self::parse_response(resp).await
    }

    /// 2xx → JSON（空体 → Null）；非 2xx → `HttpStatus{status, body}`。
    async fn parse_response(resp: reqwest::Response) -> Result<Value, BackendError> {
        let status = resp.status().as_u16();
        let text = resp
            .text()
            .await
            .map_err(|e| BackendError::Json(format!("read body: {e}")))?;
        if !(200..300).contains(&status) {
            return Err(BackendError::HttpStatus { status, body: text });
        }
        // 空体（204 或空 200）返 Null，避免 serde_json 解析空串报错。
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| BackendError::Json(format!("parse body: {e}")))
    }
}

#[async_trait]
impl RsiotBackend for WebBackend {
    async fn get(&self, path: &str) -> Result<Value, BackendError> {
        self.request(reqwest::Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, BackendError> {
        self.request(reqwest::Method::POST, path, Some(body)).await
    }

    async fn put(&self, path: &str, body: &Value) -> Result<Value, BackendError> {
        self.request(reqwest::Method::PUT, path, Some(body)).await
    }

    async fn post_bytes(
        &self,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<Value, BackendError> {
        let url = format!("{}{}", self.base, path);
        let resp = self
            .client
            .post(&url)
            .headers(self.auth_headers())
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await
            .map_err(|e| BackendError::Unreachable(format!("{url}: {e}")))?;
        Self::parse_response(resp).await
    }

    async fn delete(&self, path: &str) -> Result<Value, BackendError> {
        self.request(reqwest::Method::DELETE, path, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 鉴权头构造：空 JWT 不带 Authorization，非空带 Bearer。
    /// 不依赖网络，纯逻辑单测。
    #[test]
    fn auth_headers_omits_when_jwt_empty() {
        let b = WebBackend::new("http://127.0.0.1:8790", "").unwrap();
        assert!(b.auth_headers().get(AUTHORIZATION).is_none());
    }

    #[test]
    fn auth_headers_sets_bearer_when_jwt_present() {
        let b = WebBackend::new("http://127.0.0.1:8790", "abc.def.ghi").unwrap();
        let headers = b.auth_headers();
        let v = headers.get(AUTHORIZATION).unwrap();
        assert_eq!(v.to_str().unwrap(), "Bearer abc.def.ghi");
    }

    /// L3：非法 header 字符（换行/控制字符）必须在构造期拒绝，不得在首个请求 panic。
    #[test]
    fn invalid_header_chars_are_rejected_at_construction() {
        assert!(WebBackend::new("http://127.0.0.1:8790", "bad\njwt").is_err());
        assert!(
            WebBackend::new_with_options("http://127.0.0.1:8790", "", "bad\nkey", 2, 30).is_err()
        );
    }

    /// M1：`RSIOT_BASE` 尾斜杠必须归一化，否则拼出的 `//api/v1` 全部 404。
    #[test]
    fn base_trailing_slash_is_normalized() {
        let b = WebBackend::new("http://127.0.0.1:8790///", "").unwrap();
        assert_eq!(b.base, "http://127.0.0.1:8790");
    }

    /// 远程 Agent 的长期凭据：X-Access-Key（与 JWT 可同时携带）。
    #[test]
    fn auth_headers_sets_access_key() {
        let b = WebBackend::new_with_options(
            "http://127.0.0.1:8790",
            "abc.def.ghi",
            "long-lived-key",
            2,
            30,
        )
        .unwrap();
        let headers = b.auth_headers();
        assert_eq!(
            headers.get("x-access-key").unwrap().to_str().unwrap(),
            "long-lived-key"
        );
        assert!(headers.get(AUTHORIZATION).is_some());
    }
}
