//! 写回执状态机：发出命令后按 (ca, ioa) 等待 COT=7 确认。
//!
//! simulator 的 104 从站自 `access: read_write` 起**会执行**命令并回正向确认
//! （见 `../simulator/tests/integration_iec104_control.rs`），因此本模块的正确认
//! 与负确认两半都有真对端 e2e；select 半程的拒绝路径同样经 e2e 覆盖。

use super::points::CommandAck;
use std::time::Duration;
use tokio::sync::mpsc;

/// 等待 `(ca, ioa)` 的确认；正向 → Ok，负向 → Err（业务失败，不重连），
/// 超时 → Err（文本含 `no activation confirmation`，同样不重连）。
pub(crate) async fn wait_ack(
    rx: &mut mpsc::Receiver<CommandAck>,
    ca: u16,
    ioa: u32,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return Err(format!(
                "no activation confirmation: IOA {ioa} 在 {timeout:?} 内未收到确认"
            ));
        }
        match tokio::time::timeout(left, rx.recv()).await {
            Err(_) => {
                return Err(format!(
                    "no activation confirmation: IOA {ioa} 在 {timeout:?} 内未收到确认"
                ))
            }
            Ok(None) => return Err("IEC104 确认通道关闭".to_string()),
            Ok(Some(ack)) if ack.ca == ca && ack.ioa == ioa => {
                return if ack.ok {
                    Ok(())
                } else {
                    Err(format!("IEC104 负确认（IOA {ioa}）：对端拒绝执行"))
                };
            }
            Ok(Some(_)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ack(ca: u16, ioa: u32, ok: bool) -> CommandAck {
        CommandAck { ca, ioa, ok }
    }

    #[tokio::test]
    async fn positive_ack_yields_ok() {
        let (tx, mut rx) = mpsc::channel(4);
        tx.send(ack(1, 7, true)).await.unwrap();
        assert_eq!(
            wait_ack(&mut rx, 1, 7, Duration::from_millis(200)).await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn negative_ack_yields_business_error() {
        let (tx, mut rx) = mpsc::channel(4);
        tx.send(ack(1, 7, false)).await.unwrap();
        let err = wait_ack(&mut rx, 1, 7, Duration::from_millis(200))
            .await
            .unwrap_err();
        assert!(err.contains("负确认"), "错误文本应含负确认: {err}");
        assert!(err.contains("IOA 7"), "错误文本应含 IOA: {err}");
    }

    #[tokio::test]
    async fn no_ack_times_out_without_reconnect() {
        let (_tx, mut rx) = mpsc::channel(4);
        let t0 = std::time::Instant::now();
        let err = wait_ack(&mut rx, 1, 7, Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(
            err.contains("no activation confirmation"),
            "超时文本必须可定位: {err}"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "窗口内必须返回，不得挂起"
        );
    }

    #[tokio::test]
    async fn unrelated_acks_are_ignored_until_match() {
        let (tx, mut rx) = mpsc::channel(4);
        tx.send(ack(1, 99, true)).await.unwrap();
        tx.send(ack(1, 7, true)).await.unwrap();
        assert_eq!(
            wait_ack(&mut rx, 1, 7, Duration::from_millis(200)).await,
            Ok(())
        );
    }
}
