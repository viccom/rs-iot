//! mole server REST 客户端（RPX C-3/C-4；只读 + **写路径** R1.1，已按 mole 源码契约对齐）。
//!
//! 隧道权威源在 server：读 `GET /api/v1/nodes|tunnels`，写 `POST /api/v1/tunnels`
//! （创建 / 重放 upsert）、`DELETE /api/v1/tunnels/{name}?node_id=…`（撤销）。HTTP 隧道
//! 在 mole client 侧不支持 `POST /api/v1/tunnels/{name}/action`（仅 vpn-manager/ser2mq/
//! ser2tcp/ser2udp 有运行时动作），故「重启隧道」语义用 upsert 重放配置实现。响应统一为
//! `{code,msg,data}`，本模块自动解包 `data`。鉴权同时携带 `Authorization: Bearer`（JWT）
//! 与 `W-Access-Key`（全局 AccessKey），由 server 自行匹配；凭据经 `db/secrets::resolve_ref`
//! 解析，明文只在请求生命周期内存在，绝不进日志/响应。需 `lua-http`（reqwest）。

use super::{
    config, normalize_base, read_body_limited, ProbeError, ProbeReport, ProbeState, TunnelSummary,
    MAX_UPSTREAM_BODY,
};
use crate::config::NetworkingConfig;
use reqwest::header::{HeaderName, HeaderValue, AUTHORIZATION};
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

/// 持久化节点记录（`GET /api/v1/nodes/persisted`，含离线节点）。
pub(crate) struct PersistedNode {
    /// 节点当前是否在线（存在于 server nodeMgr）。
    pub online: bool,
    /// 持久化隧道列表（`core.Tunnel` JSON；无隧道时为空）。
    pub tunnels: Vec<Value>,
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
            let detail = resp
                .text()
                .await
                .ok()
                .and_then(|body| extract_error_msg(&body));
            let message = match detail {
                Some(message) => format!("请求 {url}：{message}"),
                None => format!("请求 {url}"),
            };
            return Err(ProbeError::BadStatus(status.as_u16(), message));
        }
        let bytes = read_body_limited(resp, MAX_UPSTREAM_BODY)
            .await
            .map_err(|e| ProbeError::Invalid(format!("{url} {e}")))?;
        if bytes.is_empty() {
            return Ok(Some(Value::Null));
        }
        let value = serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| ProbeError::Invalid(format!("{url} 响应体非 JSON: {e}")))?;
        Ok(Some(unwrap_envelope(value)))
    }

    async fn get(&self, path: &str) -> Result<Value, ProbeError> {
        let url = self.url(path);
        let req = auth_request(self.client.get(&url), &self.token)?;
        self.send(req, &url, false)
            .await?
            .ok_or_else(|| ProbeError::Invalid(format!("{url}: 204 无体")))
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, ProbeError> {
        let url = self.url(path);
        let req = auth_request(self.client.post(&url).json(body), &self.token)?;
        self.send(req, &url, false)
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

    /// 按名 + node_id 查隧道（多节点可共用同一 mappingName）。
    pub(crate) async fn find_tunnel(
        &self,
        name: &str,
        node_id: &str,
    ) -> Result<Option<Value>, ProbeError> {
        let all = self.tunnels().await?;
        Ok(extract_list(&all).into_iter().find(|t| {
            tunnel_name(t) == Some(name) && tunnel_node_id(t).as_deref() == Some(node_id)
        }))
    }

    /// 读取指定节点的持久化记录（`GET /api/v1/nodes/persisted`，含离线节点）。
    /// 节点无持久记录 → None。
    pub(crate) async fn persisted_node(
        &self,
        node_id: &str,
    ) -> Result<Option<PersistedNode>, ProbeError> {
        let raw = self.get("/api/v1/nodes/persisted").await?;
        Ok(parse_persisted_node(&raw, node_id))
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

    /// 重放已存在隧道的配置（upsert）：按本机配置重设 `type=http` / `target` / `enabled=true`，
    /// 保留既有 `domain`/`listen_port`/`para`/`rate_limit`，由 server 重新持久化、推送 client
    /// 并刷新运行态。用于重新启用被禁用隧道与「重启隧道」（替代 HTTP 不支持的动作端点）。
    pub(crate) async fn reapply_tunnel(
        &self,
        name: &str,
        node_id: &str,
        target: &str,
        existing: &Value,
    ) -> Result<Value, ProbeError> {
        let mut body = json!({
            "name": name,
            "type": "http",
            "target": target,
            "node_id": node_id,
            "enabled": true,
        });
        if let (Some(obj), Some(src)) = (body.as_object_mut(), existing.as_object()) {
            for key in ["domain", "listen_port", "para", "rate_limit"] {
                if let Some(value) = src.get(key).filter(|v| !v.is_null()) {
                    obj.insert(key.to_string(), value.clone());
                }
            }
        }
        self.post("/api/v1/tunnels", &body).await
    }

    /// 撤销本节点隧道；返回是否存在并删除（404 → false，幂等）。`node_id` 精确限定节点，
    /// 避免同名 mapping 隧道在其他节点上被误删。
    pub(crate) async fn delete_tunnel(
        &self,
        name: &str,
        node_id: &str,
    ) -> Result<bool, ProbeError> {
        let path = format!("/api/v1/tunnels/{name}?node_id={node_id}");
        let url = self.url(&path);
        let req = auth_request(self.client.delete(&url), &self.token)?;
        Ok(self.send(req, &url, true).await?.is_some())
    }
}

fn auth_request(
    req: reqwest::RequestBuilder,
    token: &str,
) -> Result<reqwest::RequestBuilder, ProbeError> {
    let invalid = || ProbeError::Invalid("server_token 含非法字符（无法用于 HTTP 头）".into());
    let bearer = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| invalid())?;
    let access = HeaderValue::from_str(token).map_err(|_| invalid())?;
    Ok(req
        .header(AUTHORIZATION, bearer)
        .header(HeaderName::from_static("w-access-key"), access))
}

fn unwrap_envelope(value: Value) -> Value {
    let is_envelope = value.as_object().is_some_and(|obj| {
        obj.contains_key("code") && (obj.contains_key("msg") || obj.contains_key("data"))
    });
    if is_envelope {
        value.get("data").cloned().unwrap_or(Value::Null)
    } else {
        value
    }
}

fn extract_error_msg(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let msg = value
        .get("msg")
        .or_else(|| value.get("message"))
        .or_else(|| value.get("error"))
        .and_then(Value::as_str)?
        .trim();
    if msg.is_empty() {
        return None;
    }
    Some(msg.chars().take(200).collect())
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
    let mut tunnels = parse_tunnels(&tunnels_raw, &mine_node_ids);
    let mut persisted_offline = false;
    let mut persisted_count = 0usize;
    if mine_node_ids.is_empty() {
        if let Some(node_id) = client_id {
            // `/api/v1/tunnels` 只列在线节点隧道：节点离线时回退读持久化记录，
            // 否则面板看不到隧道、disable / restart_tunnel 动作不可用。
            // 该端点读取失败不阻断主探针（旧 server 退化为仅在线视图）。
            if let Ok(Some(persisted)) = api.persisted_node(node_id).await {
                if !persisted.online {
                    persisted_offline = true;
                    let items = parse_persisted_tunnels(&persisted.tunnels, node_id);
                    persisted_count = items.len();
                    tunnels.extend(items);
                }
            }
        }
    }
    let node_summary = if !mine_node_ids.is_empty() {
        format!("本机节点 {} 个", mine_node_ids.len())
    } else if persisted_offline {
        format!("本机节点离线（持久化隧道 {persisted_count} 条）")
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
                "persisted_tunnels": persisted_count,
                "tunnels": tunnels.len(),
            }),
        },
        tunnels,
    })
}

