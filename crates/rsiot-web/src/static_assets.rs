//! 静态资源：默认 rust-embed 嵌入 `frontend-v2/dist`；配置外置 `dist` 后从磁盘现读。
//!
//! 两种来源共用同一套 HTTP 口径（2026-12-28 审查后补齐 + T5 外置化）：
//! - **零拷贝**（内嵌）：release 下嵌入数据是 `Cow::Borrowed(&'static [u8])`，直接
//!   `Body::from` 静态字节，省掉每请求一次全量 memcpy（A11）；
//! - **ETag + 304**：`no-cache` 的 index.html/bundle 加弱 ETag 并处理 `If-None-Match`，
//!   导航不再每次重传整包（A10）；
//! - **`/api/*` 未匹配前缀 404**：不再回落成 SPA HTML 200（前端写错前缀会误判成功，A13）；
//! - **方法限制**：仅 GET/HEAD，其余 405（A17）；
//! - **外置 dist**（T5）：每次请求现读文件系统（改前端 dist 无需重编 Rust），
//!   同样的 SPA fallback / 缺失资源 404 / 路径穿越拒绝。
//!
//! 嵌入路径以 `CARGO_MANIFEST_DIR`（crates/rsiot-web/）为基准解析。
//! rust-embed 重建陷阱：改 dist 后须 `touch src/static_assets.rs` 再重建。

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path};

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

/// 静态资源 handler（内嵌模式，Router fallback）。
pub async fn serve(uri: Uri, method: Method, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/').to_string();
    if let Some(resp) = guard(&path, &method) {
        return resp;
    }
    let is_head = method == Method::HEAD;

    let file = if path.is_empty() { "index.html" } else { &path };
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

/// 外置 dist handler（T5）：从 `root` 现读（改盘即生效），HTTP 口径与内嵌一致。
pub fn serve_dir(root: &Path, uri: &Uri, method: Method, headers: &HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/').to_string();
    if let Some(resp) = guard(&path, &method) {
        return resp;
    }
    let is_head = method == Method::HEAD;
    let file = if path.is_empty() { "index.html" } else { &path };
    if !is_safe_rel(file) {
        return (StatusCode::BAD_REQUEST, "invalid path").into_response();
    }
    let immutable = file.starts_with("assets/");

    let candidate = root.join(file);
    if candidate.is_file() {
        return match std::fs::read(&candidate) {
            Ok(bytes) => file_response(file, Cow::Owned(bytes), immutable, is_head, headers),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("read: {e}")).into_response(),
        };
    }
    if path.contains('.') {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    // SPA fallback：非文件路径回 index.html。
    match std::fs::read(root.join("index.html")) {
        Ok(bytes) => file_response("index.html", Cow::Owned(bytes), false, is_head, headers),
        Err(_) => (StatusCode::NOT_FOUND, "frontend not built").into_response(),
    }
}

/// 两种来源共用守卫：未知 `/api/*` 404 + 非 GET/HEAD 405。
fn guard(path: &str, method: &Method) -> Option<Response> {
    if path == "api" || path.starts_with("api/") {
        return Some((StatusCode::NOT_FOUND, "not found").into_response());
    }
    if *method != Method::GET && *method != Method::HEAD {
        return Some(
            (
                StatusCode::METHOD_NOT_ALLOWED,
                [(header::ALLOW, "GET, HEAD")],
                "method not allowed",
            )
                .into_response(),
        );
    }
    None
}

/// 外置 dist 相对路径安全：拒绝 `..`、绝对路径、反斜杠与 NUL。
fn is_safe_rel(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\\')
        && !rel.contains('\0')
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_rel_rejects_traversal() {
        assert!(is_safe_rel("index.html"));
        assert!(is_safe_rel("assets/index.js"));
        assert!(!is_safe_rel("../Cargo.toml"));
        assert!(!is_safe_rel("/etc/passwd"));
        assert!(!is_safe_rel("assets/../../x"));
        assert!(!is_safe_rel("a\\b"));
        assert!(!is_safe_rel(""));
    }

    #[test]
    fn guard_rejects_api_and_non_get() {
        assert!(guard("api/v1/x", &Method::GET).is_some());
        assert!(guard("api", &Method::GET).is_some());
        assert_eq!(
            guard("index.html", &Method::POST).map(|r| r.status()),
            Some(StatusCode::METHOD_NOT_ALLOWED)
        );
        assert!(guard("index.html", &Method::GET).is_none());
        assert!(guard("index.html", &Method::HEAD).is_none());
    }
}
