//! rsiot-web 二进制入口。IO 编排（解析配置 + 校验 + 起服务 + 优雅停机），
//! 路由与逻辑在 `lib.rs`（便于集成测试）。定位见 `lib.rs` 头注释。

use std::io::IsTerminal;
use std::time::Duration;

use anyhow::Context;
use rsiot_web::{build_router, resolve_config, validate_base, validate_dist, WebState};

/// 优雅停机时在飞请求的 drain 上限：SIGTERM 后最多等这么久让在飞请求收尾，
/// 超过即强制退出。**必须有界**——SSE 长连接可能永不结束，无上限会让停机挂死
/// （与 warden 的 `graceful_timeout_secs=5` 对齐，2026-12-28 审查 A7）。
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 非 TTY（systemd/journald/warden 捕获）时不输出 ANSI 色码（A9 修复）。
    tracing_subscriber::fmt()
        .with_ansi(std::io::stdout().is_terminal())
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cfg = resolve_config()?;
    let rsiot_base = validate_base(&cfg.rsiot_base)?;
    let dist = cfg.dist.as_deref().map(validate_dist).transpose()?;
    let st = WebState::new_with_dist(rsiot_base.clone(), dist)?;
    let dist_for_log = st.dist.clone();
    let app = build_router(st);
    let listener = tokio::net::TcpListener::bind(&cfg.listen)
        .await
        .with_context(|| format!("bind {}", cfg.listen))?;
    tracing::info!(listen = %cfg.listen, rsiot = %rsiot_base, dist = ?dist_for_log, "rsiot-web started");

    // 停机握手：shutdown_signal 收到信号后经 watch 通知主流程启动 drain 计时。
    let (drain_tx, drain_rx) = tokio::sync::watch::channel(false);
    let mut serve_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                shutdown_signal().await;
                let _ = drain_tx.send(true);
            })
            .await
    });

    tokio::select! {
        r = &mut serve_task => r.context("join serve task")?.context("serve")?,
        _ = bounded_drain(drain_rx) => tracing::warn!(
            drain_s = DRAIN_TIMEOUT.as_secs(),
            "drain timeout after shutdown signal; forcing exit (SSE/long-lived connections may still be open)"
        ),
    }
    tracing::info!("rsiot-web stopped");
    Ok(())
}

/// 等待「停机信号已到」后开始计时，到时返回以强制退出（有界 drain）。
async fn bounded_drain(mut rx: tokio::sync::watch::Receiver<bool>) {
    // 先等信号（初始为 false）。
    while !*rx.borrow_and_update() {
        if rx.changed().await.is_err() {
            // 发送端 drop（serve 已结束）→ 无需计时。
            std::future::pending::<()>().await;
        }
    }
    tokio::time::sleep(DRAIN_TIMEOUT).await;
}

/// 停机信号：SIGTERM（warden/容器）或 Ctrl-C。
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(%e, "cannot install SIGTERM handler; falling back to Ctrl-C only");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = term.recv() => tracing::info!("received SIGTERM, draining then exit"),
            _ = tokio::signal::ctrl_c() => tracing::info!("received Ctrl-C, draining then exit"),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("received Ctrl-C, draining then exit");
    }
}
