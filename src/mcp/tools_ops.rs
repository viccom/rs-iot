//! MCP 工具族：运维/控制面（告警、历史、标签、设备注册表、模型/同步、
//! 发现队列、实时摘要、外部集成、purge）。
//!
//! 统一薄翻译层：每个工具对应一个 rs-iot REST 端点，不复制业务逻辑。
//! risk 档位见 `server::TOOL_RISKS`；安全敏感族（用户/密钥/accesskey）刻意不暴露。

use rmcp::{
    handler::server::wrapper::Parameters, model::CallToolResult, schemars, tool, tool_router,
};
use serde::Deserialize;
use serde_json::Value;

use super::server::{
    backend_to_result, encode_query_value, get_with_query, NoParams, RsiotMcpServer,
};

// ============ 告警 ============

/// `rsiot_list_alarms`：活跃告警清单（过滤）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListAlarmsRequest {
    #[schemars(description = "Comma-separated levels: info|warn|error")]
    level: Option<String>,
    #[schemars(description = "Exact source instance id")]
    source: Option<String>,
    #[schemars(description = "Ack filter: true = acknowledged only, false = unacknowledged only")]
    ack: Option<bool>,
    #[schemars(description = "Exact device id; \"none\" = alarms without a device")]
    devid: Option<String>,
    #[schemars(description = "Case-insensitive substring over key+message")]
    q: Option<String>,
    #[schemars(description = "Max entries (1..1000, default 200)")]
    limit: Option<u32>,
}

/// `rsiot_ack_alarms`：批量确认告警。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct AckAlarmsRequest {
    #[schemars(description = "Alarm keys to acknowledge (non-empty)")]
    keys: Vec<String>,
}

/// `rsiot_clear_alarm`：清除单条活跃告警。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ClearAlarmRequest {
    #[schemars(description = "Alarm key")]
    key: String,
}

// ============ 历史 ============

/// `rsiot_query_history` / `rsiot_get_history_stats` 共用参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct QueryHistoryRequest {
    #[schemars(description = "Device id (required)")]
    dev_id: String,
    #[schemars(description = "Tag name (required)")]
    tag: String,
    #[schemars(description = "Window start (epoch seconds)")]
    start: Option<i64>,
    #[schemars(description = "Window end (epoch seconds)")]
    end: Option<i64>,
    #[schemars(description = "Aggregation: avg|min|max|sum|count|last")]
    agg: Option<String>,
    #[schemars(description = "Bucket width seconds (with agg)")]
    interval: Option<u64>,
    #[schemars(description = "Max points")]
    limit: Option<usize>,
    #[schemars(description = "true = only latest value(s); window optional")]
    last: Option<bool>,
}

/// `rsiot_get_history_stats`：窗口统计（start/end 必填，与 REST 对齐）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HistoryStatsRequest {
    #[schemars(description = "Device id (required)")]
    dev_id: String,
    #[schemars(description = "Tag name (required)")]
    tag: String,
    #[schemars(description = "Window start (epoch seconds, required)")]
    start: i64,
    #[schemars(description = "Window end (epoch seconds, required; start < end)")]
    end: i64,
}

/// `rsiot_batch_history`：多 series 批量查询（≤32 条）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct BatchHistoryRequest {
    #[schemars(
        description = "Array of query objects: {dev_id,tag,start,end,agg?,interval?,limit?}"
    )]
    queries: Vec<Value>,
}

// ============ 标签（effective 元数据） ============

/// `rsiot_set_tag`：写单设备标签覆盖。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SetTagRequest {
    #[schemars(description = "Device id")]
    dev_id: String,
    #[schemars(description = "Tag name")]
    tag: String,
    #[schemars(description = "Props object: {history?,deadband?,desc?,unit?}")]
    props: Value,
}

/// `rsiot_batch_tags`：按 pattern 批量写标签属性。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct BatchTagsRequest {
    #[schemars(description = "Tag glob pattern, e.g. \"dev1.*\"")]
    pattern: String,
    #[schemars(description = "Props object: {history?,deadband?,desc?,unit?}")]
    props: Value,
}

/// `rsiot_delete_tag`：删除单设备标签覆盖。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct DeleteTagRequest {
    #[schemars(description = "Device id")]
    dev_id: String,
    #[schemars(description = "Tag name")]
    tag: String,
}

// ============ 设备注册表（devreg） ============

/// `rsiot_list_devreg`：列全局设备注册表。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListDevregRequest {
    #[schemars(description = "Optional device id filter")]
    devid: Option<String>,
    #[schemars(description = "Optional model id filter")]
    model: Option<String>,
}

/// `rsiot_set_devreg`：写入/更新单个设备注册项（DeviceEntry 原样透传）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SetDevregRequest {
    #[schemars(description = "DeviceEntry JSON (devid/model_id/... as defined by the registry)")]
    device: Value,
}

