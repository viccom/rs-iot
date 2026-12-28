//! MCP server 工具声明 + risk 框架。
//!
//! 对标 dbx-mcp `server.rs`，砍掉 dbx 的 SQL/Mongo/Redis 大量工具与 6 层 sql_risk 校验。
//! rs-iot 工具是薄翻译层（调主进程 REST），risk 绑定**工具名**（工具本身就是 read/write 语义），
//! 故 6 层校验砍到 3 档（read_only / write / 关键设备禁写）。
//!
//! 所有工具共用 `backend_to_result` helper（成功包 pretty JSON Text / 失败包 error Text），
//! 工具方法体压到 2-3 行，避免逐工具重复 match。

use std::sync::Arc;

use rmcp::{
    handler::server::{tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;

use crate::mcp::backend::{BackendError, RsiotBackend};

// ============ 工具参数 structs ============

/// `rsiot_list_devices`：列设备。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListDevicesRequest {
    #[schemars(description = "Optional device ID filter; omit to list all devices")]
    pub dev_id: Option<String>,
}

/// `rsiot_read_tags`：读实时数据。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadTagsRequest {
    #[schemars(description = "Optional device ID; omit to read all devices' latest values")]
    pub dev_id: Option<String>,
}

/// `rsiot_get_recent_logs`：取最近日志。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetRecentLogsRequest {
    #[schemars(description = "Filter by minimum level, e.g. \"warn\" returns error+warn")]
    pub level: Option<String>,
    #[schemars(description = "Filter by exact tracing target, e.g. \"io_trace\"")]
    pub target: Option<String>,
    #[schemars(description = "Max entries to return (default 200)")]
    pub limit: Option<usize>,
}

/// `rsiot_get_packet_trace_logs`：读最近报文 trace（`io_trace` target）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetPacketTraceLogsRequest {
    #[schemars(description = "Max entries to return (default 200)")]
    pub limit: Option<usize>,
}

/// `rsiot_get_log_file_tail`：读 `log.dir` 下日志文件尾部（历史日志）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetLogFileTailRequest {
    #[schemars(description = "Max tail lines (default 200, max 2000)")]
    pub lines: Option<u32>,
    #[schemars(description = "Log date YYYY-MM-DD; omit for the newest file")]
    pub date: Option<String>,
}

/// 无参工具的占位 struct（rmcp `Parameters<T>` 要求一个具体类型）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NoParams {}

/// `rsiot_send_device_command`：下发写命令到设备（高危写）。
///
/// 对标 rs-iot `CommandReq`（`src/api/routes_command.rs:17`）：`data` 是嵌套 JSON 文本，
/// 由具体南向插件 `handle_write` 解析（opcua `{node_id,value,opc_type}` / modbus `{address,value}`）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendCommandRequest {
    #[schemars(description = "Target instance ID (routing key for the write bus)")]
    pub instance: String,
    #[schemars(description = "Target device ID (business validation, not routing)")]
    pub devid: String,
    #[schemars(description = "Command type, e.g. \"write\". Plugin dispatches on this.")]
    pub cmd: String,
    #[schemars(
        description = "Command payload as JSON text, e.g. {\"address\":\"holding:0:f32\",\"value\":12.34}"
    )]
    pub data: String,
}

/// `rsiot_start_instance` / `rsiot_stop_instance`：启停实例。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InstanceRequest {
    #[schemars(description = "Instance ID to start or stop")]
    pub inst_id: String,
}

/// `rsiot_save_lua_script`：写 lua 脚本。映射 `POST /api/v1/lua/script/save`。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SaveScriptRequest {
    #[schemars(
        description = "Script directory name (e.g. \"devA\"), written to scripts/<name>/main.lua. Only [A-Za-z0-9_-]."
    )]
    pub name: String,
    #[schemars(description = "Content of main.lua")]
    pub content: String,
    #[schemars(
        description = "Asset kind: \"script\" (default, scripts/<name>/main.lua) or \"lib\" (site shared library scripts/_lib/<org>/<name>.lua, needs >=2 segments and must not collide with reserved stdlib namespaces)"
    )]
    pub kind: Option<String>,
}

/// `rsiot_start_packet_trace`：激活报文 trace。对标 `routes_trace::TraceReq`。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StartPacketTraceRequest {
    #[schemars(description = "Instance must be Running, or rs-iot returns 404")]
    pub inst_id: String,
    #[schemars(description = "Trace duration in seconds (default 60)")]
    pub duration_secs: Option<u64>,
}

/// `rsiot_stop_packet_trace`：关报文 trace。对标 `routes_trace::IdQuery`（query 参数）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StopPacketTraceRequest {
    #[schemars(description = "Instance ID to stop tracing")]
    pub inst_id: String,
}

/// `rsiot_get_instance_stats`：实例指标。对标 `routes_stat::InstQuery`。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetInstanceStatsRequest {
    #[schemars(description = "Omit to return stats for all instances")]
    pub inst_id: Option<String>,
}

/// `rsiot_reload_lua_instance`：重载 lua 实例（stop+start）。对标 `routes_lua::InstQuery`。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReloadLuaRequest {
    #[schemars(description = "luaClient instance ID (non-lua instance returns 400)")]
    pub inst_id: String,
}

/// `rsiot_get_instance_config`：读实例完整配置。对标 `routes_inst::IdQuery`。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetInstanceConfigRequest {
    #[schemars(description = "Instance ID")]
    pub inst_id: String,
}

/// `rsiot_set_instance`：建/改实例。对标 `routes_inst::SetReq`（inst_id + 原样配置对象）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SetInstanceRequest {
    #[schemars(description = "Instance ID (unique, routing key)")]
    pub inst_id: String,
    #[schemars(
        description = "Full InstConfig JSON: inst_name/app_code(plugin name)/app_type(south|north)/auto_start/app_config(arbitrary plugin config)/devices/host_kind(builtin|external). rs-iot validates on deserialize."
    )]
    pub object: serde_json::Value,
}

/// `rsiot_delete_instance`：删实例。对标 `routes_inst::DelReq`。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteInstanceRequest {
    #[schemars(description = "Instance ID to delete")]
    pub inst_id: String,
}

/// `rsiot_set_device`：绑定已注册设备到指定实例。对标 `routes_device::SetReq`
/// （inst_id + dev_id + object（bind 参数）——M-2 起设备是 devreg 全局实体，
/// 点表由设备模型展开，本工具只做实例绑定，不再是 DeviceSpec 写入）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SetDeviceRequest {
    #[schemars(description = "Target instance ID to bind the device to")]
    pub inst_id: String,
    #[schemars(
        description = "Device ID (must already exist in devreg — the sole birthplace of device metadata; rs-iot returns 400 otherwise)"
    )]
    pub dev_id: String,
    #[schemars(
        description = "Bind params JSON, e.g. {\"slave_id\": 2}. NOT a DeviceSpec — the point table derives from the device's model in devreg"
    )]
    pub object: serde_json::Value,
}

/// `rsiot_delete_device`：从指定实例解绑设备。对标 `routes_device::DelReq`。
///
/// 设备是全局实体：只移除实例绑定（devreg 条目与模型保留）；归属清空才清 rtdata。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteDeviceRequest {
    #[schemars(description = "Owning instance ID to unbind from")]
    pub inst_id: String,
    #[schemars(
        description = "Device ID to unbind (devreg entry is kept — device is a global entity)"
    )]
    pub dev_id: String,
}

/// `rsiot_list_devmodels`：列设备模型。对标 `routes_model::ListQuery`。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListDevmodelsRequest {
    #[schemars(description = "Optional model ID filter; omit to list all device models")]
    pub model_id: Option<String>,
}

/// `rsiot_list_effective_tags`：列 effective 标签视图。对标 `routes_tag::ListQuery`。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListEffectiveTagsRequest {
    #[schemars(description = "Optional device ID filter; omit for all devices")]
    pub dev_id: Option<String>,
    #[schemars(
        description = "true = only tags whitelisted for history archiving (effective value)"
    )]
    pub history: Option<bool>,
}

// ============ query 拼接辅助 ============

/// percent-encode query 参数值（输入边界防护，对标规则5「系统边界处验证输入」）。
///
/// `dev_id`/`level`/`target` 来自 agent（自由文本），直接 `format!` 拼 query 会因 `&`/`=`/`+`/
/// 空格/`#`/非 ASCII 等字符破坏 URL 或注入额外参数。本 helper 把这些字符转 `%XX`。
///
/// 保留 unreserved（`A-Za-z0-9-_.~`，RFC 3986）原样，其余一律 `%XX` 编码（保守，宁可多编）。
pub(crate) fn encode_query_value(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// 拼 GET 查询串（`None` 值跳过；值经 percent-encode）。`base` 不含 `?`。
pub(crate) fn get_with_query(base: &str, params: &[(&str, Option<String>)]) -> String {
    let qs: Vec<String> = params
        .iter()
        .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k}={}", encode_query_value(v))))
        .collect();
    if qs.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", qs.join("&"))
    }
}

