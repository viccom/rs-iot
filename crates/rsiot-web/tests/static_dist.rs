//! T5：`rsiot-web` 可选外置 dist（`dist` / `RSIOT_WEB_DIST`）。
//!
//! 两态断言：
//! - 未配置 → 编译期内嵌 `frontend-v2/dist`（SPA fallback / 静态方法限制 / 未知 `/api/*` 404 不变）；
//! - 配置目录 → 文件系统现读（改盘即生效、无需重编 Rust），口径与内嵌一致
//!   （ETag/304、缺失资源 404、SPA fallback、路径穿越拒绝）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use tower::ServiceExt;

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rsiot-web-dist-{}-{tag}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn app_with_dist(dist: Option<PathBuf>) -> axum::Router {
    let st = rsiot_web::WebState::new_with_dist("http://127.0.0.1:9".into(), dist).unwrap();
    rsiot_web::build_router(st)
}

async fn send(
    app: axum::Router,
    method: Method,
    uri: &str,
    extra: Option<(&str, &str)>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some((k, v)) = extra {
        builder = builder.header(k, v);
    }
    let resp = app
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), 4 << 20)
        .await
        .unwrap()
        .to_vec();
    (status, headers, body)
}

async fn get(app: axum::Router, uri: &str) -> (StatusCode, HeaderMap, String) {
    let (s, h, b) = send(app, Method::GET, uri, None).await;
    (s, h, String::from_utf8_lossy(&b).to_string())
}

#[tokio::test]
async fn default_state_serves_embedded_frontend() {
    let app = app_with_dist(None);
    let (s, _, html) = get(app.clone(), "/").await;
    assert_eq!(s, StatusCode::OK, "embedded index");
    assert!(html.contains("rs-iot 管理台"), "embedded index: {html}");

    let needle = "src=\"/";
    let i = html.find(needle).expect("index 引用入口 bundle");
    let rest = &html[i + needle.len()..];
    let asset = &rest[..rest.find('"').unwrap()];
    let (s, h, js) = get(app.clone(), &format!("/{asset}")).await;
    assert_eq!(s, StatusCode::OK, "embedded asset /{asset}");
    assert!(h
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("javascript"));
    assert!(js.contains("/api/rsiot/api/v1"), "embedded build API base");

    // SPA fallback 与缺失资源 404
    let (s, _, spa) = get(app.clone(), "/instances/abc").await;
    assert_eq!(s, StatusCode::OK);
    assert!(spa.contains("rs-iot 管理台"));
    let (s, _, _) = get(app, "/assets/does-not-exist.js").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn external_dist_is_served_from_disk_and_hot_reloads() {
    let dir = temp_dir("external");
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<html>EXT-INDEX-V1</html>").unwrap();
    std::fs::write(dir.join("assets/app.js"), "// ext-app-js").unwrap();

    let app = app_with_dist(Some(dir.clone()));
    let (s, _, html) = get(app.clone(), "/").await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("EXT-INDEX-V1"), "external index: {html}");

    let (s, h, js) = get(app.clone(), "/assets/app.js").await;
    assert_eq!(s, StatusCode::OK);
    assert!(js.contains("ext-app-js"));
    assert!(h
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("javascript"));

    // SPA fallback（非文件路径）
    let (s, _, spa) = get(app.clone(), "/some/route").await;
    assert_eq!(s, StatusCode::OK);
    assert!(spa.contains("EXT-INDEX-V1"));

    // 带扩展名的缺失资源 404（不回落 HTML）
    let (s, _, _) = get(app.clone(), "/assets/missing.js").await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // 未知 /api/* 前缀 404（不回落 HTML）
    let (s, _, _) = get(app.clone(), "/api/v1/user/login").await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // 方法限制
    let (s, h, _) = send(app.clone(), Method::POST, "/some/route", None).await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(h.get("allow").unwrap(), "GET, HEAD");

    // ETag + 304
    let (_, h, _) = get(app.clone(), "/").await;
    let etag = h.get("etag").expect("ETag").to_str().unwrap().to_string();
    let (s, _, body) = send(
        app.clone(),
        Method::GET,
        "/",
        Some(("if-none-match", &etag)),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());

    // 改盘即生效（无需重建/重启）
    std::fs::write(dir.join("index.html"), "<html>EXT-INDEX-V2</html>").unwrap();
    let (s, _, html) = get(app.clone(), "/").await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("EXT-INDEX-V2"), "hot reload: {html}");

    // 路径穿越拒绝（不得读到 dist 之外）
    std::fs::write(dir.parent().unwrap().join("rsiot-web-secret.txt"), "SECRET").unwrap();
    let (s, _, body) = get(app, "/../rsiot-web-secret.txt").await;
    assert_ne!(s, StatusCode::OK, "traversal must not escape dist: {body}");
    let _ = std::fs::remove_file(dir.parent().unwrap().join("rsiot-web-secret.txt"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_parse_dist_and_validate() {
    let cfg = rsiot_web::WebConfig::parse(
        r#"
listen = "127.0.0.1:21020"
rsiot_base = "http://127.0.0.1:21000"
dist = "/opt/rsiot/frontend-dist"
"#,
    )
    .unwrap();
    assert_eq!(cfg.listen, "127.0.0.1:21020");
    assert_eq!(cfg.rsiot_base, "http://127.0.0.1:21000");
    assert_eq!(cfg.dist, Some(PathBuf::from("/opt/rsiot/frontend-dist")));

    let cfg_min = rsiot_web::WebConfig::parse("").unwrap();
    assert_eq!(cfg_min.dist, None, "缺省必须为内嵌（None）");
    assert_eq!(cfg_min.listen, "127.0.0.1:20020");
    assert_eq!(cfg_min.rsiot_base, "http://127.0.0.1:20000");

    // validate_dist：目录且含 index.html 才通过
    let dir = temp_dir("validate");
    assert!(
        rsiot_web::validate_dist(&dir).is_err(),
        "缺 index.html 应拒绝"
    );
    std::fs::write(dir.join("index.html"), "<html></html>").unwrap();
    assert_eq!(rsiot_web::validate_dist(&dir).unwrap(), dir);
    assert!(rsiot_web::validate_dist(&dir.join("nope")).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