/// `rsiot_batch_devreg`：批量写设备注册项。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct BatchDevregRequest {
    #[schemars(description = "Array of DeviceEntry JSON")]
    devices: Vec<Value>,
}

/// `rsiot_delete_devreg`：删除设备注册项。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct DeleteDevregRequest {
    #[schemars(description = "Device id")]
    devid: String,
}

/// `rsiot_retarget_devreg`：设备批量切换到新模型版本。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RetargetDevregRequest {
    #[schemars(description = "Source model id")]
    from_model: String,
    #[schemars(description = "Target model id")]
    to_model: String,
    #[schemars(description = "Optional device id subset; omit = all devices on from_model")]
    devids: Option<Vec<String>>,
}

// ============ 设备模型 ============

/// `rsiot_export_devmodel`：导出单模型。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ExportDevmodelRequest {
    #[schemars(description = "Model id")]
    model_id: String,
    #[schemars(description = "Strip provenance from export (default false)")]
    strip_provenance: Option<bool>,
}

/// `rsiot_set_devmodel` / `rsiot_update_devmodel`：整包模型 JSON。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SetDevmodelRequest {
    #[schemars(description = "Full DeviceModel JSON (server validates)")]
    model: Value,
}

/// `rsiot_clone_devmodel`：克隆模型。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CloneDevmodelRequest {
    #[schemars(description = "Source model id")]
    source_model_id: String,
    #[schemars(description = "New model id")]
    new_model_id: String,
}

/// `rsiot_delete_devmodel`：删除模型。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct DeleteDevmodelRequest {
    #[schemars(description = "Model id")]
    model_id: String,
}

/// `rsiot_get_devmodel_catalog`：平台目录（只读）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CatalogDevmodelRequest {
    #[schemars(description = "Catalog base URL override")]
    catalog_url: Option<String>,
    #[schemars(description = "Catalog bearer token override")]
    catalog_token: Option<String>,
    #[schemars(description = "Projection name")]
    projection: Option<String>,
}

/// `rsiot_pull_devmodels`：从平台拉取模型。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PullDevmodelsRequest {
    #[schemars(description = "Catalog base URL override")]
    catalog_url: Option<String>,
    #[schemars(description = "Catalog bearer token override")]
    catalog_token: Option<String>,
    #[schemars(description = "Projection name")]
    projection: Option<String>,
    #[schemars(description = "Model ids to pull (empty = all in projection)")]
    models: Vec<String>,
    #[schemars(description = "Include retired models")]
    include_retired: bool,
}

// ============ 平台同步（sync） ============

/// `rsiot_sync_detach` / `rsiot_sync_retire`：按 model_id 操作。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SyncModelRequest {
    #[schemars(description = "Model id")]
    model_id: String,
}

/// `rsiot_sync_apply` / `rsiot_sync_adopt`：透传平台 bundle/adopt 请求体。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SyncApplyRequest {
    #[schemars(description = "Raw request body as defined by the sync contract")]
    body: Value,
}

// ============ 发现队列 ============

/// `rsiot_list_discoveries`：列发现队列。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListDiscoveriesRequest {
    #[schemars(description = "Optional device id filter")]
    dev_id: Option<String>,
}

/// `rsiot_adopt_discovery`：把发现点采纳为模型。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct AdoptDiscoveryRequest {
    #[schemars(description = "Target model id")]
    model_id: String,
    #[schemars(description = "Tag array: [{name,data_type,addr?,unit?,desc?}]")]
    tags: Vec<Value>,
}

/// `rsiot_clear_discoveries`：清空发现队列（可按设备）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ClearDiscoveriesRequest {
    #[schemars(description = "Optional device id; omit = clear all")]
    dev_id: Option<String>,
}

// ============ 实时/观测补充 ============

/// `rsiot_get_rtdata_summary`：设备宫格摘要。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SummaryRequest {
    #[schemars(description = "Staleness threshold seconds (online heuristic)")]
    staleness: Option<i64>,
}

// ============ 外部集成 ============

/// `rsiot_get_integration`：单个集成详情。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetIntegrationRequest {
    #[schemars(description = "Integration id, e.g. \"mole\" or \"vnt2\"")]
    id: String,
}

/// `rsiot_set_integration_config`：写集成配置（含 secrets，write-only）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SetIntegrationConfigRequest {
    #[schemars(description = "Integration id")]
    id: String,
    #[schemars(description = "Provider config object")]
    config: Value,
}

/// `rsiot_integration_action`：执行集成动作（start/stop/...）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct IntegrationActionRequest {
    #[schemars(description = "Integration id")]
    id: String,
    #[schemars(description = "Action name (provider-defined)")]
    action: String,
}

