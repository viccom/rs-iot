//! rsiot-web 库入口。
//!
//! 逻辑放库、`main.rs` 只做 IO 编排——便于集成测试直接驱动 [`build_router`]
//! （对标 rsiot-gateway 的 `lib.rs`/`main.rs` 划分）。
//!
//! 定位见 `docs/designs/2026-12-28-product-distribution-forms.md`：rs-iot 核心是纯 API
//! 服务器，本 crate 是**最薄**的前端宿主——默认编译期嵌入 `frontend-v2/dist`，也可经
//! `dist` / `RSIOT_WEB_DIST` 指向外置目录（T5：改前端不重编 Rust）。运行期只做
//! 三件事：静态页 + SPA fallback；`/api/rsiot/*` 反代（REST/SSE 裸字节流透传）；
//! `/api/gw/login` 登录转发。不做 serve 反代/供应商/附件/JWT 本地校验（鉴权由核心完成）。

pub mod proxy;
pub mod static_assets;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;

pub use proxy::UPSTREAM_TIMEOUT;

/// 默认配置文件名（cwd 下若存在则加载；不存在则用内置默认值）。
pub const DEFAULT_CONFIG_FILE: &str = "rsiot-web.toml";

/// 运行配置（来自 TOML 或环境变量覆盖）。
#[derive(Clone, Debug)]
pub struct WebConfig {
    /// 监听地址（`listen` / `RSIOT_WEB_LISTEN`）。
    pub listen: String,
    /// rs-iot API 基址（`rsiot_base` / `RSIOT_WEB_RSIOT_BASE`）。
    pub rsiot_base: String,
    /// 可选外置前端 dist 目录（`dist` / `RSIOT_WEB_DIST`）；None = 编译期内嵌。
    pub dist: Option<PathBuf>,
}

/// `RSIOT_WEB_DIST` 环境变量（空串视为未设置）。
fn env_dist() -> Option<PathBuf> {
    std::env::var("RSIOT_WEB_DIST")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
}

impl WebConfig {
    /// 内置默认值（无配置文件时；环境变量覆盖）。
    pub fn defaults() -> Self {
        Self {
            listen: std::env::var("RSIOT_WEB_LISTEN").unwrap_or_else(|_| "127.0.0.1:20020".into()),
            rsiot_base: std::env::var("RSIOT_WEB_RSIOT_BASE")
                .unwrap_or_else(|_| "http://127.0.0.1:20000".into()),
            dist: env_dist(),
        }
    }

    /// 解析 TOML 文本（不读环境变量，供测试与 [`WebConfig::load`] 复用）。
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        #[derive(serde::Deserialize, Default)]
        struct FileCfg {
            listen: Option<String>,
            rsiot_base: Option<String>,
            dist: Option<String>,
        }
        let f: FileCfg = toml::from_str(raw)?;
        Ok(Self {
            listen: f.listen.unwrap_or_else(|| "127.0.0.1:20020".into()),
            rsiot_base: f
                .rsiot_base
                .unwrap_or_else(|| "http://127.0.0.1:20000".into()),
            dist: f.dist.filter(|s| !s.trim().is_empty()).map(PathBuf::from),
        })
    }

    /// 从 TOML 文件读取；**文件读取或解析失败一律返回 Err**（调用方决定是否容忍）。
    ///
    /// 缺失字段回落默认值（容错），但**语法错误不降级**——静默用默认值启动会让
    /// 打错配置的部署连错上游而不自知（2026-12-28 审查 A1）。
    /// 环境变量（`RSIOT_WEB_LISTEN` / `RSIOT_WEB_RSIOT_BASE` / `RSIOT_WEB_DIST`）优先于文件。
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(path).with_context(|| format!("read {path}"))?;
        let mut cfg = Self::parse(&raw).with_context(|| format!("parse {path}"))?;
        if let Ok(v) = std::env::var("RSIOT_WEB_LISTEN") {
            cfg.listen = v;
        }
        if let Ok(v) = std::env::var("RSIOT_WEB_RSIOT_BASE") {
            cfg.rsiot_base = v;
        }
        if let Some(v) = env_dist() {
            cfg.dist = Some(v);
        }
        Ok(cfg)
    }
}

/// 校验外置 dist：目录存在且含 `index.html`（启动即拒绝坏配置，不带到运行期）。
pub fn validate_dist(path: &Path) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(path.is_dir(), "dist 目录不存在: {}", path.display());
    anyhow::ensure!(
        path.join("index.html").is_file(),
        "dist 目录缺少 index.html: {}",
        path.display()
    );
    Ok(path.to_path_buf())
}

