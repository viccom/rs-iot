//! mole client 内置 REST 只读探测（RPX C-7：默认 `127.0.0.1:59870`，无鉴权仅本机）。
//!
//! 仅作**回读面**（`/api/status`、`/api/version`）；隧道权威源在 server，client
//! 内置 API 不作写入面（RPX T1）。需 `lua-http`（reqwest）。

#![cfg(feature = "lua-http")]

use super::{normalize_base, ProbeError, ProbeReport, ProbeState};
use serde_json::Value;
use std::time::Duration;

/// 单次探测超时（本机回读，短超时即可；不可达快速降级为 offline）。
const TIMEOUT: Duration = Duration::from_secs(5);

/// client 探针结果（`report.version` 供集成卡片「版本」展示）。
pub(crate) struct ClientProbe {
    /// 探针报告。
    pub report: ProbeReport,
}

/// 探测 mole client：`/api/version` 失败不阻断（版本缺失），`/api/status` 失败才算离线。
pub(crate) async fn probe(client_rest: &str) -> Result<ClientProbe, ProbeError> {
    let base = normalize_base(client_rest);
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| ProbeError::Invalid(format!("构建 HTTP client 失败: {e}")))?;
    let status_url = format!("{base}/api/status");
    let version_url = format!("{base}/api/version");
    let (status, version) = tokio::join!(
        client.get(&status_url).send(),
        client.get(&version_url).send()
    );
    let status_resp = status.map_err(|e| ProbeError::Offline(format!("GET {status_url}: {e}")))?;
    if !status_resp.status().is_success() {
        return Err(ProbeError::BadStatus(
            status_resp.status().as_u16(),
            format!("GET {status_url}"),
        ));
    }
    let status_raw: Value = status_resp
        .json()
        .await
        .map_err(|e| ProbeError::Invalid(format!("{status_url} 响应体非 JSON: {e}")))?;
    let version = match version {
        Ok(resp) if resp.status().is_success() => resp
            .json::<Value>()
            .await
            .ok()
            .and_then(|v| extract_version(&v)),
        _ => None,
    };
    let summary = summarize_status(&status_raw);
    Ok(ClientProbe {
        report: ProbeReport {
            id: "client",
            state: ProbeState::Ok,
            summary,
            version,
            detail: status_raw,
        },
    })
}

/// 从 `/api/version` 响应提取版本串（兼容裸字符串 / `{version}` / `{data:{version}}`）。
fn extract_version(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::to_string)
        .or_else(|| v.get("version").and_then(Value::as_str).map(str::to_string))
        .or_else(|| {
            v.get("data")
                .and_then(|d| d.get("version"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

/// 从 `/api/status` 原始对象提取一行摘要（键名按 mole client 常见字段探测）。
fn summarize_status(v: &Value) -> String {
    for key in ["status", "state", "running", "connected", "mode", "version"] {
        match v.get(key) {
            Some(Value::String(s)) => return format!("{key}={s}"),
            Some(Value::Bool(b)) => return format!("{key}={b}"),
            _ => {}
        }
    }
    "client 可达".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_extraction_shapes() {
        assert_eq!(
            extract_version(&serde_json::json!("1.2.3")).as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            extract_version(&serde_json::json!({"version": "2.0.0"})).as_deref(),
            Some("2.0.0")
        );
        assert_eq!(
            extract_version(&serde_json::json!({"data": {"version": "3.0.0"}})).as_deref(),
            Some("3.0.0")
        );
        assert_eq!(extract_version(&serde_json::json!({"x": 1})), None);
    }

    #[test]
    fn status_summary_prefers_known_keys() {
        assert_eq!(
            summarize_status(&serde_json::json!({"connected": true, "x": 1})),
            "connected=true"
        );
        assert_eq!(summarize_status(&serde_json::json!({})), "client 可达");
    }
}
