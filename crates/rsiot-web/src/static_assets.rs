//! 静态资源：rust-embed 嵌入 `frontend-v2/dist`，SPA fallback 到 index.html。
//!
//! 与 gateway `static_assets.rs::serve` 同源，本次审查后补齐四点（2026-12-28）：
//! - **零拷贝**：release 下嵌入数据是 `Cow::Borrowed(&'static [u8])`，直接 `Body::from`
//!   静态字节，省掉每请求一次全量 memcpy（A11）；
//! - **ETag + 304**：`no-cache` 的 index.html/bundle 加弱 ETag 并处理 `If-None-Match`，
//!   导航不再每次重传整包（A10）；
//! - **`/api/*` 未匹配前缀 404**：不再回落成 SPA HTML 200（前端写错前缀会误判成功，A13）；
//! - **方法限制**：仅 GET/HEAD，其余 405（A17）。
//!
//! 嵌入路径以 `CARGO_MANIFEST_DIR`（crates/rsiot-web/）为基准解析。
//! rust-embed 重建陷阱：改 dist 后须 `touch src/static_assets.rs` 再重建。

use std::borrow::Cow;
use std::hash::{Hash, Hasher};

use axum::body::Body;
use axum::http::header::{self, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use rust_embed::RustEmbed;

/// 嵌入管理台 v2 构建产物（`frontend-v2/dist`，与 gateway 嵌入的是同一份）。
#[derive(RustEmbed)]
#[folder = "../../frontend-v2/dist"]
struct FrontendAsset;

/// 静态资源 handler（Router fallback）。
pub async fn serve(uri: Uri, method: Method, headers: HeaderMap) -> Response {
    // 未知 `/api/*` 前缀（如前端误写的 `/api/v1/...`）不回 SPA HTML——返回 404 让错误暴露。
    let path = uri.path().trim_start_matches('/');
    if path == "api" || path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    // 仅 GET/HEAD（其余方法对静态资源无意义；SPA 的 POST 也不该回 HTML）。
    if method != Method::GET && method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
            "method not allowed",
        )
            .into_response();
    }
    let is_head = method == Method::HEAD;

    let file = if path.is_empty() { "index.html" } else { path };
    let immutable = file.starts_with("assets/");

    if let Some(content) = FrontendAsset::get(file) {
        return file_response(file, content.data, immutable, is_head, &headers);
    }
    if path.contains('.') {
        // 带扩展名的路径视为静态文件缺失 → 404（防断链资源被当 HTML 返致控制台报错）。
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    // SPA fallback：非文件路径（如 /login）回 index.html，交给 vue-router 处理。
    match FrontendAsset::get("index.html") {
        Some(content) => file_response("index.html", content.data, false, is_head, &headers),
        None => (StatusCode::NOT_FOUND, "frontend not built").into_response(),
    }
}

/// 构造文件响应：缓存策略 + 弱 ETag（非 immutable 资源）+ HEAD 空体（保留真实 content-length）。
fn file_response(
    file: &str,
    data: Cow<'static, [u8]>,
    immutable: bool,
    is_head: bool,
    req_headers: &HeaderMap,
) -> Response {
    let mime = mime_guess::from_path(file).first_or_octet_stream();
    let cache = if immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    // 零拷贝：Borrowed → 静态 Bytes；Owned（debug 模式从磁盘读）→ 接管 Vec。
    let bytes: Bytes = match data {
        Cow::Borrowed(b) => Bytes::from_static(b),
        Cow::Owned(v) => Bytes::from(v),
    };
    let len = bytes.len();

    let mut builder = Response::builder()
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_str(mime.as_ref())
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
        )
        .header(header::CACHE_CONTROL, HeaderValue::from_static(cache));

    // 非 immutable 资源加弱 ETag 并支持 304（A10）。哈希基于内容，内容变则 ETag 变。
    if !immutable {
        let etag = weak_etag(&bytes);
        // If-None-Match 命中 → 304（无体）。
        if req_headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.split(',').any(|t| t.trim() == etag))
        {
            return Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(header::ETAG, etag)
                .header(header::CACHE_CONTROL, HeaderValue::from_static(cache))
                .body(Body::empty())
                .unwrap();
        }
        builder = builder.header(header::ETAG, etag);
    }

    if is_head {
        // HEAD：返回同样的头，但空体；显式 content-length 保留真实长度。
        return builder
            .header(header::CONTENT_LENGTH, len)
            .body(Body::empty())
            .unwrap();
    }
    builder.body(Body::from(bytes)).unwrap()
}

/// 弱 ETag：`W/"<len>-<hash>"`（帧内确定性哈希；内容变则变）。
fn weak_etag(bytes: &Bytes) -> HeaderValue {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    let tag = format!("W/\"{}-{:016x}\"", bytes.len(), h.finish());
    HeaderValue::from_str(&tag).unwrap_or_else(|_| HeaderValue::from_static("W/\"0\""))
}
