//! 反代：REST + SSE 共用一条 `forward()` 路径（gateway `proxy.rs` 的 rsiot 子集）。
//!
//! - **SSE 裸字节流透传**：`Body::from_stream(bytes_stream())`，不用 axum Sse——
//!   前端 EventSource 自解帧；`?token=` 摘除防泄漏（rs-iot 不认 query token）。
//! - **凭证转换**：入站 `?token=<jwt>` → 出站 `Authorization: Bearer`，且**优先于**
//!   入站 `Authorization`/`Cookie`（EventSource 刷新会话场景），请求级只注入一次。
//!   静态页免鉴权，API 的 JWT 校验在 rs-iot 完成——本层不持 jwt_secret、不验签。
//! - **超时**：`send()`（请求上行 + 响应头到达）受 [`UPSTREAM_TIMEOUT`] 约束，防上游
//!   挂起永久钉住请求；响应**体**流式阶段不设超时（SSE 需长连接）。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::TryStreamExt;

use crate::WebState;

/// 上游请求超时：约束「请求上行 + 响应头到达」这一阶段（`send()`）。
///
/// SSE 的 `send()` 在**响应头**到达时即返回（`: connected` 立即到达），流式阶段在其后、
/// 不受本超时影响；非流式请求因此有了有限预算，上游挂起不再永久占用连接
/// （2026-12-28 审查 A2）。30s 对 loopback 核心的常规响应充裕。
pub const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(30);

/// 通用透传：拼 `rsiot_base + path + query`，转发。path 已被 `nest_service` 剥掉
/// `/api/rsiot` 前缀，直接拼 base（gateway forward 同约定；base 已在启动期去尾斜杠）。
pub async fn forward(st: Arc<WebState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let raw_path = parts.uri.path();
    let raw_query = parts.uri.query().unwrap_or("");

    // 入站 query token（EventSource 场景）；空值候选跳过，防旧 bundle 拼出的空
    // `token=` 遮蔽浏览器自动携带的有效 Cookie。
    let inbound_jwt = extract_query_token(raw_query).filter(|t| !t.is_empty());

    // 摘掉 query 里的 token=（防 JWT 泄漏到上游 URL/日志）。
    let clean_query = strip_token_from_query(raw_query);
    let upstream_url = if clean_query.is_empty() {
        format!("{}{}", st.rsiot_base, raw_path)
    } else {
        format!("{}{}?{}", st.rsiot_base, raw_path, clean_query)
    };

    // 要摘除的头：固定 hop-by-hop + `Connection:` 点名的额外头（RFC 7230 §6.1）。
    let drop_headers = hop_drop_set(&parts.headers);
    // 入站 Authorization 单独处理（避免与注入的 Bearer 重复，A5）。
    let client_auth = parts
        .headers
        .get(axum::http::header::AUTHORIZATION)
        .cloned();

    let mut req_builder = st.client.request(parts.method.clone(), &upstream_url);
    for (name, value) in parts.headers.iter() {
        if drop_headers.contains(name.as_str()) || name == axum::http::header::AUTHORIZATION {
            continue;
        }
        req_builder = req_builder.header(name, value);
    }
    // 凭证注入：query token 存在则以它为准（覆盖入站 Authorization，EventSource 刷新场景
    // 的 `?token=<新>` 必须赢过旧的 Cookie/Header）；否则原样透传入站 Authorization。
    // 二者只注入一次，不再出现两份 Authorization（A5）。
    if let Some(jwt) = inbound_jwt {
        match HeaderValue::from_str(&format!("Bearer {jwt}")) {
            Ok(hv) => req_builder = req_builder.header(axum::http::header::AUTHORIZATION, hv),
            Err(_) => {
                // JWT 不该含非法头字符；防御性拒绝而非 panic（A11）。
                return (StatusCode::BAD_REQUEST, "invalid token characters").into_response();
            }
        }
    } else if let Some(v) = client_auth {
        req_builder = req_builder.header(axum::http::header::AUTHORIZATION, v);
    }
    let body_stream = body.into_data_stream();
    let req_body = reqwest::Body::wrap_stream(body_stream.map_err(std::io::Error::other));

    // 上游请求 + 响应头到达受超时约束（A2）；响应体流式阶段在下方不设超时。
    let send = req_builder.body(req_body).send();
    let upstream_resp = match tokio::time::timeout(UPSTREAM_TIMEOUT, send).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            tracing::warn!(%e, %upstream_url, "upstream request failed");
            return (StatusCode::BAD_GATEWAY, "rs-iot unreachable").into_response();
        }
        Err(_) => {
            tracing::warn!(%upstream_url, timeout_s = UPSTREAM_TIMEOUT.as_secs(), "upstream request timed out");
            return (StatusCode::GATEWAY_TIMEOUT, "rs-iot timeout").into_response();
        }
    };

    let status = upstream_resp.status();
    let mut resp_builder = Response::builder().status(status);
    let is_sse = upstream_resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/event-stream"));
    {
        let out_headers = resp_builder.headers_mut().expect("headers_mut ok");
        // 多值头用 append（`insert` 会丢掉除最后一个以外的值——Set-Cookie 尤甚，A3）。
        for (name, value) in upstream_resp.headers().iter() {
            if is_hop_by_hop(name) {
                continue;
            }
            out_headers.append(name, value.clone());
        }
        // 防中间代理缓冲 SSE（gateway 同款）。
        if is_sse {
            out_headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
        }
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
    let send = st.client.post(&url).json(&req).send();
    let resp = match tokio::time::timeout(UPSTREAM_TIMEOUT, send).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            tracing::warn!(%e, "login upstream failed");
            return (StatusCode::BAD_GATEWAY, "rs-iot unreachable").into_response();
        }
        Err(_) => {
            tracing::warn!("login upstream timed out");
            return (StatusCode::GATEWAY_TIMEOUT, "rs-iot timeout").into_response();
        }
    };
    let status = resp.status();
    // 透传上游 content-type（核心 401 是 text/plain，硬标 application/json 会误导客户端
    // 去 parse JSON，A12）；缺失时回落 application/json。
    let content_type = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    // 透传 Set-Cookie（须在 text() 消费 resp 前取出；可能多条）。
    let set_cookies: Vec<HeaderValue> = resp
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .cloned()
        .collect();
    // 读体失败（上游中途断开/截断）→ 502，**不得**洗成 200 空体（A4）。
    let text = match tokio::time::timeout(UPSTREAM_TIMEOUT, resp.text()).await {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => {
            tracing::warn!(%e, "login upstream body read failed");
            return (StatusCode::BAD_GATEWAY, "rs-iot body read failed").into_response();
        }
        Err(_) => {
            tracing::warn!("login upstream body read timed out");
            return (StatusCode::GATEWAY_TIMEOUT, "rs-iot timeout").into_response();
        }
    };
    let mut builder = Response::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, content_type);
    for c in &set_cookies {
        builder = builder.header(axum::http::header::SET_COOKIE, c);
    }
    builder.body(Body::from(text)).unwrap_or_else(|e| {
        tracing::error!(%e, "build login response failed");
        (StatusCode::INTERNAL_SERVER_ERROR, "rsiot-web error").into_response()
    })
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

