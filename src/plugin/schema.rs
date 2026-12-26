//! 插件 `app_config` 字段 schema（V2G-G5）：供前端表单化渲染与默认值对齐。
//!
//! 背景：此前前端 `pluginSchemas.ts` 镜像维护各插件字段与默认值（审计 C1 双侧
//! 同步债）。本模块把 schema 变为**后端下发**的单一事实源：`GET /api/v1/plugins`
//! 输出 `schemas`，前端优先用后端、取不到回落本地镜像（灰度期两套并存，
//! `schema_version` 不识别时前端回退 JSON 文本框）。
//!
//! **默认值引用各插件 config 常量**（不重写数值）——改默认值只需改 config 一处，
//! schema 自动跟随；[`crate::plugin::schema::tests`] 另有对拍锁防两处漂移。
//!
//! 覆盖范围：先登记前端已有镜像的 7 个插件（modbus/opcua/s7/dlt645/luaClient/
//! luaTransform/dataSim）；其余插件 `schemas` 无条目 → 前端回退 JSON 文本框
//! （与现状一致，非回归）。

use serde::Serialize;

/// 字段控件类型（与前端 `FieldType` 对齐）。`string[]` 逗号分隔输入、写入时拆数组。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    /// 文本框。
    String,
    /// 数字框。
    Number,
    /// 勾选。
    Bool,
    /// 下拉（`options` 枚举）。
    Select,
    /// 字符串数组（逗号分隔输入）。
    StringArray,
}

/// 默认值（静态可构造；序列化时转 JSON）。引用 config 常量，避免第三份真相。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub enum DefaultValue {
    /// 字符串。
    Str(&'static str),
    /// 无符号整数。
    U64(u64),
    /// 布尔。
    Bool(bool),
}

/// 单个 `app_config` 字段定义。
#[derive(Debug, Clone, Serialize)]
pub struct PluginField {
    /// JSON key（写入 `app_config` 的字段名）。
    pub key: &'static str,
    /// 显示标签（含单位）。
    pub label: &'static str,
    /// 控件类型。
    #[serde(rename = "type")]
    pub field_type: FieldType,
    /// `select` 可选值。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<&'static [&'static str]>,
    /// 默认值（与后端 parse 缺省对齐）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<DefaultValue>,
    /// 是否必填（仅提示，后端最终校验）。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// 帮助文本。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<&'static str>,
}

/// 单插件 schema。
#[derive(Debug, Clone, Serialize)]
pub struct PluginSchema {
    /// `app_code`。
    pub app_code: &'static str,
    /// 字段表（顺序即表单顺序）。
    pub fields: &'static [PluginField],
}

/// schema 形状版本（前端遇不识别版本回退 JSON 文本框）。
pub const SCHEMA_VERSION: u32 = 1;

/// 全部插件 schema（按 `app_code` 查）。
#[must_use]
pub fn schemas() -> &'static [PluginSchema] {
    SCHEMAS
}

/// 按 `app_code` 取 schema；未登记返回 `None`（前端回退）。
#[must_use]
pub fn schema_for(app_code: &str) -> Option<&'static PluginSchema> {
    SCHEMAS.iter().find(|s| s.app_code == app_code)
}

// ---------- 字段构造辅助（表驱动，减少样板） ----------

const fn field(
    key: &'static str,
    label: &'static str,
    field_type: FieldType,
    options: Option<&'static [&'static str]>,
    default: Option<DefaultValue>,
    required: bool,
    hint: Option<&'static str>,
) -> PluginField {
    PluginField {
        key,
        label,
        field_type,
        options,
        default,
        required,
        hint,
    }
}

const fn string(
    key: &'static str,
    label: &'static str,
    required: bool,
    hint: Option<&'static str>,
) -> PluginField {
    field(key, label, FieldType::String, None, None, required, hint)
}

const fn number(key: &'static str, label: &'static str, default: DefaultValue) -> PluginField {
    field(
        key,
        label,
        FieldType::Number,
        None,
        Some(default),
        false,
        None,
    )
}

#[cfg(any(
    feature = "modbus",
    feature = "opcua",
    feature = "s7",
    feature = "dlt645"
))]
const fn boolean(key: &'static str, label: &'static str, default: DefaultValue) -> PluginField {
    field(
        key,
        label,
        FieldType::Bool,
        None,
        Some(default),
        false,
        None,
    )
}

const fn select(
    key: &'static str,
    label: &'static str,
    options: &'static [&'static str],
    default: Option<DefaultValue>,
    required: bool,
    hint: Option<&'static str>,
) -> PluginField {
    field(
        key,
        label,
        FieldType::Select,
        Some(options),
        default,
        required,
        hint,
    )
}