/// `rsiot_get_integration_logs`：集成日志。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct IntegrationLogsRequest {
    #[schemars(description = "Integration id")]
    id: String,
    #[schemars(description = "Minimum level, e.g. \"warn\"")]
    level: Option<String>,
    #[schemars(description = "Case-insensitive message substring")]
    q: Option<String>,
    #[schemars(description = "Max entries (default 200)")]
    limit: Option<usize>,
}

/// `rsiot_get_integration_view`：集成面板数据。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct IntegrationViewRequest {
    #[schemars(description = "Integration id")]
    id: String,
    #[schemars(description = "Panel name (provider-defined)")]
    panel: String,
}

// ============ 运维 ============

/// `rsiot_purge`：按 scope 清理运行时/配置数据。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PurgeRequest {
    #[schemars(description = "Purge scope as defined by POST /api/v1/purge")]
    scope: String,
}

fn history_path(base: &str, req: &QueryHistoryRequest) -> String {
    get_with_query(
        base,
        &[
            ("dev_id", Some(req.dev_id.clone())),
            ("tag", Some(req.tag.clone())),
            ("start", req.start.map(|v| v.to_string())),
            ("end", req.end.map(|v| v.to_string())),
            ("agg", req.agg.clone()),
            ("interval", req.interval.map(|v| v.to_string())),
            ("limit", req.limit.map(|v| v.to_string())),
            (
                "last",
                req.last.map(|v| if v { "1" } else { "0" }.to_string()),
            ),
        ],
    )
}

