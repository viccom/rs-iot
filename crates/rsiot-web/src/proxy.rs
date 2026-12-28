//! 反代：REST + SSE 共用一条 `forward()` 路径（gateway `proxy.rs` 的 rsiot 子集）。
//!
//! - **SSE 裸字节流透传**：`Body::from_stream(bytes_stream())`，不用 axum Sse——
//!   前端 EventSource 自解帧；`?token=` 摘除防泄漏（rs-iot 不认 query token）。
//! - **凭证转换**（gateway C1 同款）：入站 `?token=<jwt>` → 出站 `Authorization: Bearer`。
//!   静态页免鉴权，API 的 JWT 校验在 rs-iot 完成——本层不持 jwt_secret、不验签。

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::TryStreamExt;

use crate::WebState;

/// 通用透传：拼 `rsiot_base + path + query`，转发。path 已被 `nest_service` 剥掉
/// `/api/rsiot` 前缀，直接拼 base（gateway forward 同约定）。
pub async fn forward(st: Arc<WebState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let raw_path = parts.uri.path();
    let raw_query = parts.uri.query().unwrap_or("");

    // 入站 JWT：query 优先（EventSource 场景），退回 Authorization（REST 场景）；
    // 空值候选跳过——防旧 bundle 拼出的空 `token=` 遮蔽浏览器自动携带的有效 Cookie。
    let inbound_jwt = extract_query_token(raw_query)
        .filter(|t| !t.is_empty())
        .or_else(|| extract_bearer(&parts.headers))
        .filter(|t| !t.is_empty());

    // 摘掉 query 里的 token=（防 JWT 泄漏到上游 URL/日志）。
    let clean_query = strip_token_from_query(raw_query);
    let upstream_url = if clean_query.is_empty() {
        format!("{}{}", st.rsiot_base, raw_path)
    } else {
        format!("{}{}?{}", st.rsiot_base, raw_path, clean_query)
    };

    let mut req_builder = st.client.request(parts.method.clone(), &upstream_url);
    // hop-by-hop 头不透传（标准反代约定；Host 由 reqwest 按上游 URL 重设）。
    for (name, value) in parts.headers.iter() {
        if is_hop_by_hop(name) {
            continue;
        }
        req_builder = req_builder.header(name, value);
    }
    // 凭证转换：query token → Authorization: Bearer（C1）。
    if let Some(jwt) = inbound_jwt {
        let hv =
            HeaderValue::from_str(&format!("Bearer {jwt}")).expect("jwt contains invalid chars");
        req_builder = req_builder.header(axum::http::header::AUTHORIZATION, hv);
    }
    let body_stream = body.into_data_stream();
    let req_body = reqwest::Body::wrap_stream(body_stream.map_err(std::io::Error::other));

    let upstream_resp = match req_builder.body(req_body).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(%e, %upstream_url, "upstream request failed");
            return (StatusCode::BAD_GATEWAY, "rs-iot unreachable").into_response();
        }
    };

    let status = upstream_resp.status();
    let mut resp_builder = Response::builder().status(status);
    let out_headers = resp_builder.headers_mut().expect("headers_mut ok");
    for (name, value) in upstream_resp.headers().iter() {
        if is_hop_by_hop(name) {
            continue;
        }
        out_headers.insert(name, value.clone());
    }
    // 防中间代理缓冲 SSE（gateway 同款）。
    if out_headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/event-stream"))
    {
        out_headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    }
    resp_builder
        .body(Body::from_stream(upstream_resp.bytes_stream()))
        .unwrap_or_else(|e| {
            tracing::error!(%e, "build response failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "rsiot-web error").into_response()
        })
}

/// `POST /api/gw/login`：转发 rs-iot `/api/v1/user/login`，透传 JWT 响应与 Set-Cookie。
///
/// 免鉴权（登录请求无凭证可用）。本宿主不验密码（rs-iot 验 bcrypt）。前端 `loginPath()`
/// 在 gateway 部署形态下固定打 `/api/gw/login`——本宿主提供同形端点以复用同一 dist。
pub async fn login(
    State(st): State<Arc<WebState>>,
    axum::Json(req): axum::Json<serde_json::Value>,
) -> Response {
    let url = format!("{}/api/v1/user/login", st.rsiot_base);
    let resp = match st.client.post(&url).json(&req).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(%e, "login upstream failed");
            return (StatusCode::BAD_GATEWAY, "rs-iot unreachable").into_response();
        }
    };
    let status = resp.status();
    // 透传 Set-Cookie（统一会话 HttpOnly token=<jwt>）：须在 text() 消费 resp 前取出。
    let set_cookies: Vec<String> = resp
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(|s| s.to_string()))
        .collect();
    let text = resp.text().await.unwrap_or_default();
    // Builder::header 对 Set-Cookie 是 append 语义，多条 cookie 逐个追加。
    let mut builder = Response::builder()
        .status(status)
        .header("content-type", "application/json");
    for c in &set_cookies {
        builder = builder.header(axum::http::header::SET_COOKIE, c.as_str());
    }
    builder.body(Body::from(text)).unwrap()
}

/// hop-by-hop 头清单（RFC 7230 §6.1；gateway `is_hop_by_hop` 同款）。
fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "host"
            | "connection"
            | "proxy-authorization"
            | "proxy-authenticate"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
    )
}

/// 从 query 串提取 `token=<jwt>` 值（gateway `extract_query_token` 同款）。
fn extract_query_token(query: &str) -> Option<String> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("token=").map(|s| s.to_string()))
}

/// 从 `Authorization: Bearer <jwt>` header 提取 JWT。
fn extract_bearer(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").map(|t| t.to_string()))
}

/// 从 query 串摘除 `token=<...>`（保留其余业务 query；gateway `strip_token_from_query` 同款）。
fn strip_token_from_query(query: &str) -> String {
    query
        .split('&')
        .filter(|kv| !kv.is_empty() && !kv.starts_with("token="))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hop_by_hop_detection() {
        assert!(is_hop_by_hop(&HeaderName::from_static("host")));
        assert!(is_hop_by_hop(&HeaderName::from_static("connection")));
        assert!(!is_hop_by_hop(&HeaderName::from_static("authorization")));
        assert!(!is_hop_by_hop(&HeaderName::from_static("content-type")));
    }

    #[test]
    fn extract_query_token_picks_token_param() {
        assert_eq!(
            extract_query_token("types=log&token=abc.def.ghi"),
            Some("abc.def.ghi".into())
        );
        assert_eq!(extract_query_token("types=log"), None);
        assert_eq!(extract_query_token(""), None);
    }

    #[test]
    fn strip_token_keeps_business_query() {
        assert_eq!(
            strip_token_from_query("types=log&token=secret&limit=200"),
            "types=log&limit=200"
        );
        assert_eq!(strip_token_from_query("token=secret"), "");
        assert_eq!(strip_token_from_query("types=log"), "types=log");
        assert_eq!(strip_token_from_query(""), "");
    }

    #[test]
    fn extract_bearer_reads_header() {
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            axum::http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer tok"),
        );
        assert_eq!(extract_bearer(&h), Some("tok".into()));
        assert_eq!(extract_bearer(&axum::http::HeaderMap::new()), None);
    }
}
