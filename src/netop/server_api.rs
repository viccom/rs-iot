//! mole server REST 客户端（RPX C-3/C-4；只读 + **写路径** R1.1）。
//!
//! 隧道权威源在 server：读 `GET /api/v1/nodes|tunnels`，写 `POST /api/v1/tunnels`
//! （创建）、`DELETE /api/v1/tunnels/{name}`（撤销）、`POST /api/v1/tunnels/{name}/action`
//! （start/stop/restart）。凭据经 `db/secrets::resolve_ref`（`secret:<ref>`）解析，明文只在
//! 请求生命周期内存在，绝不进日志/响应。路由形态按 RPX 计划 C-3 文字引用，**未与真实
//! mole server 联调**——字段/路径漂移时只改本文件。需 `lua-http`（reqwest）。

use super::{config, normalize_base, ProbeError, ProbeReport, ProbeState, TunnelSummary};
use crate::config::NetworkingConfig;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::Duration;

/// 单次请求超时（server 可能跨公网，略宽于 client）。
const TIMEOUT: Duration = Duration::from_secs(8);

/// server 探针结果（隧道列表供 `/view/tunnels` 面板直出）。
pub(crate) struct ServerProbe {
    /// 探针报告。
    pub(crate) report: ProbeReport,
    /// 只读隧道投影。
    pub(crate) tunnels: Vec<TunnelSummary>,
}

/// 已鉴权的 server 客户端（base + Bearer token；token 不实现 Debug）。
pub(crate) struct ServerApi {
    client: reqwest::Client,
    base: String,
    token: String,
}

