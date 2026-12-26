//! mole server REST 只读探测（RPX C-3/C-4：`/api/v1/nodes`、`/api/v1/tunnels`）。
//!
//! 隧道权威源在 server；本模块只读列出本机节点与隧道运行态，**不写**（写路径随
//! RPX P1）。凭据经 `db/secrets::resolve_ref`（`secret:<ref>`）解析，明文只在请求
//! 生命周期内存在，绝不进日志/响应。需 `lua-http`（reqwest）。

#![cfg(feature = "lua-http")]

use super::{normalize_base, ProbeError, ProbeReport, ProbeState, TunnelSummary};
use crate::config::NetworkingConfig;
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::Duration;

/// 单次探测超时（server 可能跨公网，略宽于 client）。
const TIMEOUT: Duration = Duration::from_secs(8);

/// server 探针结果（隧道列表供 `/view/tunnels` 面板直出）。
pub(crate) struct ServerProbe {
    /// 探针报告。
    pub report: ProbeReport,
    /// 只读隧道投影。
    pub tunnels: Vec<TunnelSummary>,
}

/// 探测 mole server：拉节点与隧道，按 `client_id` 匹配本机节点。
pub(crate) async fn probe(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    client_id: Option<&str>,
) -> Result<ServerProbe, ProbeError> {
    let Some(base) = cfg
        .server_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(ProbeError::NotConfigured(
            "缺少 server_url（[networking].server_url）".into(),
        ));
    };
    let base = normalize_base(base);
    let token = crate::db::secrets::resolve_ref(cfg.server_token.as_deref(), lux)
        .await
        .map_err(ProbeError::Invalid)?;
    let Some(token) = token else {
        return Err(ProbeError::NotConfigured(
            "server_token 未配置（secret:<ref> 未写入或缺失）".into(),
        ));
    };
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| ProbeError::Invalid(format!("构建 HTTP client 失败: {e}")))?;
    let nodes_url = format!("{base}/api/v1/nodes");
    let tunnels_url = format!("{base}/api/v1/tunnels");
    let (nodes, tunnels) = tokio::join!(
        client.get(&nodes_url).bearer_auth(&token).send(),
        client.get(&tunnels_url).bearer_auth(&token).send()
    );
    let nodes_raw = fetch_json(nodes, &nodes_url).await?;
    let tunnels_raw = fetch_json(tunnels, &tunnels_url).await?;
    let mine_node_ids = node_ids_for_client(&nodes_raw, client_id);
    let tunnels = parse_tunnels(&tunnels_raw, &mine_node_ids);
    let node_summary = if client_id.is_some_and(|_| !mine_node_ids.is_empty()) {
        format!("本机节点 {} 个", mine_node_ids.len())
    } else if client_id.is_some() {
        "本机节点未匹配".to_string()
    } else {
        "client_id 未知".to_string()
    };
    let summary = format!("server 可达；{node_summary}；隧道 {} 条", tunnels.len());
    Ok(ServerProbe {
        report: ProbeReport {
            id: "server",
            state: ProbeState::Ok,
            summary,
            version: None,
            // 只回计数与匹配节点 id，不回原始节点对象（防上游字段含敏感信息）。
            detail: serde_json::json!({
                "nodes": extract_list(&nodes_raw).len(),
                "matched_node_ids": mine_node_ids,
                "tunnels": tunnels.len(),
            }),
        },
        tunnels,
    })
}

async fn fetch_json(
    resp: Result<reqwest::Response, reqwest::Error>,
    url: &str,
) -> Result<Value, ProbeError> {
    let resp = resp.map_err(|e| ProbeError::Offline(format!("GET {url}: {e}")))?;
    let status = resp.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(ProbeError::AuthFailed(format!(
            "GET {url}: HTTP {}（token 无效或权限不足）",
            status.as_u16()
        )));
    }
    if !status.is_success() {
        return Err(ProbeError::BadStatus(status.as_u16(), format!("GET {url}")));
    }
    resp.json()
        .await
        .map_err(|e| ProbeError::Invalid(format!("{url} 响应体非 JSON: {e}")))
}

