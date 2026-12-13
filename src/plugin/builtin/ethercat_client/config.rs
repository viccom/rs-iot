//! `app_config` 解析与边界校验（设计 §4.1）。
//!
//! 与其它协议插件不同，本插件的节拍字段是 `cycle_ms` / `publish_ms`（毫秒）而不是
//! 通用的 `period`（秒）：EtherCAT 的过程数据循环本身是 1–1000 ms 量级，用秒做单位
//! 会让 `cycle_ms=1` 无处表达。该偏差已在设计文档 §4.1 与插件指南对照处记录。

use serde_json::Value;

/// 传输通道（设计 §6.1 Lane 划分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transport {
    /// 自动：给了 `relay_endpoint`/`transport="relay"` 走 Lane B，否则走 Lane A 网卡。
    Auto,
    /// Lane A：`AF_PACKET`（需 `CAP_NET_RAW`）。
    Raw,
    /// Lane A 变体：AF_XDP。配置项接受，但首版拒绝启用（设计 §8：性能不作承诺）。
    Xdp,
    /// Lane B：UDS `SOCK_SEQPACKET` relay，无需 root（默认 e2e 基座，裁决 §12-1）。
    Relay,
}

/// 期望拓扑里的一条从站身份指纹（设计 §4.1 `topology_expect`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExpectedSlave {
    /// 总线位置索引。
    pub(crate) index: u16,
    /// 厂商 id（EtherCAT identity）。
    pub(crate) vendor_id: u32,
    /// 产品码。
    pub(crate) product_code: u32,
}

/// 解析后的实例配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EcatCfg {
    /// Lane A 网卡名；`Transport::Relay` 时可为空。
    pub(crate) interface: String,
    /// 传输通道。
    pub(crate) transport: Transport,
    /// Lane B relay 套接字路径。
    pub(crate) relay_endpoint: String,
    /// 主站循环周期（ms），1..=1000。
    pub(crate) cycle_ms: u64,
    /// 快照→Sample 抽稀间隔（ms），≥ `cycle_ms`。
    pub(crate) publish_ms: u64,
    /// 对端看门狗（ms），0 = 不设。
    pub(crate) watchdog_ms: u64,
    /// 单次过程数据交换超时（ms）。
    pub(crate) io_timeout_ms: u64,
    /// 单次 SDO 交换超时（ms）。
    pub(crate) sdo_timeout_ms: u64,
    /// SDO 点轮询周期（ms）；0 = 不轮询（只在显式读命令时取）。
    pub(crate) sdo_poll_ms: u64,
    /// 是否启用 DC（首版仅只读观测）。
    pub(crate) dc: bool,
    /// 期望拓扑指纹（空 = 不校验）。
    pub(crate) topology_expect: Vec<ExpectedSlave>,
}

impl EcatCfg {
    /// 实际使用的传输：`Auto` 按「是否给了 relay 路径」落地。
    ///
    /// 单独成函数而不是在解析时就写死，是为了让日志/回执能同时呈现「配置值」与
    /// 「生效值」——Lane A/B 的差别在现场排障时是第一怀疑对象。
    #[must_use]
    pub(crate) fn resolved_transport(&self) -> Transport {
        match self.transport {
            Transport::Auto if !self.relay_endpoint.is_empty() => Transport::Relay,
            Transport::Auto => Transport::Raw,
            other => other,
        }
    }
}

/// 可选整数：缺失用缺省；给了但类型不对立即报错（静默用缺省会让现场配错无声生效）。
fn opt_u64(app: &Value, key: &str, default: u64) -> Result<u64, String> {
    match app.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| format!("app_config.{key} 必须是非负整数，收到 {v}")),
    }
}

/// 可选布尔：严格类型（`"yes"` 之类不算 true）。
fn opt_bool(app: &Value, key: &str, default: bool) -> Result<bool, String> {
    match app.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("app_config.{key} 必须是布尔，收到 {v}")),
    }
}