// ============ risk 框架 ============

/// 工具风险三档（rs-iot 独有，对标 dbx-mcp `sql_risk` 但绑定工具名）。
///
/// - `ReadOnly`：查询类，agent 自动放行（对标 rmcp `readOnlyHint`，但运行时判定更灵活）。
/// - `Write`：写设备/启停实例/写脚本，工具描述声明 "requires approval"，由 reasonix Ask 模式拦。
/// - `CriticalWrite`：建/删实例与设备绑定/解绑，受 `RiskPolicy` 总开关管制（默认拦，见 `check_risk`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolRisk {
    ReadOnly,
    Write,
    CriticalWrite,
}

/// 工具名 → risk 档全量表（唯一权威源）。
///
/// 新增工具必须在此登记，未登记名字按 `CriticalWrite` **fail-closed**。
/// 完整性由 `server::tests::all_tools_registered_in_risk_table`（无重复 + 计数）
/// 与 `tests/mcp_protocol.rs`（list_tools 集合 == 本表）双向锁定。
pub const TOOL_RISKS: &[(&str, ToolRisk)] = &[
    ("rsiot_list_devices", ToolRisk::ReadOnly),
    ("rsiot_read_tags", ToolRisk::ReadOnly),
    ("rsiot_get_status", ToolRisk::ReadOnly),
    ("rsiot_list_instances", ToolRisk::ReadOnly),
    ("rsiot_get_recent_logs", ToolRisk::ReadOnly),
    ("rsiot_get_packet_trace_logs", ToolRisk::ReadOnly),
    ("rsiot_get_log_file_tail", ToolRisk::ReadOnly),
    ("rsiot_get_config", ToolRisk::ReadOnly),
    ("rsiot_list_packet_trace", ToolRisk::ReadOnly),
    ("rsiot_get_instance_stats", ToolRisk::ReadOnly),
    ("rsiot_list_lua_scripts", ToolRisk::ReadOnly),
    ("rsiot_get_instance_config", ToolRisk::ReadOnly),
    ("rsiot_list_plugins", ToolRisk::ReadOnly),
    ("rsiot_get_sysinfo", ToolRisk::ReadOnly),
    ("rsiot_list_devmodels", ToolRisk::ReadOnly),
    ("rsiot_list_effective_tags", ToolRisk::ReadOnly),
    ("rsiot_list_alarms", ToolRisk::ReadOnly),
    ("rsiot_query_history", ToolRisk::ReadOnly),
    ("rsiot_get_history_stats", ToolRisk::ReadOnly),
    ("rsiot_batch_history", ToolRisk::ReadOnly),
    ("rsiot_export_legacy_tags", ToolRisk::ReadOnly),
    ("rsiot_list_devreg", ToolRisk::ReadOnly),
    ("rsiot_export_devmodel", ToolRisk::ReadOnly),
    ("rsiot_get_devmodel_catalog", ToolRisk::ReadOnly),
    ("rsiot_get_sync_status", ToolRisk::ReadOnly),
    ("rsiot_list_discoveries", ToolRisk::ReadOnly),
    ("rsiot_get_rtdata_summary", ToolRisk::ReadOnly),
    ("rsiot_list_instance_configs", ToolRisk::ReadOnly),
    ("rsiot_get_inststatus", ToolRisk::ReadOnly),
    ("rsiot_list_integrations", ToolRisk::ReadOnly),
    ("rsiot_get_integration", ToolRisk::ReadOnly),
    ("rsiot_get_integration_logs", ToolRisk::ReadOnly),
    ("rsiot_get_integration_view", ToolRisk::ReadOnly),
    ("rsiot_get_lua_script", ToolRisk::ReadOnly),
    ("rsiot_list_lua_script_versions", ToolRisk::ReadOnly),
    ("rsiot_validate_lua_script", ToolRisk::ReadOnly),
    ("rsiot_get_lua_capabilities", ToolRisk::ReadOnly),
    ("rsiot_list_lua_packages", ToolRisk::ReadOnly),
    ("rsiot_get_lua_package", ToolRisk::ReadOnly),
    ("rsiot_list_lua_packages_catalog", ToolRisk::ReadOnly),
    ("rsiot_list_lua_stdlib", ToolRisk::ReadOnly),
    ("rsiot_list_hmi_docs", ToolRisk::ReadOnly),
    ("rsiot_get_hmi_doc", ToolRisk::ReadOnly),
    ("rsiot_list_hmi_doc_versions", ToolRisk::ReadOnly),
    ("rsiot_get_hmi_doc_version", ToolRisk::ReadOnly),
    ("rsiot_send_device_command", ToolRisk::Write),
    ("rsiot_start_instance", ToolRisk::Write),
    ("rsiot_stop_instance", ToolRisk::Write),
    ("rsiot_save_lua_script", ToolRisk::Write),
    ("rsiot_start_packet_trace", ToolRisk::Write),
    ("rsiot_stop_packet_trace", ToolRisk::Write),
    ("rsiot_reload_lua_instance", ToolRisk::Write),
    ("rsiot_ack_alarms", ToolRisk::Write),
    ("rsiot_clear_alarm", ToolRisk::Write),
    ("rsiot_set_tag", ToolRisk::Write),
    ("rsiot_batch_tags", ToolRisk::Write),
    ("rsiot_rollback_lua_script", ToolRisk::Write),
    ("rsiot_pack_lua_package", ToolRisk::Write),
    ("rsiot_put_hmi_doc", ToolRisk::Write),
    ("rsiot_set_instance", ToolRisk::CriticalWrite),
    ("rsiot_delete_instance", ToolRisk::CriticalWrite),
    ("rsiot_set_device", ToolRisk::CriticalWrite),
    ("rsiot_delete_device", ToolRisk::CriticalWrite),
    ("rsiot_delete_tag", ToolRisk::CriticalWrite),
    ("rsiot_set_devreg", ToolRisk::CriticalWrite),
    ("rsiot_batch_devreg", ToolRisk::CriticalWrite),
    ("rsiot_delete_devreg", ToolRisk::CriticalWrite),
    ("rsiot_retarget_devreg", ToolRisk::CriticalWrite),
    ("rsiot_migrate_inline_devices", ToolRisk::CriticalWrite),
    ("rsiot_set_devmodel", ToolRisk::CriticalWrite),
    ("rsiot_update_devmodel", ToolRisk::CriticalWrite),
    ("rsiot_clone_devmodel", ToolRisk::CriticalWrite),
    ("rsiot_delete_devmodel", ToolRisk::CriticalWrite),
    ("rsiot_pull_devmodels", ToolRisk::CriticalWrite),
    ("rsiot_sync_apply", ToolRisk::CriticalWrite),
    ("rsiot_sync_adopt", ToolRisk::CriticalWrite),
    ("rsiot_sync_detach", ToolRisk::CriticalWrite),
    ("rsiot_sync_retire", ToolRisk::CriticalWrite),
    ("rsiot_adopt_discovery", ToolRisk::CriticalWrite),
    ("rsiot_clear_discoveries", ToolRisk::CriticalWrite),
    ("rsiot_set_integration_config", ToolRisk::CriticalWrite),
    ("rsiot_integration_action", ToolRisk::CriticalWrite),
    ("rsiot_purge", ToolRisk::CriticalWrite),
    ("rsiot_import_lua_packages", ToolRisk::CriticalWrite),
    ("rsiot_sync_lua_packages", ToolRisk::CriticalWrite),
    ("rsiot_rollback_lua_package", ToolRisk::CriticalWrite),
    ("rsiot_detach_lua_package", ToolRisk::CriticalWrite),
    ("rsiot_clone_lua_package", ToolRisk::CriticalWrite),
    ("rsiot_remove_lua_package", ToolRisk::CriticalWrite),
    ("rsiot_sync_lua_stdlib", ToolRisk::CriticalWrite),
    ("rsiot_delete_hmi_doc", ToolRisk::CriticalWrite),
    ("rsiot_rollback_hmi_doc", ToolRisk::CriticalWrite),
];

fn tool_risk(name: &str) -> ToolRisk {
    TOOL_RISKS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, r)| *r)
        .unwrap_or(ToolRisk::CriticalWrite)
}

/// risk 拦截策略。
///
/// P0 实现：仅 `allow_critical_writes` 总开关——`false`（默认）所有 `CriticalWrite` 返 error
/// （安全默认，生产想开才开）；`true` 放行（开发/受控环境）。
///
/// P1 扩展点（留接口不实现，避 dead_code）：加 `critical_device_ids: HashSet<String>`，
/// `set/delete_device` 的 dev_id 命中即拒（即使总开关放开）——在 `check_risk` 内读参数实现。
#[derive(Debug, Clone)]
pub struct RiskPolicy {
    /// 硬闸开关：`true`=所有 CriticalWrite 被拦截（生产双保险）；`false`=放行给
    /// serve 审批层（默认——写工具带 destructive annotation，serve Ask 模式触发
    /// approval_request，用户在 UI 决策）。
    deny_critical_writes: bool,
}

