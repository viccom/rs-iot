//! rsiot-web —— 极简独立前端宿主。
//!
//! 定位（2026-12-28，核心去前端后的「各功能版本前端，换新方案」）：
//! rs-iot 核心是纯 API 服务器（`docs/decisions/2026-12-28-core-drops-embedded-frontend.md`）；
//! gateway 承载 AI 助手等增强入口并独立演进。本 crate 是**最薄**的前端宿主：
//! 编译期嵌入 `frontend-v2/dist`（与 gateway 同一份产物），运行期只做三件事——
//! 1. 静态页 + SPA fallback（免鉴权，登录页要先加载）；
//! 2. `/api/rsiot/*` 反代到 rs-iot（REST 与 SSE 共用裸字节流透传）；
//! 3. `/api/gw/login` 登录转发（免 JWT 端点；其余 API 的 JWT 鉴权由 rs-iot 自身完成）。
//!
//! 与 gateway 的契约对齐是**硬约束**：frontend-v2 生产构建的 `VITE_API_BASE` 固定为
//! `/api/rsiot/api/v1`、登录入口固定 `/api/gw/login`（`frontend-v2/src/api/http.ts` 的
//! `apiBase()`/`loginPath()`），本宿主必须提供同形路由才能直接复用 dist，不重构建。
//! 不做：serve 反代、供应商管理、附件、JWT 本地校验（gateway 全量能力见其 README）。

mod proxy;
mod static_assets;

use std::time::Duration;

use anyhow::Context;

/// 运行配置（来自 TOML 或环境变量覆盖）。
#[derive(Clone, Debug)]
pub struct WebConfig {
    /// 监听地址（`listen` / `RSIOT_WEB_LISTEN`）。
    pub listen: String,
    /// rs-iot API 基址（`rsiot_base` / `RSIOT_WEB_RSIOT_BASE`）。
    pub rsiot_base: String,
}

impl WebConfig {
    /// 从 TOML 文件读取（缺失字段回落默认值，对标 rs-iot 配置容错约定）。
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(path).with_context(|| format!("read {path}"))?;
        #[derive(serde::Deserialize, Default)]
        struct FileCfg {
            listen: Option<String>,
            rsiot_base: Option<String>,
        }
        let f: FileCfg = toml::from_str(&raw).with_context(|| format!("parse {path}"))?;
        Ok(Self {
            listen: std::env::var("RSIOT_WEB_LISTEN")
                .unwrap_or_else(|_| f.listen.unwrap_or_else(|| "127.0.0.1:20020".into())),
            rsiot_base: std::env::var("RSIOT_WEB_RSIOT_BASE").unwrap_or_else(|_| {
                f.rsiot_base
                    .unwrap_or_else(|| "http://127.0.0.1:20000".into())
            }),
        })
    }
}

/// 共享状态（注入 Router；`client` 全连接池复用，REST 与 SSE 同一 Client）。
#[derive(Clone)]
pub struct WebState {
    pub client: reqwest::Client,
    pub rsiot_base: String,
}

impl WebState {
    /// reqwest 不设全局 timeout——SSE 长连接会被截断（gateway proxy.rs 同注记），
    /// 只限连接超时。
    pub fn new(rsiot_base: String) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(anyhow::Error::from)?;
        Ok(Self { client, rsiot_base })
    }
}

/// Router 组装：
/// - `/api/gw/login` → 免鉴权登录转发（rs-iot `/api/v1/user/login`，透传 Set-Cookie）；
/// - `/api/rsiot/*` → 反代（nest 剥前缀，路径语义与 gateway 一致）；
/// - 其余 → 静态资源 + SPA fallback（`static_assets::serve`）。
pub fn build_router(st: WebState) -> axum::Router {
    use axum::routing::{any, post};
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
        .fallback(static_assets::serve)
        .with_state(st)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    // 配置：位置参数 TOML 路径 > RSIOT_WEB_CONFIG > 纯环境变量。
    let cfg = match std::env::args().nth(1) {
        Some(p) => WebConfig::load(&p)?,
        None => WebConfig::load(
            &std::env::var("RSIOT_WEB_CONFIG").unwrap_or_else(|_| "rsiot-web.toml".into()),
        )
        .unwrap_or_else(|_| {
            tracing::info!(
                "no config file; using defaults (listen=127.0.0.1:20020, rsiot_base=:20000)"
            );
            WebConfig {
                listen: std::env::var("RSIOT_WEB_LISTEN")
                    .unwrap_or_else(|_| "127.0.0.1:20020".into()),
                rsiot_base: std::env::var("RSIOT_WEB_RSIOT_BASE")
                    .unwrap_or_else(|_| "http://127.0.0.1:20000".into()),
            }
        }),
    };
    let st = WebState::new(cfg.rsiot_base.clone())?;
    let app = build_router(st);
    let listener = tokio::net::TcpListener::bind(&cfg.listen).await?;
    tracing::info!(listen = %cfg.listen, rsiot = %cfg.rsiot_base, "rsiot-web started");
    axum::serve(listener, app).await?;
    Ok(())
}