/// 列表提取：裸数组，或 `{items|data|list|nodes|tunnels: [...]}` 一层包装。
fn extract_list(v: &Value) -> Vec<Value> {
    if let Some(items) = v.as_array() {
        return items.clone();
    }
    if let Some(obj) = v.as_object() {
        for key in ["items", "data", "list", "nodes", "tunnels"] {
            if let Some(items) = obj.get(key).and_then(Value::as_array) {
                return items.clone();
            }
        }
    }
    Vec::new()
}

/// 按 `client_id` 匹配本机节点 id 集合（字段名兼容 snake/camel；数字 id 转字符串）。
fn node_ids_for_client(nodes_raw: &Value, client_id: Option<&str>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(want) = client_id else {
        return out;
    };
    for node in extract_list(nodes_raw) {
        let belongs = ["client_id", "clientId", "clientID"]
            .iter()
            .any(|k| node.get(*k).and_then(Value::as_str) == Some(want));
        if !belongs {
            continue;
        }
        for key in ["id", "node_id", "nodeId"] {
            match node.get(key) {
                Some(Value::String(s)) => {
                    out.insert(s.clone());
                    break;
                }
                Some(Value::Number(n)) => {
                    out.insert(n.to_string());
                    break;
                }
                _ => {}
            }
        }
    }
    out
}

/// 隧道列表解析（字段名按 mole server 常见形态探测；缺字段为 None）。
fn parse_tunnels(tunnels_raw: &Value, mine_node_ids: &BTreeSet<String>) -> Vec<TunnelSummary> {
    extract_list(tunnels_raw)
        .into_iter()
        .map(|t| {
            let node_id = t
                .get("node_id")
                .or_else(|| t.get("nodeId"))
                .and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                });
            let mine = if mine_node_ids.is_empty() {
                None
            } else {
                node_id.as_ref().map(|id| mine_node_ids.contains(id))
            };
            TunnelSummary {
                name: t
                    .get("name")
                    .or_else(|| t.get("tunnel_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("<unnamed>")
                    .to_string(),
                domain: t.get("domain").and_then(Value::as_str).map(str::to_string),
                state: t
                    .get("status")
                    .or_else(|| t.get("state"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                enabled: t.get("enabled").and_then(Value::as_bool),
                node_id,
                target: t.get("target").and_then(Value::as_str).map(str::to_string),
                mine,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_list_supports_bare_array_and_wrappers() {
        assert_eq!(extract_list(&serde_json::json!([1, 2])).len(), 2);
        assert_eq!(extract_list(&serde_json::json!({"items": [1]})).len(), 1);
        assert_eq!(
            extract_list(&serde_json::json!({"data": {"x": 1}})).len(),
            0
        );
    }

    #[test]
    fn node_matching_and_tunnel_parse() {
        let nodes = serde_json::json!({"items": [
            {"id": "n1", "client_id": "gw-001"},
            {"node_id": 7, "clientId": "other"}
        ]});
        let ids = node_ids_for_client(&nodes, Some("gw-001"));
        assert_eq!(ids.into_iter().collect::<Vec<_>>(), vec!["n1".to_string()]);

        let tunnels = serde_json::json!([
            {"name": "admin", "domain": "rsiot-gw-001.px.example", "status": "running",
             "enabled": true, "node_id": "n1", "target": "127.0.0.1:20000"},
            {"name": "other", "nodeId": "7", "state": "stopped"}
        ]);
        let ids = BTreeSet::from(["n1".to_string()]);
        let parsed = parse_tunnels(&tunnels, &ids);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "admin");
        assert_eq!(parsed[0].mine, Some(true));
        assert_eq!(parsed[1].node_id.as_deref(), Some("7"));
        assert_eq!(parsed[1].mine, Some(false));
        assert_eq!(parsed[1].state.as_deref(), Some("stopped"));
    }
}
