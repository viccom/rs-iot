//! mole client 内置 REST 只读探测（RPX C-7：默认 `127.0.0.1:59870`，无鉴权仅本机；`lua-http` 门控）。
//!
//! 主要作**回读面**（`/api/status`、`/api/version`、`/api/check-update`）；隧道权威源在
//! server，client 内置 API 不作隧道写入面（RPX T1）。唯一例外是 mole client 自带的
//! `/api/self-update`（更新由 client 自己执行，rs-iot 只触发，RPX R1 动作「自更新」）。
//! 需 `lua-http`（reqwest）。

use super::{
    normalize_base, read_body_limited, ProbeError, ProbeReport, ProbeState, MAX_UPSTREAM_BODY,
};
use serde_json::Value;
use std::time::Duration;

/// 单次探测超时（本机回读，短超时即可；不可达快速降级为 offline）。
const TIMEOUT: Duration = Duration::from_secs(5);

/// client 探针结果（`report.version` 供集成卡片「版本」展示）。
pub(crate) struct ClientProbe {
    /// 探针报告。
    pub report: ProbeReport,
}

fn build_client() -> Result<reqwest::Client, ProbeError> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| ProbeError::Invalid(format!("构建 HTTP client 失败: {e}")))
}

/// GET 并解析 JSON（非 2xx → `BadStatus`；无体 → Null）。
async fn get_json(client: &reqwest::Client, url: &str) -> Result<Value, ProbeError> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| ProbeError::Offline(format!("GET {url}: {e}")))?;
    if !resp.status().is_success() {
        return Err(ProbeError::BadStatus(
            resp.status().as_u16(),
            format!("GET {url}"),
        ));
    }
    let bytes = read_body_limited(resp, MAX_UPSTREAM_BODY)
        .await
        .map_err(|e| ProbeError::Invalid(format!("{url} {e}")))?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| ProbeError::Invalid(format!("{url} 响应体非 JSON: {e}")))
}

/// `GET /api/check-update`（client 自检更新；返回体原样透传给动作响应）。
pub(crate) async fn check_update(client_rest: &str) -> Result<Value, ProbeError> {
    let client = build_client()?;
    let url = format!("{}/api/check-update", normalize_base(client_rest));
    get_json(&client, &url).await
}

/// `POST /api/self-update`（由 mole client 自己执行更新；rs-iot 只触发）。
pub(crate) async fn self_update(client_rest: &str) -> Result<Value, ProbeError> {
    let client = build_client()?;
    let url = format!("{}/api/self-update", normalize_base(client_rest));
    let resp = client
        .post(&url)
        .send()
        .await
        .map_err(|e| ProbeError::Offline(format!("POST {url}: {e}")))?;
    if !resp.status().is_success() {
        return Err(ProbeError::BadStatus(
            resp.status().as_u16(),
            format!("POST {url}"),
        ));
    }
    let bytes = read_body_limited(resp, MAX_UPSTREAM_BODY)
        .await
        .map_err(|e| ProbeError::Invalid(format!("{url} {e}")))?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| ProbeError::Invalid(format!("{url} 响应体非 JSON: {e}")))
}

/// 探测 mole client：`/api/version` 失败不阻断（版本缺失），`/api/status` 失败才算离线。
pub(crate) async fn probe(client_rest: &str) -> Result<ClientProbe, ProbeError> {
    let base = normalize_base(client_rest);
    let client = build_client()?;
    let status_url = format!("{base}/api/status");
    let version_url = format!("{base}/api/version");
    let (status, version) = tokio::join!(
        get_json(&client, &status_url),
        get_json(&client, &version_url)
    );
    let status_raw = status?;
    let version = version.ok().and_then(|v| extract_version(&v));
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