const fn string_array(
    key: &'static str,
    label: &'static str,
    hint: Option<&'static str>,
) -> PluginField {
    field(key, label, FieldType::StringArray, None, None, false, hint)
}

#[cfg(feature = "dlt645")]
use crate::plugin::builtin::dlt645_client as dlt645;
#[cfg(feature = "modbus")]
use crate::plugin::builtin::modbus_client::config as modbus;
#[cfg(feature = "opcua")]
use crate::plugin::builtin::opcua_client as opcua;
#[cfg(feature = "s7")]
use crate::plugin::builtin::s7_client as s7;
#[cfg(feature = "lua")]
use crate::plugin::lua_core::budget as lua_budget;
#[cfg(feature = "lua")]
use crate::plugin::lua_core::config as lua;

// 各插件字段表：默认值引用 config 常量（单一事实源）。
/// 各插件字段表：默认值引用 config 常量（单一事实源）。
///
/// **按 feature 门控**：未编入的插件不进 schema（与 `registry::source_names()`
/// 的可见性一致——前端只对已编入插件有表单；未编入的 app_code 本就不能建实例）。
static SCHEMAS: &[PluginSchema] = &[
    #[cfg(feature = "modbus")]
    PluginSchema {
        app_code: "modbusClient",
        fields: &[
            select("kind", "传输类型", &["tcp", "rtu_serial", "rtu_tcp", "rtu_udp"], Some(DefaultValue::Str(modbus::DEFAULT_KIND)), true, None),
            string("endpoint", "TCP 端点", false, Some("host:port（tcp/rtu_tcp/rtu_udp 用）")),
            string("serial_port", "串口", false, Some("如 COM3 / /dev/ttyUSB0（rtu_serial 用）")),
            number("baud_rate", "波特率", DefaultValue::U64(modbus::DEFAULT_BAUD_RATE)),
            number("data_bits", "数据位", DefaultValue::U64(modbus::DEFAULT_DATA_BITS)),
            select("parity", "校验", &["none", "even", "odd", "mark", "space"], Some(DefaultValue::Str("none")), false, None),
            number("stop_bits", "停止位", DefaultValue::U64(modbus::DEFAULT_STOP_BITS)),
            select("flow_control", "流控", &["none", "software", "hardware"], Some(DefaultValue::Str("none")), false, None),
            number("slave_id", "从站 ID", DefaultValue::U64(modbus::DEFAULT_SLAVE_ID)),
            number("period", "采集周期(秒)", DefaultValue::U64(modbus::DEFAULT_PERIOD_SECS)),
            number("gap_threshold", "最大单空洞", DefaultValue::U64(modbus::DEFAULT_GAP_THRESHOLD)),
            number("max_regs", "单区间最大寄存器数", DefaultValue::U64(modbus::DEFAULT_MAX_REGS)),
            number("reconnect_secs", "重连间隔(秒)", DefaultValue::U64(modbus::DEFAULT_RECONNECT_SECS)),
            select("poll_strategy", "轮询策略", &["round_robin", "sequential"], Some(DefaultValue::Str("round_robin")), false, None),
            number("request_timeout_secs", "请求超时(秒)", DefaultValue::U64(modbus::DEFAULT_REQUEST_TIMEOUT_SECS)),
            boolean("verify_write", "写后读回校验", DefaultValue::Bool(modbus::DEFAULT_VERIFY_WRITE)),
        ],
    },
    #[cfg(feature = "opcua")]
    PluginSchema {
        app_code: "opcuaClient",
        fields: &[
            string("endpoint", "OPC UA 端点", true, Some("opc.tcp://host:port")),
            select("security_policy", "安全策略", &["none", "Basic256Sha256"], Some(DefaultValue::Str("none")), false, None),
            number("period", "采集周期(秒)", DefaultValue::U64(opcua::DEFAULT_PERIOD_SECS)),
            boolean("verify_server", "校验服务器证书", DefaultValue::Bool(false)),
            boolean("verify_write", "写后读回校验", DefaultValue::Bool(opcua::DEFAULT_VERIFY_WRITE)),
        ],
    },
    #[cfg(feature = "s7")]
    PluginSchema {
        app_code: "s7Client",
        fields: &[
            string("endpoint", "PLC 端点", true, Some("host:port（端口固定 102）")),
            select("plc_type", "PLC 类型", &["s200", "s200smart", "s300", "s400", "s1200", "s1500", "sinumerik828d"], Some(DefaultValue::Str(s7::DEFAULT_PLC_TYPE)), false, None),
            number("rack", "机架号", DefaultValue::U64(0)),
            number("slot", "插槽号", DefaultValue::U64(0)),
            number("period", "采集周期(秒)", DefaultValue::U64(s7::DEFAULT_PERIOD_SECS)),
            number("timeout_ms", "超时(ms)", DefaultValue::U64(s7::DEFAULT_TIMEOUT_MS)),
            boolean("auto_reconnect", "自动重连", DefaultValue::Bool(true)),
            boolean("verify_write", "写后读回校验", DefaultValue::Bool(s7::DEFAULT_VERIFY_WRITE)),
        ],
    },
    #[cfg(feature = "dlt645")]
    PluginSchema {
        app_code: "dlt645Client",
        fields: &[
            select("transport", "传输类型", &["serial", "tcp"], Some(DefaultValue::Str("serial")), false, None),
            string("endpoint", "TCP 端点", false, Some("host:port（tcp 用；缺省端口 2404，可带 tcp:// 前缀）")),
            string("serial", "串口", false, Some("如 COM3 / /dev/ttyUSB0（serial 用）")),
            number("baud", "波特率", DefaultValue::U64(dlt645::DEFAULT_BAUD as u64)),
            number("data_bits", "数据位", DefaultValue::U64(dlt645::DEFAULT_DATA_BITS as u64)),
            select("parity", "校验", &["none", "even", "odd"], Some(DefaultValue::Str("even")), false, None),
            number("stop_bits", "停止位", DefaultValue::U64(dlt645::DEFAULT_STOP_BITS as u64)),
            string("station", "表地址", true, Some("1..=12 位十进制数字，左补 0 为 12 位 BCD")),
            number("period", "采集周期(秒)", DefaultValue::U64(dlt645::DEFAULT_PERIOD_SECS)),
            number("timeout_ms", "超时(ms)", DefaultValue::U64(dlt645::DEFAULT_TIMEOUT_MS)),
            boolean("preamble", "发送 FE 前导", DefaultValue::Bool(true)),
            string("password", "写密码", false, Some("8 位十六进制 PA P0 P1 P2，如 04000000")),
            string("operator", "操作者代码", false, Some("8 位十六进制 C0..C3")),
            boolean("verify_write", "写后读回校验", DefaultValue::Bool(false)),
        ],
    },
    #[cfg(feature = "lua")]
    PluginSchema {
        app_code: "luaClient",
        fields: &[
            string("script", "脚本目录名", true, Some("scripts/<name>，对应 main.lua")),
            select("kind", "链路类型", &["tcp", "serial", "udp"], Some(DefaultValue::Str("tcp")), false, None),
            string("endpoint", "TCP/UDP 端点", false, Some("host:port（纯仿真无链路时填 rs-iot loopback 即可，collect 不依赖它）")),
            string("serial_port", "串口", false, Some("serial 类型用")),
            number("baud_rate", "波特率", DefaultValue::U64(9600)),
            number("data_bits", "数据位", DefaultValue::U64(8)),
            select("parity", "校验", &["none", "even", "odd"], Some(DefaultValue::Str("none")), false, None),
            number("stop_bits", "停止位", DefaultValue::U64(1)),
            number("period", "采集周期(秒)", DefaultValue::U64(lua::DEFAULT_PERIOD_SECS)),
            number("timeout_ms", "请求超时(ms)", DefaultValue::U64(lua::DEFAULT_TIMEOUT_MS)),
            number("recv_idle_ms", "接收空闲(ms)", DefaultValue::U64(lua::DEFAULT_RECV_IDLE_MS)),
            number("reconnect_secs", "重连间隔(秒)", DefaultValue::U64(lua::DEFAULT_RECONNECT_SECS)),
            number("mem_limit_mb", "内存上限(MB)", DefaultValue::U64(lua_budget::DEFAULT_MEM_LIMIT_MB as u64)),
            number("hook_instr_limit", "指令数上限", DefaultValue::U64(lua_budget::DEFAULT_HOOK_INSTR_LIMIT as u64)),
            number("fail_threshold", "连续失败降级阈值", DefaultValue::U64(10)),
        ],
    },
    #[cfg(feature = "lua")]
    PluginSchema {
        app_code: "luaTransform",
        fields: &[
            string("script", "脚本目录名", true, Some("scripts/<name>，对应 main.lua（@role transform，示例见 examples/lua-scripts/agg-filter）")),
            number("period", "on_timer 周期(秒)", DefaultValue::U64(3)),
            string_array("subscribe", "订阅模式", Some("逗号分隔：dev1 / dev2.temp* / *；空=纯定时（不订 EventBus）。devid 不含点（模式以 . 分段）")),
            number("callback_timeout_ms", "单回调预算(ms)", DefaultValue::U64(lua_budget::DEFAULT_CALLBACK_TIMEOUT_MS)),
            number("fail_threshold", "连续失败降级阈值", DefaultValue::U64(10)),
            string("scripts_root", "脚本根目录", false, Some("缺省 scripts（per-instance 覆盖，多用于测试隔离）")),
            number("mem_limit_mb", "内存上限(MB)", DefaultValue::U64(lua_budget::DEFAULT_MEM_LIMIT_MB as u64)),
            number("hook_instr_limit", "指令数上限", DefaultValue::U64(lua_budget::DEFAULT_HOOK_INSTR_LIMIT as u64)),
        ],
    },
    PluginSchema {
        app_code: "dataSim",
        fields: &[number("period", "采集周期(秒)", DefaultValue::U64(3))],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    /// 前端 pluginSchemas.ts 的 SOUTH_APP_CODES 全部有后端 schema（否则该插件
    /// 在前端只能回退 JSON 文本框——G5 的目标就是消灭这种缺口）。
    #[test]
    fn covers_all_frontend_south_app_codes() {
        #[cfg(feature = "modbus")]
        assert!(schema_for("modbusClient").is_some());
        #[cfg(feature = "opcua")]
        assert!(schema_for("opcuaClient").is_some());
        #[cfg(feature = "s7")]
        assert!(schema_for("s7Client").is_some());
        #[cfg(feature = "dlt645")]
        assert!(schema_for("dlt645Client").is_some());
        #[cfg(feature = "lua")]
        {
            assert!(schema_for("luaClient").is_some());
            assert!(schema_for("luaTransform").is_some());
        }
        assert!(schema_for("dataSim").is_some());
    }

    /// 默认值与各插件 parse 缺省**对拍**（防 schema 与 config 漂移）。
    #[test]
    fn defaults_match_parse_constants() {
        let get = |app: &str, key: &str| {
            schema_for(app)
                .unwrap()
                .fields
                .iter()
                .find(|f| f.key == key)
                .unwrap_or_else(|| panic!("{app}.{key} 不在 schema"))
                .default
        };
        #[cfg(feature = "modbus")]
        {
            assert_eq!(
                get("modbusClient", "period"),
                Some(DefaultValue::U64(modbus::DEFAULT_PERIOD_SECS))
            );
            assert_eq!(
                get("modbusClient", "verify_write"),
                Some(DefaultValue::Bool(modbus::DEFAULT_VERIFY_WRITE))
            );
        }
        #[cfg(feature = "opcua")]
        {
            assert_eq!(
                get("opcuaClient", "period"),
                Some(DefaultValue::U64(opcua::DEFAULT_PERIOD_SECS))
            );
            assert_eq!(
                get("opcuaClient", "verify_write"),
                Some(DefaultValue::Bool(opcua::DEFAULT_VERIFY_WRITE))
            );
        }
        #[cfg(feature = "s7")]
        {
            assert_eq!(
                get("s7Client", "period"),
                Some(DefaultValue::U64(s7::DEFAULT_PERIOD_SECS))
            );
            assert_eq!(
                get("s7Client", "verify_write"),
                Some(DefaultValue::Bool(s7::DEFAULT_VERIFY_WRITE))
            );
        }
        #[cfg(feature = "dlt645")]
        assert_eq!(
            get("dlt645Client", "baud"),
            Some(DefaultValue::U64(dlt645::DEFAULT_BAUD as u64))
        );
        #[cfg(feature = "lua")]
        assert_eq!(
            get("luaClient", "period"),
            Some(DefaultValue::U64(lua::DEFAULT_PERIOD_SECS))
        );
    }

    /// schema 版本可序列化；`app_code` 与字段 key 稳定（前端按 key 取值）。
    #[test]
    #[cfg(feature = "modbus")]
    fn schema_json_shape_is_stable() {
        let s = schema_for("modbusClient").unwrap();
        let v = serde_json::to_value(s).unwrap();
        assert_eq!(v["app_code"], "modbusClient");
        assert!(v["fields"].is_array());
        let kind = v["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == "kind")
            .unwrap();
        assert_eq!(kind["type"], "select");
        assert!(kind["options"].is_array());
    }
}
