//! MCP 工具族：HMI 文档（screens / themes / symbols / scenes 的列表/读取/
//! 写入/删除/版本/回滚）。四资源同形，用 `resource` 参数分派；symbols 无版本史。
//!
//! 写入走 `PUT`（版本化，`if_version` 乐观锁），删除/回滚为 CriticalWrite。

use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_router,
};
use serde::Deserialize;

use super::server::{backend_to_result, encode_query_value, RsiotMcpServer};

/// HMI 文档资源族（映射 REST 路径段）。
#[derive(Debug, Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum HmiResource {
    /// 组态画面（`/api/v1/screens`）
    Screen,
    /// 主题（`/api/v1/themes`）
    Theme,
    /// 符号模板（`/api/v1/symbols`，无版本史）
    Symbol,
    /// 3D 场景（`/api/v1/scenes`）
    Scene,
}

impl HmiResource {
    fn base(self) -> &'static str {
        match self {
            Self::Screen => "screens",
            Self::Theme => "themes",
            Self::Symbol => "symbols",
            Self::Scene => "scenes",
        }
    }

    fn has_versions(self) -> bool {
        !matches!(self, Self::Symbol)
    }
}

/// 列表请求。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HmiListRequest {
    #[schemars(description = "Resource family: screen|theme|symbol|scene")]
    resource: HmiResource,
}

/// 单文档请求（get/delete/versions 共用）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HmiDocRequest {
    #[schemars(description = "Resource family: screen|theme|symbol|scene")]
    resource: HmiResource,
    #[schemars(description = "Document id")]
    id: String,
}

/// 单版本读取。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HmiDocVersionRequest {
    #[schemars(description = "Resource family: screen|theme|symbol|scene")]
    resource: HmiResource,
    #[schemars(description = "Document id")]
    id: String,
    #[schemars(description = "Version sequence number")]
    seq: u64,
}

/// 写入文档（`PUT`，乐观锁）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HmiDocPutRequest {
    #[schemars(description = "Resource family: screen|theme|symbol|scene")]
    resource: HmiResource,
    #[schemars(description = "Document id")]
    id: String,
    #[schemars(description = "Full document JSON (server stores as-is)")]
    doc: serde_json::Value,
    #[schemars(description = "Expected current version; mismatch → 409 (omit = no check)")]
    if_version: Option<u64>,
}

/// 回滚文档。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HmiDocRollbackRequest {
    #[schemars(description = "Resource family: screen|theme|scene (symbols have no versions)")]
    resource: HmiResource,
    #[schemars(description = "Document id")]
    id: String,
    #[schemars(description = "Target version to restore")]
    to_version: u64,
    #[schemars(description = "Expected current version; mismatch → 409")]
    if_version: Option<u64>,
}

fn tool_error(msg: &str) -> Result<CallToolResult, rmcp::ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(
        msg.to_string(),
    )]))
}