impl Default for RiskPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl RiskPolicy {
    /// 默认放行 CriticalWrite 到 serve 审批层。
    ///
    /// 历史设计默认最严（全拦）——现场实测暴露误伤：AI 建实例是常规需求（用户明确
    /// 要求），被 MCP 层硬闸拦在 serve 审批**之前**，审批弹窗永不出现、用户无决策
    /// 入口（AI 卡"思考中"）。serve 的 Ask 审批已是用户可见的决策机制，MCP 层硬闸
    /// 是重复防线且误伤——改为默认放行，`RSIOT_MCP_DENY_CRITICAL_WRITES=1` 时硬拦。
    pub fn new() -> Self {
        Self {
            deny_critical_writes: false,
        }
    }

    /// 硬拦全部 CriticalWrite（生产双保险 / 集成测试用）。
    pub fn deny_all() -> Self {
        Self {
            deny_critical_writes: true,
        }
    }

    /// 从环境变量构造：`RSIOT_MCP_DENY_CRITICAL_WRITES=1|true|yes|on` 硬拦
    /// CriticalWrite（大小写不敏感，生产部署可设此双保险；默认不设 = 放行给审批）。
    pub fn from_env() -> Self {
        let deny = std::env::var("RSIOT_MCP_DENY_CRITICAL_WRITES")
            .map(|v| {
                let v = v.trim();
                v == "1"
                    || v.eq_ignore_ascii_case("true")
                    || v.eq_ignore_ascii_case("yes")
                    || v.eq_ignore_ascii_case("on")
            })
            .unwrap_or(false);
        Self {
            deny_critical_writes: deny,
        }
    }

    /// 判定工具是否被 risk 策略拦截。返 `Some(error CallToolResult)` = 拦截，`None` = 放行。
    ///
    /// 拦截返 `CallToolResult::error`（非协议 Err）——工具级失败，agent 看可读文本自行决策，
    /// 与 `backend_to_result` 既有错误约定一致。
    fn check(&self, name: &str) -> Option<CallToolResult> {
        if matches!(tool_risk(name), ToolRisk::CriticalWrite) && self.deny_critical_writes {
            // P1 扩展点：此处可读 request.arguments 取 dev_id/inst_id，
            // 命中 critical_device_ids 即拒（即使总开关放开）。
            Some(CallToolResult::error(vec![ContentBlock::text(format!(
                "{name} blocked: CriticalWrite tool (structural/executable change). \
                 RSIOT_MCP_DENY_CRITICAL_WRITES=1 is set; unset it (or use an explicit \
                 per-device policy) to allow this call through the approval layer."
            ))]))
        } else {
            None
        }
    }
}

// ============ server 主体 ============

/// MCP server 主体。
///
/// 持有 `Arc<dyn RsiotBackend>`（WebBackend 注入，测试可换 FakeBackend）。
/// `#[tool_router]` 注册所有 `#[tool]` 方法；`#[tool_handler]` 自动生成
/// `call_tool`/`list_tools`/`get_tool`/`get_info`（rmcp 官方模式，见 docs.rs/rmcp）。
pub struct RsiotMcpServer {
    pub(crate) backend: Arc<dyn RsiotBackend>,
    /// CriticalWrite 硬闸（默认放行给 serve 审批；main 从 `RSIOT_MCP_DENY_CRITICAL_WRITES` 构造）。
    risk_policy: RiskPolicy,
    /// 组合后的工具路由器（core + ops + lua + hmi；rmcp 3 支持多 impl 块合并）。
    tool_router: ToolRouter<Self>,
}

impl RsiotMcpServer {
    /// 构造 server，注入 backend + risk 策略（`RiskPolicy::default()` = 最严）。
    pub fn new(backend: Arc<dyn RsiotBackend>, risk_policy: RiskPolicy) -> Self {
        Self {
            backend,
            risk_policy,
            tool_router: Self::shared_tool_router().clone(),
        }
    }

    /// 组合路由器只构造一次（91 条路由）；B 阶段每会话 `new` 不再重复建表。
    fn shared_tool_router() -> &'static ToolRouter<Self> {
        static ROUTER: std::sync::OnceLock<ToolRouter<RsiotMcpServer>> = std::sync::OnceLock::new();
        ROUTER.get_or_init(|| {
            Self::tool_router_core()
                + Self::tool_router_ops()
                + Self::tool_router_lua()
                + Self::tool_router_hmi()
        })
    }
}

/// 统一包装 backend 调用结果为 `CallToolResult`（所有薄翻译工具共用）。
///
/// - 成功：JSON pretty-print 成 Text 给 agent（可读，无需结构化 schema）。
/// - 失败：错误包成 error ContentBlock（`is_error=true`），不走协议级 Err
///   （协议 Err 是参数解析失败等；backend 不可达是工具层错误，agent 应看到可读文本）。
pub(crate) fn backend_to_result(
    result: Result<serde_json::Value, BackendError>,
    tool_name: &str,
) -> Result<CallToolResult, rmcp::ErrorData> {
    match result {
        Ok(value) => {
            let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
            Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
        }
        Err(e) => Ok(CallToolResult::error(vec![ContentBlock::text(format!(
            "{tool_name} failed: {e}"
        ))])),
    }
}

#[tool_router(router = tool_router_core, vis = "pub(crate)")]
impl RsiotMcpServer {
    // ---- 只读工具（agent 自动放行，对标 readOnlyHint）----

