//! 静态资源：rust-embed 嵌入 `frontend-v2/dist`，SPA fallback 到 index.html。
//!
//! 与 gateway `static_assets.rs::serve` 同款逻辑（同一 dist、同一缓存策略、同一
//! SPA 启发式），抽出来是因为本 crate 不引 gateway 的其余能力。
//!
//! 嵌入路径以 `CARGO_MANIFEST_DIR`（crates/rsiot-web/）为基准解析。
//! rust-embed 重建陷阱：改 dist 后须 `touch src/static_assets.rs` 再重建。

use axum::body::Body;
use axum::http::header;
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

/// 嵌入管理台 v2 构建产物（`frontend-v2/dist`，与 gateway 嵌入的是同一份）。
#[derive(RustEmbed)]
#[folder = "../../frontend-v2/dist"]
struct FrontendAsset;

/// 静态资源 handler（Router fallback）：命中返文件；带扩展名未命中 404（防断链
/// 资源被当 HTML 返致控制台 Unexpected token）；无扩展名未命中回 index.html
/// （SPA history 模式，vue-router 接管）。缓存策略：`assets/` 哈希名 → immutable
/// 一年；其余 → no-cache（部署后旧 index.html 立即失效）。
pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let file = if path.is_empty() { "index.html" } else { path };
    let cache_value = if file.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    if let Some(content) = FrontendAsset::get(file) {
        let mime = mime_guess::from_path(file).first_or_octet_stream();
        Response::builder()
            .header(
                header::CONTENT_TYPE,
                HeaderValue::from_str(mime.as_ref()).unwrap(),
            )
            .header(
                header::CACHE_CONTROL,
                HeaderValue::from_str(cache_value).unwrap(),
            )
            .body(Body::from(content.data.into_owned()))
            .unwrap()
    } else if path.contains('.') {
        (StatusCode::NOT_FOUND, "not found").into_response()
    } else {
        match FrontendAsset::get("index.html") {
            Some(content) => Response::builder()
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(
                    header::CACHE_CONTROL,
                    HeaderValue::from_str("no-cache").unwrap(),
                )
                .body(Body::from(content.data.into_owned()))
                .unwrap(),
            None => (StatusCode::NOT_FOUND, "frontend not built").into_response(),
        }
    }
}
