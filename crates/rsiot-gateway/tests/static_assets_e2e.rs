//! Task1 静态资源服务端到端测。
//!
//! 验证 gateway `build_router` fallback 到 `static_assets::serve` 的两条关键路径：
//! 1. 根路径 `/` 返回嵌入的 index.html（rust-embed 嵌入 frontend-v2/dist）。
//! 2. SPA fallback：未命中的非文件路径（如 `/login`）回退 index.html（vue-router history 模式）。
//!
//! 另验证静态资源与 `/api/*` 反代不互相串扰（fallback 优先级低于 nest_service）——
//! 对标 health_e2e.rs 的 spawn 模式。

use std::sync::Arc;

use axum::routing::any;
use axum::Router;
use rsiot_gateway::{build_router, GwConfig, GwState};

/// 起一个 axum 服务在 :0（OS 分配端口），返回监听 URL。
async fn spawn(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", l.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(l, router).await;
    });
    url
}

/// 构造测试 GwState（上游指向不存在的端口无妨——静态资源测试不打上游）。
fn test_state() -> Arc<GwState> {
    let cfg = GwConfig {
        listen: "127.0.0.1:0".into(),
        rsiot_base: "http://127.0.0.1:8790".into(),
        serve_base: "http://127.0.0.1:8787".into(),
        jwt_secret: "s".into(),
        serve_token: "t".into(),
        reasonix: Default::default(),
        hmi_dist: None,
        hmi_widgets_dir: None,
    };
    Arc::new(GwState::from_config(&cfg).expect("state"))
}

/// `GET /` 返回嵌入的 index.html，状态 200。
///
/// 验证意图（规则7）：rust-embed 在编译期把 frontend-v2/dist/index.html 嵌入二进制，
/// fallback 必须把它吐出来——这是 gateway 作为前端入口的存在性判据。
///
/// 断言特征：真实 Vue 构建的 index.html 必含 `<div id="app">`（Vue mount 点）。
/// （T4 起 placeholder dist 已替换为真实 Vue build。）
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn root_serves_index_html() {
    let gw = spawn(build_router(test_state())).await;
    let resp = reqwest::get(format!("{gw}/")).await.expect("request");
    assert_eq!(resp.status(), 200);
    // shell 必须 no-cache：否则浏览器启发式缓存旧 index.html，升级部署后引用
    // 已删除的 hash 资产（2026-10-28 前端整合线上旧 bundle 问题的半边根因）。
    assert_eq!(
        resp.headers().get(reqwest::header::CACHE_CONTROL).unwrap(),
        "no-cache",
        "SPA shell must be revalidated every time"
    );
    let body = resp.text().await.expect("body");
    assert!(
        body.contains("<div id=\"app\">"),
        "expected embedded Vue index.html (app mount point); got:\n{body}"
    );
}

/// 嵌入的必须是**管理台 v2**（`frontend-v2/dist`）：`GET /` 的响应体与磁盘上的
/// `frontend-v2/dist/index.html` 逐字节一致。
///
/// 验证意图（2026-12-28 阶段 B 切换）：v1/v2 的 index.html 都含 `<div id="app">`，
/// 上面的用例对「嵌错目录」不敏感——本用例把 embed 目录钉死到 v2 构建产物，
/// 谁把 `#[folder]` 改回 v1（或任何别的目录）都会在这里红。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_index_is_the_frontend_v2_build() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../frontend-v2/dist");
    let on_disk = std::fs::read(dist.join("index.html"))
        .expect("frontend-v2/dist/index.html 须存在（先 cd frontend-v2 && npm run build）");
    let gw = spawn(build_router(test_state())).await;
    let resp = reqwest::get(format!("{gw}/")).await.expect("request");
    assert_eq!(resp.status(), 200);
    let body = resp.bytes().await.expect("body");
    assert_eq!(
        body.as_ref(),
        on_disk.as_slice(),
        "嵌入的 index.html 与 frontend-v2/dist/index.html 不一致：#[folder] 指错了目录，或改了 dist 后没重建 gateway"
    );
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("<title>rs-iot 管理台</title>"),
        "管理台 v2 标题；实为 v1 或其它构建"
    );
    // v2 入口引用的每个 hash 资源都必须已嵌入（防只嵌了 index 的半截构建）；
    // 文件名随构建变化，从 index.html 动态取。
    let mut entry_asset = String::new();
    for cap in text
        .split("src=\"/")
        .skip(1)
        .chain(text.split("href=\"/").skip(1))
    {
        let name = cap.split('"').next().expect("asset name");
        if !name.starts_with("assets/") {
            continue;
        }
        let r = reqwest::get(format!("{gw}/{name}")).await.expect("asset");
        assert_eq!(r.status(), 200, "index.html 引用的资源 {name} 未嵌入");
        if name.ends_with(".js") && entry_asset.is_empty() {
            entry_asset = name.to_string();
        }
    }

    // 嵌入的入口 bundle 必须按 **gateway 基址**构建（`VITE_API_BASE=/api/rsiot/api/v1`，
    // 见 `frontend-v2/.env.production`）：gateway 只反代 `/api/rsiot/*`，`/api/v1/*`
    // 会落到本文件的 SPA fallback 返回 index.html——页面能打开但所有 API 拿到 HTML
    // （2026-12-28 切换首次部署实测）。基址字面量在编译期被 Vite 内联进入口 bundle，
    // 故直接查 bundle 内容。
    assert!(
        !entry_asset.is_empty(),
        "index.html 未引用任何 .js 入口；v2 构建形态变了，本守卫需同步"
    );
    let js = reqwest::get(format!("{gw}/{entry_asset}"))
        .await
        .expect("entry asset")
        .text()
        .await
        .expect("entry asset body");
    assert!(
        js.contains("/api/rsiot/api/v1"),
        "嵌入的入口 bundle 不含 gateway API 基址 `/api/rsiot/api/v1`：\
         这是不带 frontend-v2/.env.production 的构建（或该文件被改坏），经 gateway 部署后\
         页面能打开但所有 API 请求拿到 HTML"
    );
    // 登录入口同理：经 gateway 部署时登录必须走免鉴权的 `/api/gw/login`（gateway 的
    // JWT 中间件会拦下 `/api/rsiot/api/v1/user/login`）。字面量在两种构建里都在
    // （由 VITE_API_BASE 在运行时分支），这里只防"gateway 登录入口被整个删掉"；
    // 真实链路由 `frontend-v2/e2e/gateway-deploy.spec.ts`（设 GW_BASE）端到端覆盖。
    assert!(
        js.contains("/api/gw/login"),
        "嵌入的入口 bundle 不含 gateway 免鉴权登录入口 `/api/gw/login`"
    );
}