    /// `rsiot_list_devices`：列设备。映射 `GET /api/v1/devices`。
    ///
    /// 后端该端点是 **devreg 派生权威视图（M-2）**：设备清单出自模型注册表
    /// （devmodels + devreg，点表从设备模型展开）∪ dev2inst 运行时补集。
    /// MCP 保持薄翻译层，不复制业务逻辑。
    #[tool(
        description = "List devices from the devreg-derived authoritative aggregate (M-2): point tables expand from device models in the registry, plus runtime-only entries. Optionally filtered by dev_id; each device includes collection points (children). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_devices(
        &self,
        Parameters(req): Parameters<ListDevicesRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = match &req.dev_id {
            Some(id) => format!("/api/v1/device/get?dev_id={}", encode_query_value(id)),
            None => "/api/v1/devices".to_string(),
        };
        backend_to_result(self.backend.get(&path).await, "rsiot_list_devices")
    }

    /// `rsiot_read_tags`：读设备实时数据。映射 `GET /api/v1/rtdatas?dev_id=`。
    #[tool(
        description = "Read latest values of device tags from the gateway. Pass dev_id for a single device, or omit for all devices. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_read_tags(
        &self,
        Parameters(req): Parameters<ReadTagsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = match &req.dev_id {
            Some(id) => format!("/api/v1/rtdatas?dev_id={}", encode_query_value(id)),
            None => "/api/v1/rtdatas".to_string(),
        };
        backend_to_result(self.backend.get(&path).await, "rsiot_read_tags")
    }

    /// `rsiot_get_status`：网关综合状态（实例/计数器/CPU/mem）。映射 `GET /api/v1/sysstatus`。
    #[tool(
        description = "Get gateway overall status: running instances, pipeline/hub/mqtt counters, process CPU/memory. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_status(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/sysstatus").await,
            "rsiot_get_status",
        )
    }

    /// `rsiot_list_instances`：列实例名册（配置全集 ∪ 运行态）。映射 `GET /api/v1/inst/roster`。
    #[tool(
        description = "List ALL gateway plugin instances (configured + running state), including auto_start=false ones never started. Each entry carries its state (running/stopped/failed etc). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_instances(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/inst/roster").await,
            "rsiot_list_instances",
        )
    }

    /// `rsiot_get_recent_logs`：取最近日志。映射 `GET /api/v1/logs/recent`。
    #[tool(
        description = "Get recent structured log entries from the gateway ring buffer. Filter by level (e.g. \"warn\" = error+warn), tracing target (e.g. \"io_trace\" for packet trace), and limit. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_recent_logs(
        &self,
        Parameters(req): Parameters<GetRecentLogsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        // 拼 query：只拼非空参数，避免尾随 &；level/target 经 percent-encode 防注入。
        let mut qs: Vec<String> = Vec::new();
        if let Some(l) = &req.level {
            qs.push(format!("level={}", encode_query_value(l)));
        }
        if let Some(t) = &req.target {
            qs.push(format!("target={}", encode_query_value(t)));
        }
        if let Some(n) = req.limit {
            qs.push(format!("limit={n}"));
        }
        let path = if qs.is_empty() {
            "/api/v1/logs/recent".to_string()
        } else {
            format!("/api/v1/logs/recent?{}", qs.join("&"))
        };
        backend_to_result(self.backend.get(&path).await, "rsiot_get_recent_logs")
    }

    /// `rsiot_get_packet_trace_logs`：读报文 trace 原始字节（`io_trace` target）。
    ///
    /// 先 `rsiot_start_packet_trace` 激活；本工具从日志 ring buffer 拉最近
    /// `io_trace` 行（hex/ascii）——远程 Agent 诊断协议问题的专用读口。Read-only。
    #[tool(
        description = "Read recent raw packet-trace lines (tracing target io_trace: TX/RX hex/ascii) from the log ring buffer. Start a trace with rsiot_start_packet_trace and stop it with rsiot_stop_packet_trace; note the ring buffer may still contain lines from a recently stopped trace (check timestamps). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_packet_trace_logs(
        &self,
        Parameters(req): Parameters<GetPacketTraceLogsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/logs/recent",
            &[
                ("target", Some("io_trace".to_string())),
                ("limit", req.limit.map(|v| v.to_string())),
            ],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_packet_trace_logs")
    }

    /// `rsiot_get_log_file_tail`：读日志文件尾部（`log.dir` 下的 `rs-iot.log*`）。
    ///
    /// 用于诊断早于内存 ring buffer 的问题；日期严格 `YYYY-MM-DD`，只读
    /// `log.dir` 内文件，最多返回 2000 行 / 8 MiB 窗口。Read-only。
    #[tool(
        description = "Read the tail of a log file under log.dir (default: newest rs-iot.log.YYYY-MM-DD; optional date and lines, max 2000). Use when the issue is older than the in-memory ring buffer (rsiot_get_recent_logs). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_log_file_tail(
        &self,
        Parameters(req): Parameters<GetLogFileTailRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/logs/file",
            &[
                ("lines", req.lines.map(|v| v.to_string())),
                ("date", req.date),
            ],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_log_file_tail")
    }

    // ---- 写工具（reasonix Ask 权限模式拦截，工具描述声明 requires approval）----
    // P0 risk 实现：MCP server 侧不拦截写——由 reasonix 侧 Ask 模式按工具描述决定是否弹审批。
    // CriticalWrite 框架（关键设备禁写）P1 在 backend 层加，对标 dbx production_safety。

    /// `rsiot_send_device_command`：下发写命令。映射 `POST /api/v1/command/send`。
    ///
    /// **高危**：直接写设备寄存器/节点。data 由插件解析（modbus `{address,value}` / opcua
    /// `{node_id,value,opc_type}`）。实例未运行返回 404。
    #[tool(
        description = "Send a write command to a device via its running instance (e.g. write a Modbus register or OPC UA node). HIGH RISK: modifies device state. The `data` field is plugin-specific JSON (e.g. {\"address\":\"holding:0:f32\",\"value\":12.5}). Requires approval.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_send_device_command(
        &self,
        Parameters(req): Parameters<SendCommandRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        // 对标 rs-iot CommandReq：data 是 JSON 文本字符串（嵌套），非内联 object。
        let body = serde_json::json!({
            "instance": req.instance,
            "devid": req.devid,
            "cmd": req.cmd,
            "data": req.data,
        });
        backend_to_result(
            self.backend.post("/api/v1/command/send", &body).await,
            "rsiot_send_device_command",
        )
    }

    /// `rsiot_start_instance`：启动实例。映射 `POST /api/v1/startinst`。
    #[tool(
        description = "Start a south (source) instance by inst_id. The instance begins collecting from its configured devices. Requires approval."
    )]
    async fn rsiot_start_instance(
        &self,
        Parameters(req): Parameters<InstanceRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "inst_id": req.inst_id });
        backend_to_result(
            self.backend.post("/api/v1/startinst", &body).await,
            "rsiot_start_instance",
        )
    }

    /// `rsiot_stop_instance`：停止实例。映射 `POST /api/v1/stopinst`。
    #[tool(
        description = "Stop a running instance by inst_id. Its collection tasks are cancelled. Requires approval."
    )]
    async fn rsiot_stop_instance(
        &self,
        Parameters(req): Parameters<InstanceRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "inst_id": req.inst_id });
        backend_to_result(
            self.backend.post("/api/v1/stopinst", &body).await,
            "rsiot_stop_instance",
        )
    }

    /// `rsiot_save_lua_script`：写 lua 脚本。映射 `POST /api/v1/lua/script/save`。
    ///
    /// **写操作**：修改 scripts/ 文件树（路径白名单由 rs-iot 主进程强制）。
    /// 写后对**运行中**实例调 `rsiot_reload_lua_instance`（stop+start）生效——不要用
    /// `rsiot_start_instance`（对运行中实例是错误路径）。
    #[tool(
        description = "Write a lua collection script to scripts/<name>/main.lua (kind=script, default) or a site shared library to scripts/_lib/<org>/<name>.lua (kind=lib). After saving, call rsiot_reload_lua_instance to apply to a running luaClient (lib changes trigger watcher auto-reload). Requires approval."
    )]
    async fn rsiot_save_lua_script(
        &self,
        Parameters(req): Parameters<SaveScriptRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body =
            serde_json::json!({ "name": req.name, "content": req.content, "kind": req.kind });
        backend_to_result(
            self.backend.post("/api/v1/lua/script/save", &body).await,
            "rsiot_save_lua_script",
        )
    }

    /// `rsiot_get_config`：读脱敏配置。映射 `GET /api/v1/config`。
    ///
    /// 返回的配置已脱敏（jwt_secret/mqtt 凭据遮蔽为 "***"），agent 可安全读取做诊断。
    #[tool(
        description = "Read the gateway configuration with secrets masked (jwt_secret and mqtt credentials shown as \"***\"). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_config(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(self.backend.get("/api/v1/config").await, "rsiot_get_config")
    }

    // ---- 报文 trace（开关语义与实例生命周期解耦；激活后收发字节经 io_trace target 进日志 ring buffer）----

    /// `rsiot_start_packet_trace`：激活实例报文 trace。映射 `POST /api/v1/inst/trace`。
    ///
    /// 实例须 Running（未运行 → 404）。返回 deadline_ms（trace 到时自动失效）。
    /// 激活后用 `rsiot_get_packet_trace_logs` 读 `io_trace` 原始报文行。
    #[tool(
        description = "Start packet-level trace for a RUNNING instance (raw TX/RX bytes go to io_trace log target). Returns deadline_ms. Instance must be Running or rs-iot returns 404. Requires approval."
    )]
    async fn rsiot_start_packet_trace(
        &self,
        Parameters(req): Parameters<StartPacketTraceRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        // duration_secs 上界 86400(1 天):rs-iot 侧 `(x as i64)*1000` 在 debug 构建
        // 对超大 u64 溢出 panic(审查 finding)。1 天已是超长调试窗口。
        let dur = req.duration_secs.unwrap_or(60).min(86400);
        let body = serde_json::json!({
            "inst_id": req.inst_id,
            "duration_secs": dur,
        });
        backend_to_result(
            self.backend.post("/api/v1/inst/trace", &body).await,
            "rsiot_start_packet_trace",
        )
    }

    /// `rsiot_list_packet_trace`：当前激活 trace 的实例列表。映射 `GET /api/v1/inst/trace`。
    #[tool(
        description = "List currently active packet-trace instance IDs (lazy-expired). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_packet_trace(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/inst/trace").await,
            "rsiot_list_packet_trace",
        )
    }

    /// `rsiot_stop_packet_trace`：关闭实例报文 trace。映射 `DELETE /api/v1/inst/trace?inst_id=`。
    #[tool(
        description = "Stop packet trace for an instance (DELETE /api/v1/inst/trace). Requires approval."
    )]
    async fn rsiot_stop_packet_trace(
        &self,
        Parameters(req): Parameters<StopPacketTraceRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/inst/trace?inst_id={}",
            encode_query_value(&req.inst_id)
        );
        backend_to_result(self.backend.delete(&path).await, "rsiot_stop_packet_trace")
    }

    // ---- 诊断（比 list_instances 更富的实例健康视图）----

    /// `rsiot_get_instance_stats`：实例指标（state + plugin health JSON）。映射 `GET /api/v1/inst/stats`。
    ///
    /// 不带 inst_id 返全实例数组；带则返单实例 `{inst_id, app_code, host_kind, state, health}`。
    #[tool(
        description = "Get per-instance stats: process state + plugin health JSON. Pass inst_id for one instance, omit for all. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_instance_stats(
        &self,
        Parameters(req): Parameters<GetInstanceStatsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = match &req.inst_id {
            Some(id) => format!("/api/v1/inst/stats?inst_id={}", encode_query_value(id)),
            None => "/api/v1/inst/stats".to_string(),
        };
        backend_to_result(self.backend.get(&path).await, "rsiot_get_instance_stats")
    }

    // ---- lua 闭环（save_script → reload 生效）----

    /// `rsiot_reload_lua_instance`：重载 lua 实例。映射 `POST /api/v1/lua/reload?inst_id=`。
    ///
    /// 仅 `app_code=="luaClient"` 实例生效（非 lua → 400，不存在 → 404）。
    /// 对**运行中**实例做 stop+start 使新脚本生效——这是 save_script 后正确的生效路径。
    #[tool(
        description = "Reload a luaClient instance (stop+start, applies new scripts without full process restart). Only works for app_code=='luaClient' instances. Requires approval."
    )]
    async fn rsiot_reload_lua_instance(
        &self,
        Parameters(req): Parameters<ReloadLuaRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        // reload 走 query 参数（routes_lua.rs:41 Query<InstQuery>），非 body。
        let path = format!(
            "/api/v1/lua/reload?inst_id={}",
            encode_query_value(&req.inst_id)
        );
        backend_to_result(
            self.backend.post(&path, &serde_json::Value::Null).await,
            "rsiot_reload_lua_instance",
        )
    }

    /// `rsiot_list_lua_scripts`：列脚本目录。映射 `GET /api/v1/lua/scripts`。
    #[tool(
        description = "List script directories under scripts/ that have a main.lua. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_lua_scripts(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/lua/scripts").await,
            "rsiot_list_lua_scripts",
        )
    }

    // ---- 实例/设备 CRUD（CriticalWrite：受 RiskPolicy 总开关管制，默认拦截）----

    /// `rsiot_get_instance_config`：读实例完整配置。映射 `GET /api/v1/inst/get?inst_id=`。
    ///
    /// 返回经 `redact_inst` 脱敏：`app_config.password` 的字面值被遮蔽为 `***`；
    /// `secret:<ref>` 引用保持引用形态（不是明文凭据）。
    #[tool(
        description = "Read one instance config by inst_id (literal app_config.password is masked as ***; secret:<ref> stays a reference). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_instance_config(
        &self,
        Parameters(req): Parameters<GetInstanceConfigRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/inst/get?inst_id={}",
            encode_query_value(&req.inst_id)
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_instance_config")
    }

    /// `rsiot_set_instance`：建/改实例配置。映射 `POST /api/v1/inst/set`。
    ///
    /// **CriticalWrite**：建采集实例的写入口，错配可致采集失败。默认被 risk 策略拦截
    /// （审批放行（RSIOT_MCP_DENY_CRITICAL_WRITES=1 可硬拦））。External 实例返回一次性 plugin_token。
    #[tool(
        description = "Create/update an instance config (full InstConfig JSON). HIGH RISK: CRITICAL WRITE — approval-gated (serve Ask); set RSIOT_MCP_DENY_CRITICAL_WRITES=1 to hard-block. For External host_kind, returns a one-time plugin_token.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_set_instance(
        &self,
        Parameters(req): Parameters<SetInstanceRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "inst_id": req.inst_id, "object": req.object });
        backend_to_result(
            self.backend.post("/api/v1/inst/set", &body).await,
            "rsiot_set_instance",
        )
    }

    /// `rsiot_delete_instance`：删实例。映射 `POST /api/v1/inst/delete`。
    ///
    /// **CriticalWrite**：连带清 ext_token + luakv。默认被 risk 策略拦截。
    #[tool(
        description = "Delete an instance and its External token + lua kv state. HIGH RISK: CRITICAL WRITE — approval-gated (serve Ask); set RSIOT_MCP_DENY_CRITICAL_WRITES=1 to hard-block.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_delete_instance(
        &self,
        Parameters(req): Parameters<DeleteInstanceRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "inst_id": req.inst_id });
        backend_to_result(
            self.backend.post("/api/v1/inst/delete", &body).await,
            "rsiot_delete_instance",
        )
    }

    /// `rsiot_set_device`：绑定设备到实例。映射 `POST /api/v1/device/set`。
    ///
    /// **CriticalWrite**：绑定写入口——dev_id 须已在 devreg（不在 → 400，指引先
    /// devreg/set 或跑迁移）；实例不存在 → 404。默认放行给 serve 审批
    /// （`RSIOT_MCP_DENY_CRITICAL_WRITES=1` 硬拦）。
    #[tool(
        description = "Bind a device to an instance: dev_id must already exist in devreg (400 otherwise); object is bind params JSON (e.g. {\"slave_id\": 2}), NOT a DeviceSpec — the point table derives from the device's model. HIGH RISK: CRITICAL WRITE — approval-gated (serve Ask); set RSIOT_MCP_DENY_CRITICAL_WRITES=1 to hard-block.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_set_device(
        &self,
        Parameters(req): Parameters<SetDeviceRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "inst_id": req.inst_id, "dev_id": req.dev_id, "object": req.object });
        backend_to_result(
            self.backend.post("/api/v1/device/set", &body).await,
            "rsiot_set_device",
        )
    }

    /// `rsiot_delete_device`：从实例解绑设备。映射 `POST /api/v1/device/delete`。
    ///
    /// **CriticalWrite**：默认被 risk 策略拦截。
    #[tool(
        description = "Unbind a device from an instance (devreg entry and model are kept — device is a global entity). HIGH RISK: CRITICAL WRITE — approval-gated (serve Ask); set RSIOT_MCP_DENY_CRITICAL_WRITES=1 to hard-block.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_delete_device(
        &self,
        Parameters(req): Parameters<DeleteDeviceRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({ "inst_id": req.inst_id, "dev_id": req.dev_id });
        backend_to_result(
            self.backend.post("/api/v1/device/delete", &body).await,
            "rsiot_delete_device",
        )
    }

    // ---- 配套只读（set_instance 前查合法 app_code；MQTT topic 根 hwid）----

    /// `rsiot_list_plugins`：列注册表合法插件名。映射 `GET /api/v1/plugins`。
    ///
    /// `set_instance` 的 `app_code` 必须在此列表中，否则 rs-iot 校验失败。
    #[tool(
        description = "List registered source and sink plugin names (valid app_code values for rsiot_set_instance). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_plugins(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/plugins").await,
            "rsiot_list_plugins",
        )
    }

    /// `rsiot_get_sysinfo`：网关硬件 ID + 版本。映射 `GET /api/v1/sysinfo`。
    #[tool(
        description = "Get gateway hardware id (hwid, MQTT topic root) and version. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_sysinfo(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/sysinfo").await,
            "rsiot_get_sysinfo",
        )
    }

    // ---- 模型注册表读视图（M-2/M-4：devmodels + effective tags，只读）----

    /// `rsiot_list_devmodels`：列设备模型。映射 `GET /api/v1/devmodels`。
    ///
    /// 返回 `{model_id: DeviceModel}` 全量 map（semantic/provenance/comm_profiles/
    /// business_fields 与 `extra` 扩展槽原样透传）；
    /// 传 `model_id` 只回该模型（单键，未命中为空对象）。模型是多设备共享模板
    /// （create-only），本工具是模型注册表的只读入口——绑定设备/建实例前查模板。
    #[tool(
        description = "List device models from the model registry: {model_id: DeviceModel} map (semantic/provenance/comm_profiles/business_fields and extra extension fields passed through as-is). Pass model_id to return only that model. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_devmodels(
        &self,
        Parameters(req): Parameters<ListDevmodelsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = match &req.model_id {
            Some(id) => format!("/api/v1/devmodels?model_id={}", encode_query_value(id)),
            None => "/api/v1/devmodels".to_string(),
        };
        backend_to_result(self.backend.get(&path).await, "rsiot_list_devmodels")
    }

    /// `rsiot_list_effective_tags`：列 effective 标签视图。映射 `GET /api/v1/tags`。
    ///
    /// 返回 `{tag_key: {…effective props, _source: "model"|"override"}}`——模型模板
    /// 默认 ∪ 设备覆盖三态合并现算（M-4 tags 表退役，读写全走模型注册表）。
    /// `history=true` 只列归档白名单内的标签（按 effective 值过滤）。
    #[tool(
        description = "List effective tag metadata view: {tag_key: {props..., _source: \"model\"|\"override\"}} — model template defaults merged with per-device overrides. Pass dev_id to filter one device; history=true to list only archive-whitelisted tags. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_effective_tags(
        &self,
        Parameters(req): Parameters<ListEffectiveTagsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        // 拼 query：只拼非空参数（口径同 get_recent_logs）；dev_id 经 percent-encode 防注入。
        let mut qs: Vec<String> = Vec::new();
        if let Some(d) = &req.dev_id {
            qs.push(format!("dev_id={}", encode_query_value(d)));
        }
        if let Some(h) = req.history {
            qs.push(format!("history={h}"));
        }
        let path = if qs.is_empty() {
            "/api/v1/tags".to_string()
        } else {
            format!("/api/v1/tags?{}", qs.join("&"))
        };
        backend_to_result(self.backend.get(&path).await, "rsiot_list_effective_tags")
    }
}