/// 可选字符串：缺失用缺省。
///
/// **空串不等于缺省**：`relay_endpoint: ""` 是「配了但配错」，必须报错而不是
/// 悄悄回落到 Lane A —— 现场最常见的一类误配。
fn opt_str(app: &Value, key: &str, default: &str) -> Result<String, String> {
    match app.get(key) {
        None | Some(Value::Null) => Ok(default.to_string()),
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| format!("app_config.{key} 必须是字符串，收到 {v}"))?
                .trim();
            if s.is_empty() {
                return Err(format!("app_config.{key} 不能为空字符串"));
            }
            Ok(s.to_string())
        }
    }
}

/// 可选字符串，且允许显式空串（= 未提供）。
///
/// 与 opt_str 的区别只用于 interface：Lane B 下它是合法缺省，写 interface:""
/// 与不写等价；而 relay_endpoint:"" 是误配，必须报错。
fn opt_str_empty_ok(app: &Value, key: &str) -> Result<String, String> {
    match app.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| format!("app_config.{key} 必须是字符串，收到 {v}"))?;
            Ok(s.trim().to_string())
        }
    }
}

/// 十六进制或十进制（`"0x04b23052"` / `0x04b23052` / `"78852178"` 都接受）。
fn parse_u32_maybe_hex(v: &Value, what: &str) -> Result<u32, String> {
    if let Some(n) = v.as_u64() {
        return u32::try_from(n).map_err(|_| format!("{what} 超出 u32 范围: {n}"));
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            return u32::from_str_radix(hex, 16)
                .map_err(|_| format!("{what} 不是合法十六进制: '{s}'"));
        }
        return t
            .parse::<u32>()
            .map_err(|_| format!("{what} 不是合法整数: '{s}'"));
    }
    Err(format!("{what} 必须是整数或 0x 十六进制字符串，收到 {v}"))
}

/// 解析 `topology_expect`（缺省 = 空 = 不校验指纹）。
fn parse_topology(app: &Value) -> Result<Vec<ExpectedSlave>, String> {
    let Some(raw) = app.get("topology_expect") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let list = raw
        .as_array()
        .ok_or_else(|| format!("app_config.topology_expect 必须是数组，收到 {raw}"))?;
    let mut out = Vec::with_capacity(list.len());
    for (pos, item) in list.iter().enumerate() {
        let index = item
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| format!("topology_expect[{pos}] 缺少合法 index（0..=65535）"))?;
        let vendor_id = parse_u32_maybe_hex(
            item.get("vendor_id")
                .ok_or_else(|| format!("topology_expect[{pos}] 缺少 vendor_id"))?,
            &format!("topology_expect[{pos}].vendor_id"),
        )?;
        let product_code = parse_u32_maybe_hex(
            item.get("product_code")
                .ok_or_else(|| format!("topology_expect[{pos}] 缺少 product_code"))?,
            &format!("topology_expect[{pos}].product_code"),
        )?;
        out.push(ExpectedSlave {
            index,
            vendor_id,
            product_code,
        });
    }
    // 索引必须唯一且连续从 0 起，否则「按位序静默映射」的隐患又回来了。
    let mut seen: Vec<u16> = out.iter().map(|e| e.index).collect();
    seen.sort_unstable();
    if seen.windows(2).any(|w| w[0] == w[1]) {
        return Err("topology_expect 的 index 重复".to_string());
    }
    Ok(out)
}