impl ServerApi {
    /// 建连：解析 server_url 与 token（缺任一 → `NotConfigured`；不发请求）。
    pub(crate) async fn connect(
        cfg: &NetworkingConfig,
        lux: &lux::EmbeddedClient,
    ) -> Result<Self, ProbeError> {
        let base = cfg
            .server_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ProbeError::NotConfigured("缺少 server_url（[networking].server_url）".into())
            })?;
        let base = normalize_base(base);
        // 防凭据泄漏：非 https 且非 loopback 时绝不出站发送 Bearer token。
        if !config::is_https_or_loopback(&base) {
            return Err(ProbeError::Invalid(
                "安全门禁：server_url 非 https（公网必须 TLS；loopback 开发例外）".into(),
            ));
        }
        let token = crate::db::secrets::resolve_ref(cfg.server_token.as_deref(), lux)
            .await
            .map_err(ProbeError::Invalid)?;
        let token = token.ok_or_else(|| {
            ProbeError::NotConfigured("server_token 未配置（secret:<ref> 未写入或缺失）".into())
        })?;
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .build()
            .map_err(|e| ProbeError::Invalid(format!("构建 HTTP client 失败: {e}")))?;
        Ok(Self {
            client,
            base,
            token,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn send(
        &self,
        req: reqwest::RequestBuilder,
        url: &str,
        allow_404: bool,
    ) -> Result<Option<Value>, ProbeError> {
        let resp = req
            .send()
            .await
            .map_err(|e| ProbeError::Offline(format!("请求 {url}: {e}")))?;
        let status = resp.status();
        if allow_404 && status.as_u16() == 404 {
            return Ok(None);
        }
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(ProbeError::AuthFailed(format!(
                "请求 {url}: HTTP {}（token 无效或权限不足）",
                status.as_u16()
            )));
        }
        if !status.is_success() {
            return Err(ProbeError::BadStatus(
                status.as_u16(),
                format!("请求 {url}"),
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ProbeError::Invalid(format!("{url} 读响应体: {e}")))?;
        if bytes.is_empty() {
            return Ok(Some(Value::Null));
        }
        let value = serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| ProbeError::Invalid(format!("{url} 响应体非 JSON: {e}")))?;
        Ok(Some(value))
    }

    async fn get(&self, path: &str) -> Result<Value, ProbeError> {
        let url = self.url(path);
        self.send(self.client.get(&url).bearer_auth(&self.token), &url, false)
            .await?
            .ok_or_else(|| ProbeError::Invalid(format!("{url}: 204 无体")))
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, ProbeError> {
        let url = self.url(path);
        self.send(
            self.client.post(&url).bearer_auth(&self.token).json(body),
            &url,
            false,
        )
        .await?
        .ok_or_else(|| ProbeError::Invalid(format!("{url}: 204 无体")))
    }

    /// 节点列表。
    pub(crate) async fn nodes(&self) -> Result<Value, ProbeError> {
        self.get("/api/v1/nodes").await
    }

    /// 隧道列表。
    pub(crate) async fn tunnels(&self) -> Result<Value, ProbeError> {
        self.get("/api/v1/tunnels").await
    }

    /// 本机节点 id 集合（按 client_id 匹配）。
    pub(crate) async fn my_node_ids(
        &self,
        client_id: Option<&str>,
    ) -> Result<BTreeSet<String>, ProbeError> {
        Ok(node_ids_for_client(&self.nodes().await?, client_id))
    }

    /// 按名查隧道。
    pub(crate) async fn find_tunnel(&self, name: &str) -> Result<Option<Value>, ProbeError> {
        let all = self.tunnels().await?;
        Ok(extract_list(&all)
            .into_iter()
            .find(|t| tunnel_name(t) == Some(name)))
    }

    /// 创建隧道（RPX C-5 body：`{name,type,target,node_id,enabled}`；调用方先查重保证幂等）。
    pub(crate) async fn create_tunnel(
        &self,
        name: &str,
        node_id: &str,
        target: &str,
    ) -> Result<Value, ProbeError> {
        self.post(
            "/api/v1/tunnels",
            &json!({
                "name": name,
                "type": "http",
                "target": target,
                "node_id": node_id,
                "enabled": true,
            }),
        )
        .await
    }

    /// 撤销隧道；返回是否存在并删除（404 → false，幂等）。
    pub(crate) async fn delete_tunnel(&self, name: &str) -> Result<bool, ProbeError> {
        let path = format!("/api/v1/tunnels/{name}");
        let url = self.url(&path);
        Ok(self
            .send(
                self.client.delete(&url).bearer_auth(&self.token),
                &url,
                true,
            )
            .await?
            .is_some())
    }

    /// 隧道动作（start / stop / restart）。
    pub(crate) async fn tunnel_action(
        &self,
        name: &str,
        action: &str,
    ) -> Result<Value, ProbeError> {
        self.post(
            &format!("/api/v1/tunnels/{name}/action"),
            &json!({ "action": action }),
        )
        .await
    }
}

/// 只读探针（P0）：拉节点与隧道，按 `client_id` 匹配本机节点。
pub(crate) async fn probe(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    client_id: Option<&str>,
) -> Result<ServerProbe, ProbeError> {
    let api = ServerApi::connect(cfg, lux).await?;
    let (nodes_raw, tunnels_raw) = tokio::join!(api.nodes(), api.tunnels());
    let nodes_raw = nodes_raw?;
    let tunnels_raw = tunnels_raw?;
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
            detail: json!({
                "nodes": extract_list(&nodes_raw).len(),
                "matched_node_ids": mine_node_ids,
                "tunnels": tunnels.len(),
            }),
        },
        tunnels,
    })
}

/// 列表提取：裸数组，或 `{items|data|list|nodes|tunnels: [...]}` 一层包装。
pub(crate) fn extract_list(v: &Value) -> Vec<Value> {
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

/// 隧道名（`name` / `tunnel_name`）。
pub(crate) fn tunnel_name(t: &Value) -> Option<&str> {
    t.get("name")
        .or_else(|| t.get("tunnel_name"))
        .and_then(Value::as_str)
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
                name: tunnel_name(&t).unwrap_or("<unnamed>").to_string(),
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