#[tool_handler(router = self.tool_router)]
impl rmcp::ServerHandler for RsiotMcpServer {
    /// 手写 call_tool：risk 拦截 + 透传。
    ///
    /// `#[tool_handler]` 宏检测到 `call_tool` 已手写即跳过生成（rmcp tool_handler.rs:44
    /// `has_method` 检测），`list_tools`/`get_tool`/`get_info` 仍由宏生成。
    /// CriticalWrite 被策略拦时返 error CallToolResult（agent 看可读文本，非协议 Err）。
    ///
    /// **注意**：risk 闸门只在 call_tool 这一层——工具方法与 `tool_router()` 当前均为
    /// 私有，无现实绕过路径；若未来 library 化公开这些入口，须把 risk 闸门一并前置，
    /// 否则绕过陷阱（审查 Minor）。
    /// rmcp 3 起 `call_tool` 返回 `CallToolResponse` 枚举（Complete/InputRequired/
    /// Task，MRTR 中间结果）；本服务器全部工具是请求-响应语义，两条出口都经
    /// `From<CallToolResult>` 包成 `Complete`。
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        let name = request.name.as_ref();
        if let Some(blocked) = self.risk_policy.check(name) {
            return Ok(blocked.into());
        }
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        self.tool_router.call(tcc).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::test_support::{text_of, ErrBackend, FakeBackend};
    use serde_json::{json, Value};