#[tool_router(router = tool_router_ops, vis = "pub(crate)")]
impl RsiotMcpServer {
    /// 活跃告警清单（过滤）。映射 `GET /api/v1/alarms`。
    #[tool(
        description = "List active alarms with optional filters (level/source/ack/devid/q/limit). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_alarms(
        &self,
        Parameters(req): Parameters<ListAlarmsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/alarms",
            &[
                ("level", req.level),
                ("source", req.source),
                ("ack", req.ack.map(|v| v.to_string())),
                ("devid", req.devid),
                ("q", req.q),
                ("limit", req.limit.map(|v| v.to_string())),
            ],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_list_alarms")
    }

    /// 批量确认告警（幂等；仅首次确认发 Ack 事件）。映射 `POST /api/v1/alarms/ack`。
    #[tool(
        description = "Acknowledge one or more active alarms by key (idempotent). Requires approval."
    )]
    async fn rsiot_ack_alarms(
        &self,
        Parameters(req): Parameters<AckAlarmsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "keys": req.keys });
        backend_to_result(
            self.backend.post("/api/v1/alarms/ack", &body).await,
            "rsiot_ack_alarms",
        )
    }

    /// 清除单条活跃告警。映射 `DELETE /api/v1/alarms?key=`。
    #[tool(description = "Clear one active alarm by key (emits a Clear event). Requires approval.")]
    async fn rsiot_clear_alarm(
        &self,
        Parameters(req): Parameters<ClearAlarmRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!("/api/v1/alarms?key={}", encode_query_value(&req.key));
        backend_to_result(self.backend.delete(&path).await, "rsiot_clear_alarm")
    }

    /// 单 series 历史读（raw/降采样）。映射 `GET /api/v1/history`。
    #[tool(
        description = "Query one series from the history engine: raw or downsampled (agg+interval); last=\"1\" for latest. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_query_history(
        &self,
        Parameters(req): Parameters<QueryHistoryRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = history_path("/api/v1/history", &req);
        backend_to_result(self.backend.get(&path).await, "rsiot_query_history")
    }

    /// 历史窗口统计。映射 `GET /api/v1/history/stats`（start/end 必填）。
    #[tool(
        description = "Get window statistics for one series (count/min/max/avg/...). dev_id/tag/start/end are all required (unlike the raw query). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_history_stats(
        &self,
        Parameters(req): Parameters<HistoryStatsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/history/stats",
            &[
                ("dev_id", Some(req.dev_id)),
                ("tag", Some(req.tag)),
                ("start", Some(req.start.to_string())),
                ("end", Some(req.end.to_string())),
            ],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_history_stats")
    }

    /// 多 series 批量历史查询（≤32）。映射 `POST /api/v1/history/batch`。
    #[tool(
        description = "Batch history query (up to 32 series) for BI screens. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_batch_history(
        &self,
        Parameters(req): Parameters<BatchHistoryRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "queries": req.queries });
        backend_to_result(
            self.backend.post("/api/v1/history/batch", &body).await,
            "rsiot_batch_history",
        )
    }

    /// 写单设备标签覆盖。映射 `POST /api/v1/tag/set`。
    #[tool(
        description = "Set per-device tag overrides (history/deadband/desc/unit). Requires approval."
    )]
    async fn rsiot_set_tag(
        &self,
        Parameters(req): Parameters<SetTagRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "dev_id": req.dev_id, "tag": req.tag, "props": req.props });
        backend_to_result(
            self.backend.post("/api/v1/tag/set", &body).await,
            "rsiot_set_tag",
        )
    }

    /// 按 pattern 批量写标签属性。映射 `POST /api/v1/tag/batch`。
    #[tool(description = "Batch-set tag props by glob pattern. Requires approval.")]
    async fn rsiot_batch_tags(
        &self,
        Parameters(req): Parameters<BatchTagsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "pattern": req.pattern, "props": req.props });
        backend_to_result(
            self.backend.post("/api/v1/tag/batch", &body).await,
            "rsiot_batch_tags",
        )
    }

    /// 删除单设备标签覆盖。映射 `POST /api/v1/tag/delete`。
    #[tool(
        description = "Delete per-device tag overrides. HIGH RISK: CRITICAL WRITE — approval-gated; set RSIOT_MCP_DENY_CRITICAL_WRITES=1 to hard-block.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_delete_tag(
        &self,
        Parameters(req): Parameters<DeleteTagRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "dev_id": req.dev_id, "tag": req.tag });
        backend_to_result(
            self.backend.post("/api/v1/tag/delete", &body).await,
            "rsiot_delete_tag",
        )
    }

    /// 导出旧版 tags 视图。映射 `GET /api/v1/tags/legacy-export`。
    #[tool(
        description = "Export the legacy tags view. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_export_legacy_tags(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/tags/legacy-export").await,
            "rsiot_export_legacy_tags",
        )
    }

    /// 列全局设备注册表。映射 `GET /api/v1/devreg`。
    #[tool(
        description = "List the global device registry (devreg). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_devreg(
        &self,
        Parameters(req): Parameters<ListDevregRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/devreg",
            &[("devid", req.devid), ("model", req.model)],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_list_devreg")
    }

    /// 写入/更新设备注册项。映射 `POST /api/v1/devreg/set`。
    #[tool(
        description = "Create/update one device registry entry (DeviceEntry JSON). HIGH RISK: CRITICAL WRITE — approval-gated; RSIOT_MCP_DENY_CRITICAL_WRITES=1 hard-blocks.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_set_devreg(
        &self,
        Parameters(req): Parameters<SetDevregRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.post("/api/v1/devreg/set", &req.device).await,
            "rsiot_set_devreg",
        )
    }

    /// 批量写设备注册项。映射 `POST /api/v1/devreg/batch`。
    #[tool(
        description = "Batch create/update device registry entries. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_batch_devreg(
        &self,
        Parameters(req): Parameters<BatchDevregRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "devices": req.devices });
        backend_to_result(
            self.backend.post("/api/v1/devreg/batch", &body).await,
            "rsiot_batch_devreg",
        )
    }

    /// 删除设备注册项。映射 `POST /api/v1/devreg/delete`。
    #[tool(
        description = "Delete a device registry entry. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_delete_devreg(
        &self,
        Parameters(req): Parameters<DeleteDevregRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "devid": req.devid });
        backend_to_result(
            self.backend.post("/api/v1/devreg/delete", &body).await,
            "rsiot_delete_devreg",
        )
    }

    /// 设备批量切换模型版本。映射 `POST /api/v1/devreg/retarget`。
    #[tool(
        description = "Retarget devices from one model to another (explicit upgrade). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_retarget_devreg(
        &self,
        Parameters(req): Parameters<RetargetDevregRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut body =
            serde_json::json!({ "from_model": req.from_model, "to_model": req.to_model });
        if let Some(devids) = req.devids {
            body["devids"] = serde_json::json!(devids);
        }
        backend_to_result(
            self.backend.post("/api/v1/devreg/retarget", &body).await,
            "rsiot_retarget_devreg",
        )
    }

    /// 旧内联点表迁移。映射 `POST /api/v1/migrate/inline-devices`。
    #[tool(
        description = "Migrate legacy inline-device instances to devreg models. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_migrate_inline_devices(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend
                .post("/api/v1/migrate/inline-devices", &serde_json::Value::Null)
                .await,
            "rsiot_migrate_inline_devices",
        )
    }

    /// 导出单模型。映射 `GET /api/v1/devmodel/{id}/export`。
    #[tool(
        description = "Export one device model (optionally strip provenance). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_export_devmodel(
        &self,
        Parameters(req): Parameters<ExportDevmodelRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            &format!(
                "/api/v1/devmodel/{}/export",
                encode_query_value(&req.model_id)
            ),
            &[(
                "strip_provenance",
                Some(req.strip_provenance.unwrap_or(false).to_string()),
            )],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_export_devmodel")
    }

    /// 创建模型（create-only）。映射 `POST /api/v1/devmodel/set`。
    #[tool(
        description = "Create a device model (create-only; full DeviceModel JSON). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_set_devmodel(
        &self,
        Parameters(req): Parameters<SetDevmodelRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.post("/api/v1/devmodel/set", &req.model).await,
            "rsiot_set_devmodel",
        )
    }

    /// 整包更新模型。映射 `POST /api/v1/devmodel/update`。
    #[tool(
        description = "Update a device model (full replace, reference-integrity checked). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_update_devmodel(
        &self,
        Parameters(req): Parameters<SetDevmodelRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend
                .post("/api/v1/devmodel/update", &req.model)
                .await,
            "rsiot_update_devmodel",
        )
    }

    /// 克隆模型。映射 `POST /api/v1/devmodel/clone`。
    #[tool(
        description = "Clone a device model to a new id. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_clone_devmodel(
        &self,
        Parameters(req): Parameters<CloneDevmodelRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({
            "source_model_id": req.source_model_id,
            "new_model_id": req.new_model_id,
        });
        backend_to_result(
            self.backend.post("/api/v1/devmodel/clone", &body).await,
            "rsiot_clone_devmodel",
        )
    }

    /// 删除模型。映射 `POST /api/v1/devmodel/delete`。
    #[tool(
        description = "Delete a device model (fails if referenced). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_delete_devmodel(
        &self,
        Parameters(req): Parameters<DeleteDevmodelRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "model_id": req.model_id });
        backend_to_result(
            self.backend.post("/api/v1/devmodel/delete", &body).await,
            "rsiot_delete_devmodel",
        )
    }

    /// 平台模型目录（只读）。映射 `GET /api/v1/devmodel/catalog`。
    #[tool(
        description = "List the device-model platform catalog. catalog_url/catalog_token are optional: if catalog_url is omitted the configured URL+token are used; overriding catalog_url requires an explicit catalog_token (the server never sends its configured token to a different URL). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_devmodel_catalog(
        &self,
        Parameters(req): Parameters<CatalogDevmodelRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/devmodel/catalog",
            &[
                ("catalog_url", req.catalog_url),
                ("catalog_token", req.catalog_token),
                ("projection", req.projection),
            ],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_devmodel_catalog")
    }

    /// 从平台拉取模型。映射 `POST /api/v1/devmodel/pull`。
    #[tool(
        description = "Pull device models from the platform into the local registry. Overriding catalog_url requires an explicit catalog_token. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_pull_devmodels(
        &self,
        Parameters(req): Parameters<PullDevmodelsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut body = serde_json::json!({
            "models": req.models,
            "include_retired": req.include_retired,
        });
        if let Some(v) = req.catalog_url {
            body["catalog_url"] = serde_json::json!(v);
        }
        if let Some(v) = req.catalog_token {
            body["catalog_token"] = serde_json::json!(v);
        }
        if let Some(v) = req.projection {
            body["projection"] = serde_json::json!(v);
        }
        backend_to_result(
            self.backend.post("/api/v1/devmodel/pull", &body).await,
            "rsiot_pull_devmodels",
        )
    }

    /// 平台同步状态。映射 `GET /api/v1/sync/status`。
    #[tool(
        description = "Get platform sync status (managed models, drift). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_sync_status(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/sync/status").await,
            "rsiot_get_sync_status",
        )
    }

    /// 应用平台 bundle。映射 `POST /api/v1/sync/apply`。
    #[tool(
        description = "Apply a platform sync bundle (raw contract body). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_sync_apply(
        &self,
        Parameters(req): Parameters<SyncApplyRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.post("/api/v1/sync/apply", &req.body).await,
            "rsiot_sync_apply",
        )
    }

    /// 采纳平台模型。映射 `POST /api/v1/sync/adopt`。
    #[tool(
        description = "Adopt a platform model (raw contract body). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_sync_adopt(
        &self,
        Parameters(req): Parameters<SyncApplyRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.post("/api/v1/sync/adopt", &req.body).await,
            "rsiot_sync_adopt",
        )
    }

    /// 解除平台托管。映射 `POST /api/v1/sync/detach`。
    #[tool(
        description = "Detach a model from platform management. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_sync_detach(
        &self,
        Parameters(req): Parameters<SyncModelRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "model_id": req.model_id });
        backend_to_result(
            self.backend.post("/api/v1/sync/detach", &body).await,
            "rsiot_sync_detach",
        )
    }

    /// 下线平台模型。映射 `POST /api/v1/sync/retire`。
    #[tool(
        description = "Retire a platform-managed model. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_sync_retire(
        &self,
        Parameters(req): Parameters<SyncModelRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "model_id": req.model_id });
        backend_to_result(
            self.backend.post("/api/v1/sync/retire", &body).await,
            "rsiot_sync_retire",
        )
    }

    /// 列发现队列。映射 `GET /api/v1/discoveries`。
    #[tool(
        description = "List the device discovery queue. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_discoveries(
        &self,
        Parameters(req): Parameters<ListDiscoveriesRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query("/api/v1/discoveries", &[("dev_id", req.dev_id)]);
        backend_to_result(self.backend.get(&path).await, "rsiot_list_discoveries")
    }

    /// 采纳发现点为模型。映射 `POST /api/v1/discovery/adopt`。
    #[tool(
        description = "Adopt discovered tags into a model. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_adopt_discovery(
        &self,
        Parameters(req): Parameters<AdoptDiscoveryRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "model_id": req.model_id, "tags": req.tags });
        backend_to_result(
            self.backend.post("/api/v1/discovery/adopt", &body).await,
            "rsiot_adopt_discovery",
        )
    }

    /// 清空发现队列。映射 `POST /api/v1/discovery/clear`。
    #[tool(
        description = "Clear the discovery queue (optionally per device). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_clear_discoveries(
        &self,
        Parameters(req): Parameters<ClearDiscoveriesRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut body = serde_json::json!({});
        if let Some(v) = req.dev_id {
            body["dev_id"] = serde_json::json!(v);
        }
        backend_to_result(
            self.backend.post("/api/v1/discovery/clear", &body).await,
            "rsiot_clear_discoveries",
        )
    }

    /// 设备宫格摘要。映射 `GET /api/v1/rtdata/summary`。
    #[tool(
        description = "Per-device rtdata summary (points/last_ts/online/key values). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_rtdata_summary(
        &self,
        Parameters(req): Parameters<SummaryRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/rtdata/summary",
            &[("staleness", req.staleness.map(|v| v.to_string()))],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_rtdata_summary")
    }

    /// 全量实例配置（脱敏）。映射 `GET /api/v1/insts`。
    #[tool(
        description = "List all instance configs (secrets masked). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_instance_configs(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/insts").await,
            "rsiot_list_instance_configs",
        )
    }

    /// 运行态实例状态快照。映射 `GET /api/v1/inststatus`。
    #[tool(
        description = "Get runtime instance status snapshot (started instances only). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_inststatus(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/inststatus").await,
            "rsiot_get_inststatus",
        )
    }

    /// 列外部集成。映射 `GET /api/v1/integrations`。
    #[tool(
        description = "List external integrations (mole/vnt2 providers). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_integrations(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/integrations").await,
            "rsiot_list_integrations",
        )
    }

    /// 单个集成详情。映射 `GET /api/v1/integrations/{id}`。
    #[tool(
        description = "Get integration detail (status + masked config). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_integration(
        &self,
        Parameters(req): Parameters<GetIntegrationRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!("/api/v1/integrations/{}", encode_query_value(&req.id));
        backend_to_result(self.backend.get(&path).await, "rsiot_get_integration")
    }

    /// 写集成配置。映射 `PUT /api/v1/integrations/{id}/config`。
    #[tool(
        description = "Write integration config (secrets are write-only). Prefer \"secret:<ref>\" for credentials — tool arguments may be persisted in the agent transcript. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_set_integration_config(
        &self,
        Parameters(req): Parameters<SetIntegrationConfigRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/integrations/{}/config",
            encode_query_value(&req.id)
        );
        backend_to_result(
            self.backend.put(&path, &req.config).await,
            "rsiot_set_integration_config",
        )
    }

    /// 执行集成动作。映射 `POST /api/v1/integrations/{id}/actions/{action}`。
    #[tool(
        description = "Run an integration action (e.g. mole start/stop). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_integration_action(
        &self,
        Parameters(req): Parameters<IntegrationActionRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/integrations/{}/actions/{}",
            encode_query_value(&req.id),
            encode_query_value(&req.action)
        );
        backend_to_result(
            self.backend.post(&path, &serde_json::Value::Null).await,
            "rsiot_integration_action",
        )
    }

    /// 集成日志。映射 `GET /api/v1/integrations/{id}/logs`。
    #[tool(
        description = "Get integration logs (level/q/limit). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_integration_logs(
        &self,
        Parameters(req): Parameters<IntegrationLogsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            &format!("/api/v1/integrations/{}/logs", encode_query_value(&req.id)),
            &[
                ("level", req.level),
                ("q", req.q),
                ("limit", req.limit.map(|v| v.to_string())),
            ],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_integration_logs")
    }

    /// 集成面板数据。映射 `GET /api/v1/integrations/{id}/view/{panel}`。
    #[tool(
        description = "Get integration panel data. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_integration_view(
        &self,
        Parameters(req): Parameters<IntegrationViewRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/integrations/{}/view/{}",
            encode_query_value(&req.id),
            encode_query_value(&req.panel)
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_integration_view")
    }

    /// 按 scope 清理数据。映射 `POST /api/v1/purge`。
    #[tool(
        description = "Purge data by scope (destructive maintenance). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_purge(
        &self,
        Parameters(req): Parameters<PurgeRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "scope": req.scope });
        backend_to_result(
            self.backend.post("/api/v1/purge", &body).await,
            "rsiot_purge",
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
    async fn alarm_tools_paths() {
        let (b, s) = server();
        s.rsiot_list_alarms(Parameters(ListAlarmsRequest {
            level: Some("warn,error".into()),
            source: Some("inst 1".into()),
            ack: Some(false),
            devid: None,
            q: Some("温度".into()),
            limit: Some(10),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/alarms?level=warn%2Cerror&source=inst%201&ack=false&q=%E6%B8%A9%E5%BA%A6&limit=10"
        );

        s.rsiot_ack_alarms(Parameters(AckAlarmsRequest {
            keys: vec!["dev1.temp_high".into()],
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[0].0, "/api/v1/alarms/ack");
        assert_eq!(b.recorded_posts()[0].1, json!({"keys": ["dev1.temp_high"]}));

        s.rsiot_clear_alarm(Parameters(ClearAlarmRequest {
            key: "dev1.temp_high".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_deletes()[0], "/api/v1/alarms?key=dev1.temp_high");
    }

    #[tokio::test]
    async fn history_and_tag_tools_paths() {
        let (b, s) = server();
        s.rsiot_query_history(Parameters(QueryHistoryRequest {
            dev_id: "dev1".into(),
            tag: "t1".into(),
            start: Some(1),
            end: Some(2),
            agg: Some("avg".into()),
            interval: Some(60),
            limit: None,
            last: None,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/history?dev_id=dev1&tag=t1&start=1&end=2&agg=avg&interval=60"
        );

        // M4：stats 端点 start/end 必填（与 raw 查询不同），工具 schema 必须对齐。
        s.rsiot_get_history_stats(Parameters(HistoryStatsRequest {
            dev_id: "dev1".into(),
            tag: "t1".into(),
            start: 1,
            end: 2,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/history/stats?dev_id=dev1&tag=t1&start=1&end=2"
        );

        s.rsiot_query_history(Parameters(QueryHistoryRequest {
            dev_id: "dev1".into(),
            tag: "t1".into(),
            start: None,
            end: None,
            agg: None,
            interval: None,
            limit: None,
            last: Some(true),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/history?dev_id=dev1&tag=t1&last=1"
        );

        s.rsiot_batch_history(Parameters(BatchHistoryRequest {
            queries: vec![json!({"dev_id": "d", "tag": "t", "start": 1, "end": 2})],
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[0].0, "/api/v1/history/batch");

        s.rsiot_set_tag(Parameters(SetTagRequest {
            dev_id: "dev1".into(),
            tag: "t1".into(),
            props: json!({"history": true}),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[1].0, "/api/v1/tag/set");
        assert_eq!(
            b.recorded_posts()[1].1,
            json!({"dev_id": "dev1", "tag": "t1", "props": {"history": true}})
        );

        s.rsiot_batch_tags(Parameters(BatchTagsRequest {
            pattern: "dev1.*".into(),
            props: json!({"deadband": 0.1}),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[2].0, "/api/v1/tag/batch");

        s.rsiot_delete_tag(Parameters(DeleteTagRequest {
            dev_id: "dev1".into(),
            tag: "t1".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[3].0, "/api/v1/tag/delete");

        s.rsiot_export_legacy_tags(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/tags/legacy-export"
        );
    }

    #[tokio::test]
    async fn devreg_and_model_tools_paths() {
        let (b, s) = server();
        s.rsiot_list_devreg(Parameters(ListDevregRequest {
            devid: Some("dev 1".into()),
            model: None,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/devreg?devid=dev%201"
        );

        s.rsiot_set_devreg(Parameters(SetDevregRequest {
            device: json!({"devid": "dev1"}),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[0].0, "/api/v1/devreg/set");

        s.rsiot_batch_devreg(Parameters(BatchDevregRequest {
            devices: vec![json!({"devid": "dev1"})],
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[1].0, "/api/v1/devreg/batch");
        assert_eq!(
            b.recorded_posts()[1].1,
            json!({"devices": [{"devid": "dev1"}]})
        );

        s.rsiot_delete_devreg(Parameters(DeleteDevregRequest {
            devid: "dev1".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[2].0, "/api/v1/devreg/delete");

        s.rsiot_retarget_devreg(Parameters(RetargetDevregRequest {
            from_model: "m1".into(),
            to_model: "m2".into(),
            devids: Some(vec!["dev1".into()]),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[3].0, "/api/v1/devreg/retarget");

        s.rsiot_migrate_inline_devices(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(b.recorded_posts()[4].0, "/api/v1/migrate/inline-devices");

        s.rsiot_export_devmodel(Parameters(ExportDevmodelRequest {
            model_id: "m1".into(),
            strip_provenance: Some(true),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/devmodel/m1/export?strip_provenance=true"
        );

        s.rsiot_set_devmodel(Parameters(SetDevmodelRequest {
            model: json!({"model_id": "m1"}),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[5].0, "/api/v1/devmodel/set");

        s.rsiot_update_devmodel(Parameters(SetDevmodelRequest {
            model: json!({"model_id": "m1"}),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[6].0, "/api/v1/devmodel/update");

        s.rsiot_clone_devmodel(Parameters(CloneDevmodelRequest {
            source_model_id: "m1".into(),
            new_model_id: "m2".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[7].0, "/api/v1/devmodel/clone");

        s.rsiot_delete_devmodel(Parameters(DeleteDevmodelRequest {
            model_id: "m1".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[8].0, "/api/v1/devmodel/delete");

        s.rsiot_get_devmodel_catalog(Parameters(CatalogDevmodelRequest {
            catalog_url: Some("http://c".into()),
            catalog_token: None,
            projection: Some("p".into()),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/devmodel/catalog?catalog_url=http%3A%2F%2Fc&projection=p"
        );

        s.rsiot_pull_devmodels(Parameters(PullDevmodelsRequest {
            catalog_url: None,
            catalog_token: None,
            projection: None,
            models: vec!["m1".into()],
            include_retired: false,
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[9].0, "/api/v1/devmodel/pull");
        assert_eq!(
            b.recorded_posts()[9].1,
            json!({"models": ["m1"], "include_retired": false})
        );
    }

    #[tokio::test]
    async fn sync_and_discovery_tools_paths() {
        let (b, s) = server();
        s.rsiot_get_sync_status(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/sync/status"
        );

        s.rsiot_sync_apply(Parameters(SyncApplyRequest {
            body: json!({"models": []}),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[0].0, "/api/v1/sync/apply");
        assert_eq!(b.recorded_posts()[0].1, json!({"models": []}));

        s.rsiot_sync_adopt(Parameters(SyncApplyRequest {
            body: json!({"model_id": "m1"}),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[1].0, "/api/v1/sync/adopt");

        s.rsiot_sync_detach(Parameters(SyncModelRequest {
            model_id: "m1".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[2].0, "/api/v1/sync/detach");

        s.rsiot_sync_retire(Parameters(SyncModelRequest {
            model_id: "m1".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[3].0, "/api/v1/sync/retire");

        s.rsiot_list_discoveries(Parameters(ListDiscoveriesRequest {
            dev_id: Some("dev1".into()),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/discoveries?dev_id=dev1"
        );

        s.rsiot_adopt_discovery(Parameters(AdoptDiscoveryRequest {
            model_id: "m1".into(),
            tags: vec![json!({"name": "t", "data_type": "f32"})],
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[4].0, "/api/v1/discovery/adopt");
        assert_eq!(
            b.recorded_posts()[4].1,
            json!({"model_id": "m1", "tags": [{"name": "t", "data_type": "f32"}]})
        );

        s.rsiot_clear_discoveries(Parameters(ClearDiscoveriesRequest { dev_id: None }))
            .await
            .unwrap();
        assert_eq!(b.recorded_posts()[5].0, "/api/v1/discovery/clear");
        assert_eq!(b.recorded_posts()[5].1, json!({}));
    }

    #[tokio::test]
    async fn observability_and_integration_tools_paths() {
        let (b, s) = server();
        s.rsiot_get_rtdata_summary(Parameters(SummaryRequest {
            staleness: Some(30),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/rtdata/summary?staleness=30"
        );

        s.rsiot_list_instance_configs(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(b.recorded_paths().last().unwrap().as_str(), "/api/v1/insts");

        s.rsiot_get_inststatus(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/inststatus"
        );

        s.rsiot_list_integrations(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/integrations"
        );

        s.rsiot_get_integration(Parameters(GetIntegrationRequest { id: "mole".into() }))
            .await
            .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/integrations/mole"
        );

        s.rsiot_set_integration_config(Parameters(SetIntegrationConfigRequest {
            id: "mole".into(),
            config: json!({"enabled": true}),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[0].0, "/api/v1/integrations/mole/config");
        assert_eq!(b.recorded_posts()[0].1, json!({"enabled": true}));

        s.rsiot_integration_action(Parameters(IntegrationActionRequest {
            id: "mole".into(),
            action: "start".into(),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts()[1].0,
            "/api/v1/integrations/mole/actions/start"
        );

        s.rsiot_get_integration_logs(Parameters(IntegrationLogsRequest {
            id: "mole".into(),
            level: Some("warn".into()),
            q: None,
            limit: Some(50),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/integrations/mole/logs?level=warn&limit=50"
        );

        s.rsiot_get_integration_view(Parameters(IntegrationViewRequest {
            id: "mole".into(),
            panel: "status".into(),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/integrations/mole/view/status"
        );

        s.rsiot_purge(Parameters(PurgeRequest {
            scope: "rtdata".into(),
        }))
        .await
        .unwrap();
        assert_eq!(b.recorded_posts()[2].0, "/api/v1/purge");
        assert_eq!(b.recorded_posts()[2].1, json!({"scope": "rtdata"}));
    }
}