/// 计算要摘除的请求头名集合：固定 hop-by-hop 清单 ∪ `Connection:` 头按逗号点名的头。
///
/// RFC 7230 §6.1 要求代理删除 `Connection` 字段里点名的任意头（如
/// `Connection: X-Hop` 则 `X-Hop` 也是 hop-by-hop），固定清单不够——2026-12-28 审查 A14。
fn hop_drop_set(headers: &HeaderMap) -> HashSet<String> {
    let mut drop: HashSet<String> = [
        "host",
        "connection",
        "proxy-authorization",
        "proxy-authenticate",
        "te",
        "trailers",
        "transfer-encoding",
        "upgrade",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    // 可能有多条 Connection 头；逐条按逗号拆 token。
    for value in headers.get_all(axum::http::header::CONNECTION).iter() {
        if let Ok(s) = value.to_str() {
            for token in s.split(',') {
                let t = token.trim().to_ascii_lowercase();
                if !t.is_empty() {
                    drop.insert(t);
                }
            }
        }
    }
    drop
}

/// 从 query 串提取 `token=<jwt>` 值（gateway `extract_query_token` 同款）。
fn extract_query_token(query: &str) -> Option<String> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("token=").map(|s| s.to_string()))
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

    /// `Connection:` 点名的头进入摘除集合（A14）；固定清单项恒在。
    #[test]
    fn hop_drop_set_includes_connection_named_tokens() {
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::header::CONNECTION,
            HeaderValue::from_static("X-Hop, keep-alive, TE"),
        );
        let drop = hop_drop_set(&h);
        assert!(drop.contains("x-hop"), "Connection 点名的头应被摘除");
        assert!(drop.contains("keep-alive"));
        assert!(drop.contains("te"));
        assert!(drop.contains("host"), "固定清单项恒在");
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
}