    // ---- encode_query_value（输入边界防护，规则5）----

    #[test]
    fn encode_keeps_unreserved_as_is() {
        // RFC 3986 unreserved 原样。
        assert_eq!(encode_query_value("devA_1-2.~"), "devA_1-2.~");
    }

    #[test]
    fn encode_escapes_special_chars() {
        // 空格 → %20，& → %26，= → %3D，+ → %2B，# → %23。
        assert_eq!(encode_query_value("a b"), "a%20b");
        assert_eq!(encode_query_value("a&b=c"), "a%26b%3Dc");
        assert_eq!(encode_query_value("a+b"), "a%2Bb");
        assert_eq!(encode_query_value("a#b"), "a%23b");
    }

    #[test]
    fn encode_escapes_non_ascii() {
        // 中文每字节 %XX（UTF-8 三字节）。
        assert_eq!(encode_query_value("设备"), "%E8%AE%BE%E5%A4%87");
    }

    /// 注入防护：dev_id 含 `&cmd=write` 不能注入额外 query 参数。
    #[tokio::test]
    async fn read_tags_dev_id_with_ampersand_does_not_inject_param() {
        let backend = Arc::new(FakeBackend::new(json!({"v1": 1})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_read_tags(Parameters(ReadTagsRequest {
                dev_id: Some("devA&cmd=write".into()),
            }))
            .await
            .unwrap();
        let path = &backend.recorded_paths()[0];
        // 验证意图（规则7）：& 被 encode 成 %26，不会拆出第二个 query 参数。
        assert!(
            path.contains("dev_id=devA%26cmd%3Dwrite"),
            "ampersand/equals must be encoded, not injected; got {path}"
        );
        assert!(
            !path.contains("&cmd=write"),
            "raw injection must not survive; got {path}"
        );
    }

    // ---- list_devices（薄翻译层：后端 /api/v1/devices 为 devreg 派生权威聚合）----

    #[tokio::test]
    async fn list_devices_hits_devices_endpoint() {
        let backend = Arc::new(FakeBackend::new(json!({"devA": {"value": "devA"}})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        let result = server
            .rsiot_list_devices(Parameters(ListDevicesRequest { dev_id: None }))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true));
        assert!(text_of(&result).contains("devA"));
        // 验证意图：MCP 是薄翻译层——数据源是后端 /api/v1/devices
        // （后端 devreg 派生权威聚合，单一数据源在主 crate，MCP 不复制业务逻辑）。
        assert_eq!(backend.recorded_paths()[0], "/api/v1/devices");
    }

    #[tokio::test]
    async fn list_devices_with_dev_id_hits_device_get() {
        let backend = Arc::new(FakeBackend::new(json!({"dev_id": "devA"})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_list_devices(Parameters(ListDevicesRequest {
                dev_id: Some("devA".into()),
            }))
            .await
            .unwrap();
        let paths = backend.recorded_paths();
        assert!(
            paths
                .iter()
                .any(|p| p.contains("/api/v1/device/get?dev_id=devA")),
            "dev_id filter should hit device/get; got {paths:?}"
        );
    }

    // ---- read_tags ----

    #[tokio::test]
    async fn read_tags_all_devices_hits_rtdatas_no_query() {
        let backend = Arc::new(FakeBackend::new(json!({"devA": {"v1": 1}})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        let result = server
            .rsiot_read_tags(Parameters(ReadTagsRequest { dev_id: None }))
            .await
            .unwrap();
        assert!(text_of(&result).contains("devA"));
        // 验证意图：无 dev_id 时不带 query（避免尾随 ?）。
        assert_eq!(
            backend.recorded_paths()[0],
            "/api/v1/rtdatas",
            "no trailing ? when no params"
        );
    }

    #[tokio::test]
    async fn read_tags_with_dev_id_appends_query() {
        let backend = Arc::new(FakeBackend::new(json!({"v1": 1})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_read_tags(Parameters(ReadTagsRequest {
                dev_id: Some("devB".into()),
            }))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/rtdatas?dev_id=devB");
    }

    // ---- get_status / list_instances（无参工具）----

    #[tokio::test]
    async fn get_status_hits_sysstatus() {
        let backend = Arc::new(FakeBackend::new(json!({"status": "ok"})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        let result = server
            .rsiot_get_status(Parameters(NoParams {}))
            .await
            .unwrap();
        assert!(text_of(&result).contains("ok"));
        assert_eq!(backend.recorded_paths()[0], "/api/v1/sysstatus");
    }

    #[tokio::test]
    async fn list_instances_hits_inst_roster() {
        let backend = Arc::new(FakeBackend::new(json!([{"inst_id": "i1"}])));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_list_instances(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/inst/roster");
    }

    // ---- get_recent_logs（query 拼接逻辑）----

    #[tokio::test]
    async fn recent_logs_no_params_hits_bare_path() {
        let backend = Arc::new(FakeBackend::new(json!([])));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_get_recent_logs(Parameters(GetRecentLogsRequest {
                level: None,
                target: None,
                limit: None,
            }))
            .await
            .unwrap();
        assert_eq!(
            backend.recorded_paths()[0],
            "/api/v1/logs/recent",
            "no params = no query string"
        );
    }

    #[tokio::test]
    async fn recent_logs_assembles_query_with_amp_separators() {
        let backend = Arc::new(FakeBackend::new(json!([])));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_get_recent_logs(Parameters(GetRecentLogsRequest {
                level: Some("warn".into()),
                target: Some("io_trace".into()),
                limit: Some(50),
            }))
            .await
            .unwrap();
        let path = &backend.recorded_paths()[0];
        // 验证意图：三参数都拼上，& 分隔，无尾随 &。
        assert!(path.starts_with("/api/v1/logs/recent?"), "got {path}");
        assert!(path.contains("level=warn"), "got {path}");
        assert!(path.contains("target=io_trace"), "got {path}");
        assert!(path.contains("limit=50"), "got {path}");
        assert!(!path.contains("&&"), "no double ampersand; got {path}");
    }

    // ---- send_device_command（写工具，body 拼接 + data 嵌套保留）----

    #[tokio::test]
    async fn send_command_posts_correct_body() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_send_device_command(Parameters(SendCommandRequest {
                instance: "inst1".into(),
                devid: "devA".into(),
                cmd: "write".into(),
                data: r#"{"address":"holding:0:f32:ABCD","value":12.5}"#.into(),
            }))
            .await
            .unwrap();
        let posts = backend.recorded_posts();
        assert_eq!(posts.len(), 1);
        let (path, body) = &posts[0];
        assert_eq!(path, "/api/v1/command/send");
        // 验证意图（规则7）：data 是 JSON 文本字符串（对标 rs-iot CommandReq.data），
        // 不被二次反序列化——agent 传啥原样透传，插件层自解。
        assert_eq!(body["instance"], "inst1");
        assert_eq!(body["devid"], "devA");
        assert_eq!(body["cmd"], "write");
        assert_eq!(
            body["data"], r#"{"address":"holding:0:f32:ABCD","value":12.5}"#,
            "data must stay as JSON text string, not parsed object"
        );
    }

    // ---- start/stop_instance（写工具，inst_id body）----

    #[tokio::test]
    async fn start_instance_posts_inst_id() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_start_instance(Parameters(InstanceRequest {
                inst_id: "i9".into(),
            }))
            .await
            .unwrap();
        let (path, body) = &backend.recorded_posts()[0];
        assert_eq!(path, "/api/v1/startinst");
        assert_eq!(body["inst_id"], "i9");
    }

    #[tokio::test]
    async fn stop_instance_posts_inst_id() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_stop_instance(Parameters(InstanceRequest {
                inst_id: "i9".into(),
            }))
            .await
            .unwrap();
        let (path, body) = &backend.recorded_posts()[0];
        assert_eq!(path, "/api/v1/stopinst");
        assert_eq!(body["inst_id"], "i9");
    }

    // ---- save_lua_script / get_config ----

    #[tokio::test]
    async fn save_script_posts_name_and_content() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_save_lua_script(Parameters(SaveScriptRequest {
                name: "devA".into(),
                content: "function collect() end".into(),
                kind: None,
            }))
            .await
            .unwrap();
        let (path, body) = &backend.recorded_posts()[0];
        assert_eq!(path, "/api/v1/lua/script/save");
        assert_eq!(body["name"], "devA");
        assert_eq!(body["content"], "function collect() end");
    }

    /// 阶段 A 审查修复（Q13 管理面一致）：kind=lib 时透传共享库资产类型，
    /// AI 可写 `_lib/` 共享库（原先 MCP 侧缺失，库只可经 REST 写）。
    #[tokio::test]
    async fn save_script_kind_lib_passes_through() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_save_lua_script(Parameters(SaveScriptRequest {
                name: "viccom/hex.lua".into(),
                content: "return {}".into(),
                kind: Some("lib".into()),
            }))
            .await
            .unwrap();
        let (_, body) = &backend.recorded_posts()[0];
        assert_eq!(body["kind"], "lib");
        assert_eq!(body["name"], "viccom/hex.lua");
    }

    #[tokio::test]
    async fn get_config_hits_config_endpoint() {
        let backend = Arc::new(FakeBackend::new(json!({"jwt_secret": "***"})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        let result = server
            .rsiot_get_config(Parameters(NoParams {}))
            .await
            .unwrap();
        assert!(text_of(&result).contains("***"));
        assert_eq!(backend.recorded_paths()[0], "/api/v1/config");
    }

    // ---- 新增 13 工具（path/body 拼对 + risk 拦截）----

    #[tokio::test]
    async fn start_packet_trace_posts_body_with_default_duration() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_start_packet_trace(Parameters(StartPacketTraceRequest {
                inst_id: "i1".into(),
                duration_secs: None,
            }))
            .await
            .unwrap();
        let (path, body) = &backend.recorded_posts()[0];
        assert_eq!(path, "/api/v1/inst/trace");
        assert_eq!(body["inst_id"], "i1");
        assert_eq!(body["duration_secs"], 60, "default duration is 60");
    }

    #[tokio::test]
    async fn start_packet_trace_posts_explicit_duration() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_start_packet_trace(Parameters(StartPacketTraceRequest {
                inst_id: "i1".into(),
                duration_secs: Some(120),
            }))
            .await
            .unwrap();
        let (_, body) = &backend.recorded_posts()[0];
        assert_eq!(body["duration_secs"], 120);
    }

    #[tokio::test]
    async fn list_packet_trace_hits_get() {
        let backend = Arc::new(FakeBackend::new(json!({"active": []})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_list_packet_trace(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/inst/trace");
    }

    #[tokio::test]
    async fn stop_packet_trace_hits_delete_with_query() {
        let backend = Arc::new(FakeBackend::new(json!({"status": "ok"})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_stop_packet_trace(Parameters(StopPacketTraceRequest {
                inst_id: "i1&x=y".into(),
            }))
            .await
            .unwrap();
        // 验证意图：DELETE 方法 + query 参数经 encode（& 不被当分隔符）。
        assert_eq!(
            backend.recorded_deletes()[0],
            "/api/v1/inst/trace?inst_id=i1%26x%3Dy"
        );
    }

    #[tokio::test]
    async fn get_instance_stats_no_param_hits_bare() {
        let backend = Arc::new(FakeBackend::new(json!([])));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_get_instance_stats(Parameters(GetInstanceStatsRequest { inst_id: None }))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/inst/stats");
    }

    #[tokio::test]
    async fn get_instance_stats_with_inst_id_appends_query() {
        let backend = Arc::new(FakeBackend::new(json!({"state": "Running"})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_get_instance_stats(Parameters(GetInstanceStatsRequest {
                inst_id: Some("i1".into()),
            }))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/inst/stats?inst_id=i1");
    }

    #[tokio::test]
    async fn reload_lua_posts_with_query_not_body() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_reload_lua_instance(Parameters(ReloadLuaRequest {
                inst_id: "i1".into(),
            }))
            .await
            .unwrap();
        // 验证意图：reload 走 query 参数（对标 routes_lua Query<InstQuery>），body 是 Null。
        let posts = backend.recorded_posts();
        assert_eq!(posts[0].0, "/api/v1/lua/reload?inst_id=i1");
        assert_eq!(posts[0].1, serde_json::Value::Null);
    }

    #[tokio::test]
    async fn list_lua_scripts_hits_get() {
        let backend = Arc::new(FakeBackend::new(json!({"scripts": ["devA"]})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_list_lua_scripts(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/lua/scripts");
    }

    #[tokio::test]
    async fn get_instance_config_hits_get() {
        let backend = Arc::new(FakeBackend::new(json!({"i1": {"app_code": "dataSim"}})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_get_instance_config(Parameters(GetInstanceConfigRequest {
                inst_id: "i1".into(),
            }))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/inst/get?inst_id=i1");
    }

    #[tokio::test]
    async fn set_instance_posts_inst_id_and_object() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_set_instance(Parameters(SetInstanceRequest {
                inst_id: "i1".into(),
                object: json!({"app_code": "dataSim", "app_type": "south"}),
            }))
            .await
            .unwrap();
        let (path, body) = &backend.recorded_posts()[0];
        assert_eq!(path, "/api/v1/inst/set");
        assert_eq!(body["inst_id"], "i1");
        // object 原样透传（rs-iot 侧反序列化校验，MCP 不二次解析）。
        assert_eq!(body["object"]["app_code"], "dataSim");
    }

    #[tokio::test]
    async fn delete_instance_posts_body() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_delete_instance(Parameters(DeleteInstanceRequest {
                inst_id: "i1".into(),
            }))
            .await
            .unwrap();
        let (path, body) = &backend.recorded_posts()[0];
        // 验证意图：rs-iot 的 inst/delete 走 POST+body（非 HTTP DELETE）。
        assert_eq!(path, "/api/v1/inst/delete");
        assert_eq!(body["inst_id"], "i1");
    }

    #[tokio::test]
    async fn set_device_posts_inst_dev_and_object() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_set_device(Parameters(SetDeviceRequest {
                inst_id: "mb-1".into(),
                dev_id: "devA".into(),
                object: json!({"slave_id": 2}),
            }))
            .await
            .unwrap();
        let (path, body) = &backend.recorded_posts()[0];
        assert_eq!(path, "/api/v1/device/set");
        // 验证意图：绑定写必须携带 inst_id + dev_id（dev_id 须已在 devreg，
        // object 是 bind 参数——非 DeviceSpec，透传由 rs-iot 校验）。
        assert_eq!(body["inst_id"], "mb-1");
        assert_eq!(body["dev_id"], "devA");
        assert_eq!(body["object"]["slave_id"], 2);
    }

    #[tokio::test]
    async fn delete_device_posts_body() {
        let backend = Arc::new(FakeBackend::new(json!(null)));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_delete_device(Parameters(DeleteDeviceRequest {
                inst_id: "mb-1".into(),
                dev_id: "devA".into(),
            }))
            .await
            .unwrap();
        let (path, body) = &backend.recorded_posts()[0];
        assert_eq!(path, "/api/v1/device/delete");
        assert_eq!(body["inst_id"], "mb-1");
        assert_eq!(body["dev_id"], "devA");
    }

    #[tokio::test]
    async fn list_plugins_hits_get() {
        let backend = Arc::new(FakeBackend::new(json!({"sources": ["dataSim"]})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_list_plugins(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/plugins");
    }

    #[tokio::test]
    async fn get_sysinfo_hits_get() {
        let backend = Arc::new(FakeBackend::new(json!({"hwid": "eiot123"})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_get_sysinfo(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(backend.recorded_paths()[0], "/api/v1/sysinfo");
    }

    // ---- 模型注册表读视图（devmodels + effective tags，path 翻译）----

    #[tokio::test]
    async fn list_devmodels_translates_model_id_query() {
        let backend = Arc::new(FakeBackend::new(
            json!({"mdlA": {"model_id": "mdlA", "tags": []}}),
        ));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        let result = server
            .rsiot_list_devmodels(Parameters(ListDevmodelsRequest { model_id: None }))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true));
        assert!(text_of(&result).contains("mdlA"));
        assert_eq!(backend.recorded_paths()[0], "/api/v1/devmodels");
        // 验证意图：model_id 过滤走 query 参数（对标 routes_model::ListQuery）。
        server
            .rsiot_list_devmodels(Parameters(ListDevmodelsRequest {
                model_id: Some("mdlA".into()),
            }))
            .await
            .unwrap();
        assert_eq!(
            backend.recorded_paths()[1],
            "/api/v1/devmodels?model_id=mdlA"
        );
    }

    /// P3 T3.2：平台模型字段必须原样透出给 agent（薄翻译层不裁剪）。
    #[tokio::test]
    async fn list_devmodels_passes_through_platform_metadata() {
        let backend = Arc::new(FakeBackend::new(json!({
            "acme-dtz341@1": {
                "model_id": "acme-dtz341@1",
                "tags": [{
                    "name": "ua",
                    "data_type": "f32",
                    "semantic": "meter.voltage_a"
                }],
                "provenance": {
                    "source": "platform",
                    "source_id": "acme-dtz341",
                    "source_version": "2024 年款",
                    "source_revision": 1,
                    "projection": "rs-iot-edge@3",
                    "synced_at": 1798017112,
                    "content_hash": "sha256:c66e8c0315c8a6360cef0bf7f1041c6980722a395d72e7dcc7a769418a2758db",
                    "source_url": "https://platform.example/api/v1/models/acme-dtz341"
                },
                "comm_profiles": [{"profile_id": "mb-tcp", "protocol": "modbus-tcp"}],
                "business_fields": [{"field_id": "tariff", "value": "industrial"}],
                "x_asset_category": "动力配电"
            }
        })));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        let result = server
            .rsiot_list_devmodels(Parameters(ListDevmodelsRequest {
                model_id: Some("acme-dtz341@1".into()),
            }))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true));
        let body: Value = serde_json::from_str(text_of(&result)).expect("tool JSON text");
        let model = &body["acme-dtz341@1"];
        assert_eq!(model["tags"][0]["semantic"], "meter.voltage_a");
        assert_eq!(model["provenance"]["source_id"], "acme-dtz341");
        assert_eq!(model["provenance"]["source_revision"], 1);
        assert_eq!(model["provenance"]["projection"], "rs-iot-edge@3");
        assert_eq!(
            model["provenance"]["source_url"],
            "https://platform.example/api/v1/models/acme-dtz341"
        );
        assert_eq!(model["comm_profiles"][0]["profile_id"], "mb-tcp");
        assert_eq!(model["business_fields"][0]["field_id"], "tariff");
        assert_eq!(model["x_asset_category"], "动力配电");
        assert_eq!(
            backend.recorded_paths()[0],
            "/api/v1/devmodels?model_id=acme-dtz341%401"
        );
    }

    #[tokio::test]
    async fn list_effective_tags_translates_dev_id_and_history_query() {
        let backend = Arc::new(FakeBackend::new(
            json!({"devA.temp": {"history": true, "_source": "model"}}),
        ));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        let result = server
            .rsiot_list_effective_tags(Parameters(ListEffectiveTagsRequest {
                dev_id: None,
                history: None,
            }))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true));
        assert!(text_of(&result).contains("_source"));
        // 无参不带 query（避免尾随 ?）。
        assert_eq!(backend.recorded_paths()[0], "/api/v1/tags");
        // 验证意图：dev_id/history 都走 query，& 分隔，bool 原样 true/false
        // （对标 routes_tag::ListQuery 的 history=bool 过滤）。
        server
            .rsiot_list_effective_tags(Parameters(ListEffectiveTagsRequest {
                dev_id: Some("devA".into()),
                history: Some(true),
            }))
            .await
            .unwrap();
        assert_eq!(
            backend.recorded_paths()[1],
            "/api/v1/tags?dev_id=devA&history=true"
        );
    }

    // ---- 日志/报文（远程 Agent 诊断面）----

    #[tokio::test]
    async fn log_file_tail_builds_query() {
        let backend = Arc::new(FakeBackend::new(json!({"lines": []})));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_get_log_file_tail(Parameters(GetLogFileTailRequest {
                lines: Some(50),
                date: Some("2026-12-27".into()),
            }))
            .await
            .unwrap();
        assert_eq!(
            backend.recorded_paths().last().unwrap().as_str(),
            "/api/v1/logs/file?lines=50&date=2026-12-27"
        );
    }

    #[tokio::test]
    async fn packet_trace_logs_target_io_trace() {
        let backend = Arc::new(FakeBackend::new(json!([])));
        let server = RsiotMcpServer::new(
            backend.clone() as Arc<dyn RsiotBackend>,
            RiskPolicy::default(),
        );
        server
            .rsiot_get_packet_trace_logs(Parameters(GetPacketTraceLogsRequest { limit: Some(50) }))
            .await
            .unwrap();
        assert_eq!(
            backend.recorded_paths().last().unwrap().as_str(),
            "/api/v1/logs/recent?target=io_trace&limit=50"
        );
    }

    // ---- risk 硬闸（RiskPolicy::check 纯函数路径）----

    #[test]
    fn check_passes_criticalwrite_by_default() {
        let policy = RiskPolicy::new();
        // 验证意图：默认放行 CriticalWrite 到 serve 审批层（审批是用户可见的决策
        // 机制；MCP 层硬闸默认拦会误伤——AI 建实例被拦在审批之前，用户无决策入口）。
        for name in [
            "rsiot_set_instance",
            "rsiot_delete_instance",
            "rsiot_set_device",
            "rsiot_delete_device",
        ] {
            assert!(
                policy.check(name).is_none(),
                "{name} must pass by default (serve approval gates it)"
            );
        }
        assert!(policy.check("rsiot_send_device_command").is_none());
        assert!(policy.check("rsiot_read_tags").is_none());
    }

    #[test]
    fn check_blocks_criticalwrite_when_deny_set() {
        let policy = RiskPolicy {
            deny_critical_writes: true,
        };
        // 验证意图：RSIOT_MCP_DENY_CRITICAL_WRITES=1 时 4 个 CriticalWrite 硬拦
        // （生产双保险），Write/ReadOnly 仍放行。
        for name in [
            "rsiot_set_instance",
            "rsiot_delete_instance",
            "rsiot_set_device",
            "rsiot_delete_device",
        ] {
            let blocked = policy.check(name);
            assert!(blocked.is_some(), "{name} must be blocked when deny set");
            assert!(
                blocked.unwrap().is_error == Some(true),
                "{name} block must be error result"
            );
        }
        assert!(policy.check("rsiot_send_device_command").is_none());
        assert!(policy.check("rsiot_read_tags").is_none());
    }

    #[test]
    fn tool_risk_table_maps_all_tools() {
        use ToolRisk::*;
        assert_eq!(tool_risk("rsiot_read_tags"), ReadOnly);
        assert_eq!(tool_risk("rsiot_get_sysinfo"), ReadOnly);
        assert_eq!(tool_risk("rsiot_start_packet_trace"), Write);
        assert_eq!(tool_risk("rsiot_send_device_command"), Write);
        assert_eq!(tool_risk("rsiot_set_instance"), CriticalWrite);
        assert_eq!(tool_risk("rsiot_delete_device"), CriticalWrite);
        assert_eq!(tool_risk("rsiot_batch_history"), ReadOnly);
        assert_eq!(tool_risk("rsiot_get_history_stats"), ReadOnly);
        assert_eq!(tool_risk("rsiot_pull_devmodels"), CriticalWrite);
        assert_eq!(tool_risk("rsiot_import_lua_packages"), CriticalWrite);
        assert_eq!(tool_risk("rsiot_rollback_lua_script"), Write);
        // 未知名字 fail-closed 按最严（新增工具漏登记时被拦，而非静默放行）。
        assert_eq!(tool_risk("rsiot_unknown_tool"), CriticalWrite);
    }

    /// 完整性测试：risk 表无重复、命名规范、计数与家族覆盖。
    ///
    /// 与 protocol.rs 的 `handshake_lists_all_tools`（list_tools == 本表）互补：
    /// 那边锁"注册/表一致"，这边锁"表本身无重复、计数不漂移、家族不漏登记"。
    #[test]
    fn all_tools_registered_in_risk_table() {
        use std::collections::HashSet;
        use ToolRisk::*;
        let mut seen = HashSet::new();
        for (name, _) in TOOL_RISKS {
            assert!(name.starts_with("rsiot_"), "{name} must start with rsiot_");
            assert!(seen.insert(*name), "duplicate tool in TOOL_RISKS: {name}");
        }
        assert_eq!(
            TOOL_RISKS.len(),
            92,
            "tool count changed; update tests/mcp_protocol.rs expectations"
        );
        for name in [
            "rsiot_list_alarms",
            "rsiot_query_history",
            "rsiot_list_devreg",
            "rsiot_export_devmodel",
            "rsiot_get_lua_capabilities",
            "rsiot_list_hmi_docs",
        ] {
            assert_eq!(tool_risk(name), ReadOnly, "{name} must be ReadOnly");
        }
        for name in ["rsiot_ack_alarms", "rsiot_set_tag", "rsiot_put_hmi_doc"] {
            assert_eq!(tool_risk(name), Write, "{name} must be Write");
        }
        for name in [
            "rsiot_purge",
            "rsiot_set_devmodel",
            "rsiot_sync_lua_packages",
            "rsiot_delete_hmi_doc",
        ] {
            assert_eq!(
                tool_risk(name),
                CriticalWrite,
                "{name} must be CriticalWrite"
            );
        }
        assert_eq!(tool_risk("rsiot_unknown_tool"), CriticalWrite);
    }

    // ---- 错误路径（所有工具共用 backend_to_result）----

    #[tokio::test]
    async fn any_tool_returns_error_when_backend_unreachable() {
        // 用 read_tags 代表——所有工具走同一 backend_to_result，错误路径一致。
        let server = RsiotMcpServer::new(Arc::new(ErrBackend), RiskPolicy::default());
        let result = server
            .rsiot_read_tags(Parameters(ReadTagsRequest { dev_id: None }))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true), "should be error result");
        assert!(text_of(&result).contains("rsiot_read_tags failed"));
    }
}