/// `GET /assets/<hash>.js` 带 immutable 缓存头（vite 哈希文件名，内容变即换名）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hashed_assets_are_immutable() {
    let gw = spawn(build_router(test_state())).await;
    // 先从 index.html 提真实 asset 路径（不硬编码 hash）。
    let index = reqwest::get(format!("{gw}/")).await.expect("index");
    let body = index.text().await.expect("body");
    let asset = body
        .split("src=\"/")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("index references a hashed asset");
    assert!(asset.starts_with("assets/"), "asset path: {asset}");
    let resp = reqwest::get(format!("{gw}/{asset}")).await.expect("asset");
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers().get(reqwest::header::CACHE_CONTROL).unwrap(),
        "public, max-age=31536000, immutable"
    );
}

/// `GET /login`（未命中的非文件路径）SPA fallback 到 index.html。
///
/// 验证意图（规则7）：vue-router history 模式要求所有非文件路径回退 index.html，
/// 由前端路由接管——否则刷新 `/login` 直接 404 破坏 SPA。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spa_fallback_returns_index_html() {
    let gw = spawn(build_router(test_state())).await;
    let resp = reqwest::get(format!("{gw}/login")).await.expect("request");
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.expect("body");
    assert!(
        body.contains("<div id=\"app\">"),
        "SPA fallback to index.html (app mount point)"
    );
}

/// `GET /assets/missing.js`（带扩展名的缺失资源）返回 404，不回退 index.html。
///
/// 验证意图（规则7）：带扩展名的路径必为静态文件（非 SPA 路由），缺失资源若回退
/// index.html（HTML），浏览器会把 HTML 当 JS 解析，控制台刷 "Unexpected token '<'"，
/// 淹没真实错误。对标 rust-embed 官方 axum-spa 范例（T1 审查 I1 follow-up）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_asset_with_extension_returns_404() {
    let gw = spawn(build_router(test_state())).await;
    let resp = reqwest::get(format!("{gw}/assets/missing.js"))
        .await
        .expect("request");
    assert_eq!(resp.status(), 404, "missing asset must 404, not index.html");
    let body = resp.text().await.expect("body");
    assert!(
        !body.contains("<div id=\"app\">"),
        "missing asset must not fall back to index.html; got:\n{body}"
    );
}

/// 静态资源 fallback 优先级低于 `/api/*`：访问 `/api/gw/health` 不被 fallback 拦截。
///
/// 验证意图（规则7）：fallback 是"最后兜底"，已注册的 `/api/gw/health` 路由必须优先命中。
/// 否则静态资源吞掉 API 请求，gateway 核心功能失效。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn api_route_not_shadowed_by_fallback() {
    // 上游指向一个 mock，rsiot health 探针会判定其在线状态。
    let mock = spawn(Router::new().route("/api/v1/sysstatus", any(|| async { "ok" }))).await;
    let cfg = GwConfig {
        listen: "127.0.0.1:0".into(),
        rsiot_base: mock.clone(),
        serve_base: mock,
        jwt_secret: "s".into(),
        serve_token: "t".into(),
        reasonix: Default::default(),
        hmi_dist: None,
        hmi_widgets_dir: None,
    };
    let st = Arc::new(GwState::from_config(&cfg).expect("state"));
    let gw = spawn(build_router(st)).await;

    let body: serde_json::Value = reqwest::get(format!("{gw}/api/gw/health"))
        .await
        .expect("request")
        .json()
        .await
        .expect("json");
    // 拿到 JSON 响应证明走的是 health handler 而非静态 fallback（后者返 HTML）。
    assert_eq!(body["rsiot"], "online");
    assert_eq!(body["serve"], "online");
}

/// 静态资源免鉴权：`GET /` 不带 JWT 也返 200（前端登录页要先加载才能提交凭证）。
///
/// 验证意图（规则7）：auth 边界是 `/api/*`——非 API 路径必须公开，否则 SPA 启动循环
/// （没 token 看不到登录页，没登录页又拿不到 token）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn static_assets_do_not_require_jwt() {
    let gw = spawn(build_router(test_state())).await;
    let resp = reqwest::Client::new()
        .get(format!("{gw}/"))
        .send()
        .await
        .expect("request");
    assert_eq!(resp.status(), 200, "static assets must be public (no JWT)");
}