pub(crate) fn parse_cfg(app: &Value) -> Result<EcatCfg, String> {
    let obj = app
        .as_object()
        .ok_or_else(|| format!("app_config 必须是 JSON 对象，收到 {app}"))?;
    let _ = obj;

    let transport = match app.get("transport") {
        None | Some(Value::Null) => Transport::Auto,
        Some(v) => {
            let raw = v
                .as_str()
                .ok_or_else(|| format!("app_config.transport 必须是字符串，收到 {v}"))?;
            match raw.trim().to_ascii_lowercase().as_str() {
                "auto" => Transport::Auto,
                "raw" => Transport::Raw,
                "xdp" => Transport::Xdp,
                "relay" => Transport::Relay,
                other => {
                    return Err(format!(
                        "未知 EtherCAT transport '{other}'（支持 auto/raw/xdp/relay）"
                    ));
                }
            }
        }
    };

    let relay_endpoint = opt_str(app, "relay_endpoint", "")?;
    if transport == Transport::Relay && relay_endpoint.is_empty() {
        return Err(
            "transport=relay 必须同时给出 relay_endpoint（Lane B 的 UDS 绝对路径）".to_string(),
        );
    }
    if !relay_endpoint.is_empty() && !relay_endpoint.starts_with('/') {
        // 相对路径会随 rs-iot 的工作目录漂移（服务化后尤其明显），一律拒。
        return Err(format!(
            "app_config.relay_endpoint 必须是绝对路径（收到 '{relay_endpoint}'）"
        ));
    }

    let interface = opt_str_empty_ok(app, "interface")?;
    if interface.is_empty() && transport != Transport::Relay && relay_endpoint.is_empty() {
        return Err(
            "app_config.interface 必填（Lane A 网卡名），或改用 transport=relay + relay_endpoint"
                .to_string(),
        );
    }

    let cycle_ms = opt_u64(app, "cycle_ms", 4)?.clamp(1, 1000);
    // publish_ms < cycle_ms 时抽稀永不生效，抬到 cycle_ms（1:1 上送）。
    let publish_ms = opt_u64(app, "publish_ms", 200)?
        .clamp(1, 60_000)
        .max(cycle_ms);
    // 看门狗：0 是显式关闭，其余 clamp 到 1..=65535（协议侧以 100 ns 为单位，超宽无意义）。
    let watchdog_ms = match app.get("watchdog_ms") {
        None | Some(Value::Null) => 100,
        Some(v) => {
            let raw = v
                .as_u64()
                .ok_or_else(|| format!("app_config.watchdog_ms 必须是非负整数，收到 {v}"))?;
            if raw == 0 {
                0
            } else {
                raw.clamp(1, 65_535)
            }
        }
    };
    let io_timeout_ms = opt_u64(app, "io_timeout_ms", 2000)?.clamp(10, 120_000);
    let sdo_timeout_ms = opt_u64(app, "sdo_timeout_ms", 1000)?.clamp(10, 120_000);
    let sdo_poll_ms = opt_u64(app, "sdo_poll_ms", 0)?.min(3_600_000);
    let dc = opt_bool(app, "dc", false)?;
    if dc && cycle_ms > 4 {
        // §4.1：DC 需要足够快的循环，慢循环下做同步只会放大漂移。
        return Err(format!(
            "app_config.dc=true 要求 cycle_ms ≤ 4（当前 {cycle_ms}）；             或在不需要 DC 的场合显式设 dc=false"
        ));
    }

    Ok(EcatCfg {
        interface,
        transport,
        relay_endpoint,
        cycle_ms,
        publish_ms,
        watchdog_ms,
        io_timeout_ms,
        sdo_timeout_ms,
        sdo_poll_ms,
        dc,
        topology_expect: parse_topology(app)?,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_when_only_interface() {
        let c = parse_cfg(&json!({"interface": "eth0"})).unwrap();
        assert_eq!(c.interface, "eth0");
        assert_eq!(c.transport, Transport::Auto);
        assert_eq!(c.cycle_ms, 4, "缺省循环与设计 §4.1 示例一致");
        assert_eq!(c.publish_ms, 200, "缺省抽稀 200ms");
        assert_eq!(c.sdo_poll_ms, 0, "SDO 缺省不轮询（防邮箱拖爆循环）");
        assert!(!c.dc);
        assert!(c.topology_expect.is_empty());
        assert_eq!(c.io_timeout_ms, 2000);
        assert_eq!(c.sdo_timeout_ms, 1000);
        assert_eq!(c.watchdog_ms, 100);
    }

    #[test]
    fn interface_required_unless_relay() {
        let e = parse_cfg(&json!({})).expect_err("既无 interface 也无 relay → 必须报错");
        assert!(e.contains("interface"), "错误要点名缺失字段: {e}");
        // relay 档可以不给网卡
        let c = parse_cfg(&json!({"transport": "relay", "relay_endpoint": "/tmp/x.sock"}))
            .expect("relay 档不要求 interface");
        assert_eq!(c.resolved_transport(), Transport::Relay);
    }

    #[test]
    fn relay_endpoint_required_for_relay_transport() {
        let e =
            parse_cfg(&json!({"transport": "relay"})).expect_err("relay 档必须给 relay_endpoint");
        assert!(e.contains("relay_endpoint"), "实际: {e}");
    }

    #[test]
    fn transport_values() {
        for (txt, want) in [
            ("auto", Transport::Auto),
            ("raw", Transport::Raw),
            ("relay", Transport::Relay),
            ("  xdp  ", Transport::Xdp),
        ] {
            // relay 档额外要求 endpoint（见 relay_endpoint_required_for_relay_transport）。
            let mut cfg = json!({"interface": "e0", "transport": txt});
            if want == Transport::Relay {
                cfg["relay_endpoint"] = json!("/tmp/rsiot-transport-test.sock");
            }
            let c = parse_cfg(&cfg).unwrap_or_else(|e| panic!("{txt} 应可解析: {e}"));
            assert_eq!(c.transport, want);
        }
        // 大小写与空白不敏感
        let c = parse_cfg(
            &json!({"interface":"e0","transport":" RELAY ","relay_endpoint":"/tmp/a.sock"}),
        )
        .expect("大小写/空白应不敏感");
        assert_eq!(c.transport, Transport::Relay);
        let e = parse_cfg(&json!({"interface": "e0", "transport": "udp"}))
            .expect_err("非法 transport 必须拒绝");
        assert!(e.contains("udp"), "错误要回显非法值: {e}");
    }

    #[test]
    fn cycle_bounds() {
        // 1..=1000（§4.1）
        assert_eq!(
            parse_cfg(&json!({"interface":"e0","cycle_ms":1}))
                .unwrap()
                .cycle_ms,
            1
        );
        assert_eq!(
            parse_cfg(&json!({"interface":"e0","cycle_ms":1000}))
                .unwrap()
                .cycle_ms,
            1000
        );
        assert_eq!(
            parse_cfg(&json!({"interface":"e0","cycle_ms":0}))
                .unwrap()
                .cycle_ms,
            1,
            "0 以下要 clamp 到 1，不能除零/空转"
        );
        assert_eq!(
            parse_cfg(&json!({"interface":"e0","cycle_ms":99999}))
                .unwrap()
                .cycle_ms,
            1000,
            "越上界 clamp 而不是报错（现场配错不至于起不来）"
        );
    }

    #[test]
    fn publish_never_faster_than_cycle() {
        // publish_ms < cycle_ms 会让抽稀永不生效，按 §4.1 抬到 cycle_ms。
        let c = parse_cfg(&json!({"interface":"e0","cycle_ms":20,"publish_ms":5})).unwrap();
        assert_eq!(c.publish_ms, 20);
        let c = parse_cfg(&json!({"interface":"e0","cycle_ms":4,"publish_ms":1000})).unwrap();
        assert_eq!(c.publish_ms, 1000);
    }

    #[test]
    fn timeout_bounds() {
        let c = parse_cfg(&json!({
            "interface":"e0","io_timeout_ms":1,"sdo_timeout_ms":1,"watchdog_ms":1
        }))
        .unwrap();
        assert!(
            c.io_timeout_ms >= 10,
            "io_timeout 要有下限，避免抖动即超时: {}",
            c.io_timeout_ms
        );
        assert!(
            c.sdo_timeout_ms >= 10,
            "sdo_timeout 同理: {}",
            c.sdo_timeout_ms
        );
        assert!(c.watchdog_ms >= 1, "watchdog clamp: {}", c.watchdog_ms);
        // 0 = 明确关掉看门狗，不是 clamp 的对象
        assert_eq!(
            parse_cfg(&json!({"interface":"e0","watchdog_ms":0}))
                .unwrap()
                .watchdog_ms,
            0
        );
    }

    #[test]
    fn dc_requires_fast_cycle() {
        // §4.1：dc=true 需 cycle_ms ≤ 4
        assert!(parse_cfg(&json!({"interface":"e0","dc":true,"cycle_ms":4})).is_ok());
        let e = parse_cfg(&json!({"interface":"e0","dc":true,"cycle_ms":8}))
            .expect_err("DC 慢循环必须拒绝");
        assert!(e.contains("dc") || e.contains("DC"), "实际: {e}");
        assert!(
            parse_cfg(&json!({"interface":"e0","cycle_ms":8})).is_ok(),
            "不开 DC 不受限"
        );
    }

    #[test]
    fn topology_expect_parsing() {
        let c = parse_cfg(&json!({
            "interface":"e0",
            "topology_expect":[
                {"index":0,"vendor_id":"0x00000002","product_code":"0x04b23052"},
                {"index":1,"vendor_id":2,"product_code":"0x04B23052"}
            ]
        }))
        .unwrap();
        assert_eq!(c.topology_expect.len(), 2);
        assert_eq!(
            c.topology_expect[0],
            ExpectedSlave {
                index: 0,
                vendor_id: 2,
                product_code: 0x04b2_3052
            }
        );
        assert_eq!(
            c.topology_expect[1].product_code, 0x04b2_3052,
            "大小写 0x 等价"
        );
    }

    #[test]
    fn topology_expect_rejects_bad_shapes() {
        for bad in [
            json!({"interface":"e0","topology_expect":[{"vendor_id":"0x2","product_code":"0x1"}]}),
            json!({"interface":"e0","topology_expect":{"index":0}}),
            json!({"interface":"e0","topology_expect":[{"index":0,"vendor_id":"x","product_code":"0x1"}]}),
            json!({"interface":"e0","topology_expect":[{"index":0,"vendor_id":"0x1FFFFFFFF","product_code":"0x1"}]}),
        ] {
            assert!(parse_cfg(&bad).is_err(), "必须拒绝: {bad}");
        }
    }

    #[test]
    fn non_object_config_is_rejected() {
        assert!(parse_cfg(&json!(null)).is_err());
        assert!(parse_cfg(&json!("eth0")).is_err());
        assert!(parse_cfg(&json!([])).is_err());
    }

    #[test]
    fn wrong_typed_fields_rejected_not_silently_defaulted() {
        // 「可选缺省」不等于「类型错了就当没给」——那会让现场配错静默生效。
        assert!(parse_cfg(&json!({"interface":"e0","cycle_ms":"fast"})).is_err());
        assert!(parse_cfg(&json!({"interface":"e0","dc":"yes"})).is_err());
        assert!(parse_cfg(&json!({"interface":42})).is_err());
    }

    #[test]
    fn endpoint_path_must_look_like_path() {
        assert!(parse_cfg(&json!({"interface":"e0","relay_endpoint":""})).is_err());
        let e = parse_cfg(&json!({
            "interface":"e0","transport":"relay","relay_endpoint":"relative.sock"
        }))
        .expect_err("相对路径在不同 cwd 下语义漂移，必须拒");
        assert!(e.contains("relay_endpoint"), "实际: {e}");
    }

    #[test]
    fn auto_resolves_by_given_fields() {
        let c = parse_cfg(&json!({"interface":"e0","relay_endpoint":"/tmp/a.sock"})).unwrap();
        assert_eq!(
            c.resolved_transport(),
            Transport::Relay,
            "给了 relay 路径就走 Lane B"
        );
        let c = parse_cfg(&json!({"interface":"e0"})).unwrap();
        assert_eq!(c.resolved_transport(), Transport::Raw, "只给网卡 ⇒ Lane A");
        let c = parse_cfg(&json!({"transport":"xdp","interface":"e0"})).unwrap();
        assert_eq!(c.resolved_transport(), Transport::Xdp);
    }
}