/// 解析运行配置：位置参数 > `RSIOT_WEB_CONFIG` > cwd 默认文件 > 内置默认值。
///
/// **显式指定的路径（位置参数 / `RSIOT_WEB_CONFIG`）读取或解析失败即报错退出**；
/// cwd 默认文件存在但损坏同样报错；三者都没有才回落默认值（A1 修复）。
pub fn resolve_config() -> anyhow::Result<WebConfig> {
    if let Some(arg) = std::env::args().nth(1) {
        if arg == "-h" || arg == "--help" {
            println!(
                "用法: rsiot-web [config.toml]\n  \
                 或设 RSIOT_WEB_CONFIG=<path>；\n \
                 listen/rsiot_base/dist 可经 RSIOT_WEB_LISTEN / RSIOT_WEB_RSIOT_BASE / RSIOT_WEB_DIST 覆盖\n \
                 （dist 缺省使用编译期内嵌 frontend-v2/dist）。"
            );
            std::process::exit(0);
        }
        return WebConfig::load(&arg).with_context(|| format!("load config {arg}"));
    }
    if let Ok(path) = std::env::var("RSIOT_WEB_CONFIG") {
        return WebConfig::load(&path)
            .with_context(|| format!("load config {path} (from RSIOT_WEB_CONFIG)"));
    }
    if std::path::Path::new(DEFAULT_CONFIG_FILE).is_file() {
        return WebConfig::load(DEFAULT_CONFIG_FILE)
            .with_context(|| format!("load default {DEFAULT_CONFIG_FILE}"));
    }
    tracing::info!(
        "no config file found; using built-in defaults (listen=127.0.0.1:20020, rsiot_base=http://127.0.0.1:20000)"
    );
    Ok(WebConfig::defaults())
}

/// 校验并规范化 `rsiot_base`：必须是绝对的 http(s) URL，去掉尾斜杠。
///
/// 尾斜杠会让拼接产生 `//path` 而核心（matchit）不折叠、全部 404；缺 scheme 则
/// 每个请求都 502（2026-12-28 审查 A6）。此处**启动即拒绝**，不带到运行期。
pub fn validate_base(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    let url = reqwest::Url::parse(trimmed)
        .with_context(|| format!("rsiot_base 不是合法 URL: {raw:?}"))?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https"),
        "rsiot_base scheme 必须是 http/https，得到 {:?}（{raw:?}）",
        url.scheme()
    );
    anyhow::ensure!(url.has_host(), "rsiot_base 缺少主机名: {raw:?}");
    Ok(trimmed.trim_end_matches('/').to_string())
}

/// 共享状态（注入 Router；`client` 全连接池复用，REST 与 SSE 同一 Client）。
#[derive(Clone)]
pub struct WebState {
    /// 复用的 HTTP 客户端（连池共享）。
    pub client: reqwest::Client,
    /// 核心 API 基址（已去尾斜杠）。
    pub rsiot_base: String,
    /// 外置前端 dist 目录；None = 编译期内嵌 `frontend-v2/dist`。
    pub dist: Option<PathBuf>,
}

impl WebState {
    /// reqwest 不设全局 timeout——全局 timeout 会截断 SSE 长连接（gateway proxy.rs 同注记），
    /// 只限连接超时。**非流式阶段的上游超时**改在 `proxy::forward` 内按请求施加
    /// （见 [`UPSTREAM_TIMEOUT`]，A2 修复）。
    pub fn new(rsiot_base: String) -> anyhow::Result<Self> {
        Self::new_with_dist(rsiot_base, None)
    }

    /// 显式指定外置 dist（None = 内嵌）；调用方负责先 [`validate_dist`]。
    pub fn new_with_dist(rsiot_base: String, dist: Option<PathBuf>) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(anyhow::Error::from)?;
        Ok(Self {
            client,
            rsiot_base,
            dist,
        })
    }
}

/// Router 组装：
/// - `/api/gw/login` → 免鉴权登录转发（rs-iot `/api/v1/user/login`，透传 Set-Cookie）；
/// - `/api/rsiot/*` → 反代（nest 剥前缀，路径语义与 gateway 一致）；
/// - 其余 → 静态资源 + SPA fallback（配置 `dist` 用 `static_assets::serve_dir`，否则内嵌 `serve`）。
///
/// 全层加请求级 trace（`TraceLayer`）与 panic 隔离（`CatchPanicLayer`）——后者把
/// handler panic 转 500 而非断连（A9 修复）。
pub fn build_router(st: WebState) -> axum::Router {
    use axum::http::{HeaderMap, Method, Uri};
    use axum::routing::{any, post};
    use tower_http::catch_panic::CatchPanicLayer;
    use tower_http::trace::TraceLayer;
    let dist = st.dist.clone();
    let st = std::sync::Arc::new(st);
    let proxy_st = st.clone();
    axum::Router::new()
        .route("/api/gw/login", post(proxy::login))
        .nest_service(
            "/api/rsiot",
            any(move |req: axum::extract::Request| {
                let st = proxy_st.clone();
                async move { proxy::forward(st, req).await }
            }),
        )
        .fallback(move |uri: Uri, method: Method, headers: HeaderMap| {
            let dist = dist.clone();
            async move {
                match dist {
                    Some(root) => static_assets::serve_dir(&root, &uri, method, &headers),
                    None => static_assets::serve(uri, method, headers).await,
                }
            }
        })
        .with_state(st)
        .layer(TraceLayer::new_for_http())
        .layer(CatchPanicLayer::new())
}