/// 列表提取：裸数组，或 `{items|data|list|nodes|tunnels: [...]}` 一层包装。
pub(crate) fn extract_list(v: &Value) -> Vec<Value> {
    let v = if let Some(obj) = v.as_object() {
        if obj.contains_key("code") && (obj.contains_key("msg") || obj.contains_key("data")) {
            obj.get("data").unwrap_or(&Value::Null)
        } else {
            v
        }
    } else {
        v
    };
    if let Some(items) = v.as_array() {
        return items.clone();
    }
    if let Some(obj) = v.as_object() {
        for key in ["items", "list", "nodes", "tunnels", "data"] {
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
        let node_id = ["id", "node_id", "nodeId"]
            .iter()
            .find_map(|key| match node.get(*key) {
                Some(Value::String(s)) => Some(s.clone()),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            });
        let belongs_by_client = ["client_id", "clientId", "clientID"]
            .iter()
            .any(|k| node.get(*k).and_then(Value::as_str) == Some(want));
        if let Some(id) = node_id {
            if belongs_by_client || id == want {
                out.insert(id);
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

/// 隧道所属节点 id（字符串或数字统一为字符串）。
pub(crate) fn tunnel_node_id(t: &Value) -> Option<String> {
    t.get("node_id")
        .or_else(|| t.get("nodeId"))
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
}

/// 在隧道 JSON 列表中按名查找（在线列表 / 持久化列表共用）。
pub(crate) fn find_named_tunnel(tunnels: &[Value], name: &str) -> Option<Value> {
    tunnels
        .iter()
        .find(|t| tunnel_name(t) == Some(name))
        .cloned()
}

/// 持久化节点列表 → 指定节点的 `online` 与 `tunnels`。
fn parse_persisted_node(raw: &Value, node_id: &str) -> Option<PersistedNode> {
    extract_list(raw).into_iter().find_map(|item| {
        if item.get("id").and_then(Value::as_str) != Some(node_id) {
            return None;
        }
        let online = item.get("online").and_then(Value::as_bool).unwrap_or(false);
        let tunnels = item
            .get("tunnels")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Some(PersistedNode { online, tunnels })
    })
}

/// 持久化隧道 → 只读投影（节点离线时供面板 / 动作可用性使用；运行态标 `offline`）。
fn parse_persisted_tunnels(tunnels: &[Value], node_id: &str) -> Vec<TunnelSummary> {
    tunnels
        .iter()
        .map(|t| TunnelSummary {
            name: tunnel_name(t).unwrap_or("<unnamed>").to_string(),
            domain: t.get("domain").and_then(Value::as_str).map(str::to_string),
            state: Some("offline".into()),
            // 持久层 `enabled` 省略（nil）语义同 server `Tunnel.IsEnabled()` = 启用。
            enabled: Some(t.get("enabled").and_then(Value::as_bool).unwrap_or(true)),
            node_id: tunnel_node_id(t).or_else(|| Some(node_id.to_string())),
            target: t.get("target").and_then(Value::as_str).map(str::to_string),
            mine: Some(true),
        })
        .collect()
}

/// 隧道列表解析（字段名按 mole server 常见形态探测；缺字段为 None）。
fn parse_tunnels(tunnels_raw: &Value, mine_node_ids: &BTreeSet<String>) -> Vec<TunnelSummary> {
    extract_list(tunnels_raw)
        .into_iter()
        .map(|t| {
            let node_id = tunnel_node_id(&t);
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
            extract_list(
                &serde_json::json!({"code": 0, "msg": "success", "data": {"items": [1, 2]}})
            )
            .len(),
            2
        );
        assert_eq!(
            extract_list(&serde_json::json!({"data": {"x": 1}})).len(),
            0
        );
    }

    #[test]
    fn node_matching_and_tunnel_parse() {
        let nodes = serde_json::json!({"code": 0, "msg": "success", "data": {"items": [
            {"id": "node0001"},
            {"id": "other001", "client_id": "alias001"}
        ]}});
        let ids = node_ids_for_client(&nodes, Some("node0001"));
        assert_eq!(
            ids.into_iter().collect::<Vec<_>>(),
            vec!["node0001".to_string()]
        );
        assert_eq!(
            node_ids_for_client(&nodes, Some("alias001"))
                .into_iter()
                .collect::<Vec<_>>(),
            vec!["other001".to_string()]
        );

        let tunnels = serde_json::json!([
            {"name": "rsiot", "domain": "rsiot-node0001.px.example", "status": "running",
             "enabled": true, "node_id": "node0001", "target": "127.0.0.1:20000"},
            {"name": "other", "nodeId": "7", "state": "stopped"}
        ]);
        let ids = BTreeSet::from(["node0001".to_string()]);
        let parsed = parse_tunnels(&tunnels, &ids);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "rsiot");
        assert_eq!(parsed[0].mine, Some(true));
        assert_eq!(parsed[1].node_id.as_deref(), Some("7"));
        assert_eq!(parsed[1].mine, Some(false));
        assert_eq!(parsed[1].state.as_deref(), Some("stopped"));
    }

    #[test]
    fn persisted_node_tunnel_projection_and_named_lookup() {
        let raw = serde_json::json!({"items": [
            {"id": "node0001", "online": false, "tunnels": [
                {"name": "rsiot", "type": "http", "target": "127.0.0.1:20000",
                 "enabled": false, "domain": "rsiot-node0001.px.example"},
                {"name": "legacy", "type": "http", "target": "127.0.0.1:1"}
            ]},
            {"id": "other001", "online": true, "tunnels": []}
        ]});
        let node = parse_persisted_node(&raw, "node0001").expect("persisted node");
        assert!(!node.online);
        assert_eq!(node.tunnels.len(), 2);
        let items = parse_persisted_tunnels(&node.tunnels, "node0001");
        assert_eq!(items[0].name, "rsiot");
        assert_eq!(items[0].state.as_deref(), Some("offline"));
        assert_eq!(items[0].enabled, Some(false), "显式 false 保留");
        assert_eq!(items[1].enabled, Some(true), "省略 enabled 语义为启用");
        assert_eq!(items[0].mine, Some(true));
        assert!(parse_persisted_node(&raw, "missing").is_none());
        assert!(find_named_tunnel(&node.tunnels, "rsiot").is_some());
        assert!(find_named_tunnel(&node.tunnels, "nope").is_none());
        assert_eq!(
            tunnel_node_id(&serde_json::json!({"node_id": 7})).as_deref(),
            Some("7")
        );
    }

    #[test]
    fn unwrap_envelope_extracts_data_and_passes_plain_json() {
        assert_eq!(
            unwrap_envelope(serde_json::json!({"code": 0, "msg": "ok", "data": {"a": 1}})),
            serde_json::json!({"a": 1})
        );
        assert_eq!(
            unwrap_envelope(serde_json::json!([1, 2])),
            serde_json::json!([1, 2])
        );
    }
}