#[tool_router(router = tool_router_hmi, vis = "pub(crate)")]
impl RsiotMcpServer {
    /// 列文档。映射 `GET /api/v1/{resource}`。
    #[tool(
        description = "List HMI documents (screens/themes/symbols/scenes). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_hmi_docs(
        &self,
        Parameters(req): Parameters<HmiListRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!("/api/v1/{}", req.resource.base());
        backend_to_result(self.backend.get(&path).await, "rsiot_list_hmi_docs")
    }

    /// 读文档。映射 `GET /api/v1/{resource}/{id}`。
    #[tool(
        description = "Get one HMI document. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_hmi_doc(
        &self,
        Parameters(req): Parameters<HmiDocRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/{}/{}",
            req.resource.base(),
            encode_query_value(&req.id)
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_hmi_doc")
    }

    /// 写文档（版本化 + 乐观锁）。映射 `PUT /api/v1/{resource}/{id}`。
    #[tool(
        description = "Create/update an HMI document (versioned; optional if_version optimistic lock). Requires approval."
    )]
    async fn rsiot_put_hmi_doc(
        &self,
        Parameters(req): Parameters<HmiDocPutRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut path = format!(
            "/api/v1/{}/{}",
            req.resource.base(),
            encode_query_value(&req.id)
        );
        if let Some(v) = req.if_version {
            path.push_str(&format!("?if_version={v}"));
        }
        backend_to_result(self.backend.put(&path, &req.doc).await, "rsiot_put_hmi_doc")
    }

    /// 删文档。映射 `DELETE /api/v1/{resource}/{id}`。
    #[tool(
        description = "Delete an HMI document. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_delete_hmi_doc(
        &self,
        Parameters(req): Parameters<HmiDocRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/{}/{}",
            req.resource.base(),
            encode_query_value(&req.id)
        );
        backend_to_result(self.backend.delete(&path).await, "rsiot_delete_hmi_doc")
    }

    /// 列版本。映射 `GET /api/v1/{resource}/{id}/versions`。
    #[tool(
        description = "List document versions (symbols have none). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_hmi_doc_versions(
        &self,
        Parameters(req): Parameters<HmiDocRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        if !req.resource.has_versions() {
            return tool_error("symbols have no version history");
        }
        let path = format!(
            "/api/v1/{}/{}/versions",
            req.resource.base(),
            encode_query_value(&req.id)
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_list_hmi_doc_versions")
    }

    /// 读单版。映射 `GET /api/v1/{resource}/{id}/versions/{seq}`。
    #[tool(
        description = "Get one document version body (symbols have none). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_hmi_doc_version(
        &self,
        Parameters(req): Parameters<HmiDocVersionRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        if !req.resource.has_versions() {
            return tool_error("symbols have no version history");
        }
        let path = format!(
            "/api/v1/{}/{}/versions/{}",
            req.resource.base(),
            encode_query_value(&req.id),
            req.seq
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_hmi_doc_version")
    }

    /// 回滚文档。映射 `POST /api/v1/{resource}/{id}/rollback`。
    #[tool(
        description = "Roll an HMI document back to a target version (symbols have none). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_rollback_hmi_doc(
        &self,
        Parameters(req): Parameters<HmiDocRollbackRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        if !req.resource.has_versions() {
            return tool_error("symbols have no version history");
        }
        let mut path = format!(
            "/api/v1/{}/{}/rollback",
            req.resource.base(),
            encode_query_value(&req.id)
        );
        if let Some(v) = req.if_version {
            path.push_str(&format!("?if_version={v}"));
        }
        let body = serde_json::json!({ "to_version": req.to_version });
        backend_to_result(
            self.backend.post(&path, &body).await,
            "rsiot_rollback_hmi_doc",
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rmcp::handler::server::wrapper::Parameters;
    use serde_json::json;

    use super::*;
    use crate::mcp::server::RiskPolicy;
    use crate::mcp::test_support::FakeBackend;

    fn server() -> (Arc<FakeBackend>, RsiotMcpServer) {
        let backend = Arc::new(FakeBackend::new(json!({"ok": true})));
        let s = RsiotMcpServer::new(backend.clone(), RiskPolicy::default());
        (backend, s)
    }

    #[tokio::test]
    async fn hmi_read_tools_paths() {
        let (b, s) = server();
        s.rsiot_list_hmi_docs(Parameters(HmiListRequest {
            resource: HmiResource::Screen,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/screens"
        );

        s.rsiot_get_hmi_doc(Parameters(HmiDocRequest {
            resource: HmiResource::Theme,
            id: "dark".into(),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/themes/dark"
        );

        s.rsiot_list_hmi_doc_versions(Parameters(HmiDocRequest {
            resource: HmiResource::Scene,
            id: "line1".into(),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/scenes/line1/versions"
        );

        s.rsiot_get_hmi_doc_version(Parameters(HmiDocVersionRequest {
            resource: HmiResource::Screen,
            id: "main".into(),
            seq: 7,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/screens/main/versions/7"
        );
    }

    #[tokio::test]
    async fn hmi_write_tools_paths() {
        let (b, s) = server();
        s.rsiot_put_hmi_doc(Parameters(HmiDocPutRequest {
            resource: HmiResource::Screen,
            id: "main".into(),
            doc: json!({"widgets": []}),
            if_version: Some(3),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/screens/main?if_version=3"
        );
        assert_eq!(b.recorded_posts().last().unwrap().1, json!({"widgets": []}));

        s.rsiot_delete_hmi_doc(Parameters(HmiDocRequest {
            resource: HmiResource::Theme,
            id: "old".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_deletes().last().unwrap(), "/api/v1/themes/old");

        s.rsiot_rollback_hmi_doc(Parameters(HmiDocRollbackRequest {
            resource: HmiResource::Scene,
            id: "line1".into(),
            to_version: 2,
            if_version: Some(5),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/scenes/line1/rollback?if_version=5"
        );
        assert_eq!(
            b.recorded_posts().last().unwrap().1,
            json!({"to_version": 2})
        );
    }

    #[tokio::test]
    async fn symbols_have_no_versions() {
        let (_b, s) = server();
        let r = s
            .rsiot_list_hmi_doc_versions(Parameters(HmiDocRequest {
                resource: HmiResource::Symbol,
                id: "s1".into(),
            }))
            .await
            .unwrap();
        assert_eq!(r.is_error, Some(true));
    }
}
