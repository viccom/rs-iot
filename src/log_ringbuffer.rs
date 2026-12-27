//! 日志 ring buffer(P1 子系统 3):tracing layer 截获最近 N 条日志到内存。
//!
//! spec: `docs/designs/2026-08-10-log-ringbuffer-design.md`。

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::Layer;

// 日志记录类型定义在 `types`（共享载荷：event_bus 的 `EventPayload::Log` 同用），
// 此处重导出保持既有 `log_ringbuffer::LogEntry` 路径可用。
pub use crate::types::LogEntry;

/// level 字符串 → 数字(ERROR=1 < WARN=2 < INFO=3 < DEBUG=4 < TRACE=5)。未知当 INFO(3)。
fn level_num(s: &str) -> u8 {
    match s.to_ascii_uppercase().as_str() {
        "ERROR" => 1,
        "WARN" => 2,
        "INFO" => 3,
        "DEBUG" => 4,
        "TRACE" => 5,
        _ => 3,
    }
}

/// `LogRingBuffer::query` 的过滤条件(全部可选)。
///
/// `inst_id` 匹配 `LogEntry.fields["inst_id"]`:实例任务在 `instance.rs` spawn 时包
/// `info_span!("plugin_instance", inst_id = ..)`,本层 `on_event` 注入该字段(2026-10-28)。
/// 这是「按实例看日志」的唯一可靠依据——同插件多实例共用 target,无法靠 target 精分。
#[derive(Debug, Default, Clone, Copy)]
pub struct LogQuery<'a> {
    /// 级别下限:Some("warn") → 仅 error + warn。
    pub level: Option<&'a str>,
    /// 精确级别(V2B-17):Some("warn") → 仅 warn;与 `level` 同给时以本字段为准。
    pub level_exact: Option<&'a str>,
    /// target 精确匹配(如 "io_trace")。
    pub target: Option<&'a str>,
    /// 实例 ID 精确匹配(`fields.inst_id`);系统级日志(无实例)不匹配。
    pub inst_id: Option<&'a str>,
}

/// 进程级日志 ring buffer(VecDeque + Mutex,容量 N)。
#[derive(Debug)]
pub struct LogRingBuffer {
    entries: Mutex<VecDeque<LogEntry>>,
    capacity: usize,
}

impl LogRingBuffer {
    /// 构造(容量 N)。
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Mutex::new(VecDeque::with_capacity(capacity)),
            capacity,
        }
    }

    /// push 一条(满则 pop_front 淘汰最旧)。
    pub fn push(&self, entry: LogEntry) {
        let mut e = self.entries.lock().expect("ring buffer mutex poisoned");
        if e.len() >= self.capacity {
            e.pop_front();
        }
        e.push_back(entry);
    }

    /// 取最近条目(按 level>=/target 精确/limit 过滤;最近在前)。
    /// level=Some("warn") → 仅 error+warn;target=Some("io_trace") → 精确匹配;limit 上限数量。
    ///
    /// 兼容入口:等价于 `query(LogQuery { level, target, inst_id: None }, limit)`。
    pub fn recent(&self, level: Option<&str>, target: Option<&str>, limit: usize) -> Vec<LogEntry> {
        self.query(
            LogQuery {
                level,
                level_exact: None,
                target,
                inst_id: None,
            },
            limit,
        )
    }

    /// 按 [`LogQuery`] 过滤后取最近 `limit` 条。
    ///
    /// **过滤先于 limit**——若先截断再过滤,`?inst_id=` 会因为别的实例占满窗口而漏条目。
    pub fn query(&self, q: LogQuery<'_>, limit: usize) -> Vec<LogEntry> {
        let e = self.entries.lock().expect("ring buffer mutex poisoned");
        let threshold = q.level.map(level_num);
        // V2B-17：精确级别（`level_exact` 优先——同给时忽略 `level` 阈值；未知级别串
        // 当 INFO(3)，与 level_num 同口径——不给错误响应,避免前端 chips 打错字拿到 500）。
        let exact = q.level_exact.map(level_num);
        let threshold = if exact.is_some() { None } else { threshold };
        e.iter()
            .rev()
            .filter(|en| threshold.is_none_or(|t| level_num(&en.level) <= t))
            .filter(|en| exact.is_none_or(|t| level_num(&en.level) == t))
            .filter(|en| q.target.is_none_or(|tg| en.target == tg))
            .filter(|en| {
                q.inst_id
                    .is_none_or(|id| en.fields.get("inst_id").map(String::as_str) == Some(id))
            })
            .take(limit)
            .cloned()
            .collect()
    }
}

/// tracing subscriber layer:截获 event → LogEntry → push LogRingBuffer。
///
/// 独立 EnvFilter("info,io_trace=trace")经 `.with_filter()` attach(见 init_tracing)。
///
/// 实例归属（2026-10-28）：实例任务在 instance.rs spawn 时包
/// `info_span!("plugin_instance", inst_id = ...)`（tracing::Instrument）——本层
/// on_new_span 抓 span 的 inst_id 字段入映射，on_event 按事件所属 span 注入
/// entry.fields["inst_id"]。治本"按实例过滤日志"欠账（logSource.ts 同步注释）：
/// 此前插件日志只有 target 前缀粗分，同插件多实例（lua_north 5 个实例共用
/// target）无法精分。
#[derive(Debug)]
pub struct RingBufferLayer {
    /// 共享 ring buffer(Arc,init_tracing 建后注入 + AppState 同一实例)。
    pub buffer: std::sync::Arc<LogRingBuffer>,
    /// SSE 事件总线(阶段一):每条日志扇出。无 SSE 客户端时 publish 静默零开销。
    pub sender: crate::event_bus::EventBus,
    /// span id → inst_id（on_new_span 抓取 / on_close 清理）。
    span_inst: std::sync::Mutex<std::collections::HashMap<tracing::span::Id, String>>,
}

impl RingBufferLayer {
    /// 构造带 span→inst_id 标注表的新层（on_new_span/on_event/on_close 维护）。
    pub fn new(buffer: std::sync::Arc<LogRingBuffer>, sender: crate::event_bus::EventBus) -> Self {
        Self {
            buffer,
            sender,
            span_inst: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl<S> Layer<S> for RingBufferLayer
where
    S: tracing::Subscriber + for<'lookup> tracing_subscriber::registry::LookupSpan<'lookup>,
{
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut v = InstSpanVisitor::default();
        attrs.record(&mut v);
        if let Some(inst) = v.inst_id {
            self.span_inst
                .lock()
                .expect("span_inst lock")
                .insert(id.clone(), inst);
        }
    }

    fn on_close(&self, id: tracing::span::Id, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        self.span_inst.lock().expect("span_inst lock").remove(&id);
    }

    fn on_event(&self, event: &tracing::Event<'_>, ctx: tracing_subscriber::layer::Context<'_, S>) {
        let meta = event.metadata();
        let mut visitor = EntryVisitor::default();
        event.record(&mut visitor);
        // 实例归属：事件所属 span 的 inst_id（span 字段读取侧不可达，on_new_span 预抓）。
        let inst_id = ctx.event_span(event).and_then(|s| {
            self.span_inst
                .lock()
                .expect("span_inst lock")
                .get(&s.id())
                .cloned()
        });
        let mut fields = visitor.fields;
        if let Some(inst) = inst_id {
            fields.entry("inst_id".to_string()).or_insert(inst);
        }
        let entry = LogEntry {
            ts: crate::event_bus::now_iso8601(),
            level: meta.level().as_str().to_string(),
            target: meta.target().to_string(),
            message: visitor.message,
            fields,
        };
        self.buffer.push(entry.clone());
        // 通讯报文（target=io_trace）走独立 packet 通道（io_trace::dump 直推
        // EventPayload::Packet），不进 log SSE 通道避免双推；ring buffer 仍保留
        // 供 GET /logs/recent?target=io_trace 补拉（SSE 断连兜底）。
        if entry.target != "io_trace" {
            self.sender.publish(crate::event_bus::EventPayload::Log {
                entry: std::sync::Arc::new(entry),
            });
        }
    }
}

/// on_new_span 字段抓取：只关心 inst_id。
#[derive(Default)]
struct InstSpanVisitor {
    inst_id: Option<String>,
}

impl tracing::field::Visit for InstSpanVisitor {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "inst_id" {
            self.inst_id = Some(value.to_string());
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "inst_id" {
            self.inst_id = Some(format!("{value:?}"));
        }
    }
}

/// Visit:message 字段(名 "message")→ message;str 字段 → fields(不带引号);其余 → fields(Debug)。
#[derive(Default)]
struct EntryVisitor {
    message: String,
    fields: HashMap<String, String>,
}

impl Visit for EntryVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        // str 字段直接存(不带 Debug 引号):inst_id/dir/hex 等。
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.fields
                .insert(field.name().to_string(), value.to_string());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        // message 字段经 display 包装(DisplayValue 的 Debug=Display),得可读文本(R1)。
        // 其余非 str 字段(bool/i64/u64/error)归这里。
        let s = format!("{value:?}");
        if field.name() == "message" {
            self.message = s;
        } else {
            self.fields.insert(field.name().to_string(), s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tracing_subscriber::{layer::Layer, prelude::*, EnvFilter};

    fn entry(level: &str, target: &str, message: &str) -> LogEntry {
        LogEntry {
            ts: "2026-08-10T00:00:00Z".into(),
            level: level.into(),
            target: target.into(),
            message: message.into(),
            fields: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn push_and_recent_basic() {
        let buf = LogRingBuffer::new(100);
        buf.push(entry("INFO", "app", "hello"));
        buf.push(entry("WARN", "app", "warn"));
        let r = buf.recent(None, None, 100);
        assert_eq!(r.len(), 2);
        // 最近在前(WARN 在前)
        assert_eq!(r[0].level, "WARN");
        assert_eq!(r[1].level, "INFO");
    }

    #[test]
    fn capacity_evicts_oldest() {
        let buf = LogRingBuffer::new(3);
        buf.push(entry("INFO", "a", "1"));
        buf.push(entry("INFO", "a", "2"));
        buf.push(entry("INFO", "a", "3"));
        buf.push(entry("INFO", "a", "4")); // 淘汰 "1"
        let r = buf.recent(None, None, 100);
        assert_eq!(r.len(), 3);
        assert_eq!(r[2].message, "2"); // 最旧剩 "2"(最近在前,最后是次旧)
        assert_eq!(r[0].message, "4");
    }

    #[test]
    fn recent_filters_level_ge() {
        let buf = LogRingBuffer::new(100);
        buf.push(entry("ERROR", "a", "e"));
        buf.push(entry("WARN", "a", "w"));
        buf.push(entry("INFO", "a", "i"));
        // level=warn → error+warn(INFO 数字大,滤掉)
        let r = buf.recent(Some("warn"), None, 100);
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|e| e.level == "ERROR" || e.level == "WARN"));
    }

    /// V2B-17：`level_exact` 精确级别——只取该级别,不向下含。
    #[test]
    fn query_level_exact_matches_only_that_level() {
        let buf = LogRingBuffer::new(100);
        buf.push(entry("ERROR", "a", "e"));
        buf.push(entry("WARN", "a", "w1"));
        buf.push(entry("WARN", "b", "w2"));
        buf.push(entry("INFO", "a", "i"));
        let r = buf.query(
            LogQuery {
                level_exact: Some("warn"),
                ..Default::default()
            },
            100,
        );
        assert_eq!(r.len(), 2, "精确 warn 只含两条 WARN：{r:?}");
        assert!(r.iter().all(|e| e.level == "WARN"));
        // 阈值语义不受影响（对照）。
        let r = buf.query(
            LogQuery {
                level: Some("warn"),
                ..Default::default()
            },
            100,
        );
        assert_eq!(r.len(), 3, "阈值 warn = error+warn");
        // 未知级别串当 INFO(3)（与 level_num 同口径,不报错）。
        let r = buf.query(
            LogQuery {
                level_exact: Some("verbose"),
                ..Default::default()
            },
            100,
        );
        assert_eq!(r.len(), 1, "未知级别按 INFO 匹配：{r:?}");
        // level 与 level_exact 同给 → exact 优先。
        let r = buf.query(
            LogQuery {
                level: Some("error"),
                level_exact: Some("info"),
                ..Default::default()
            },
            100,
        );
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].level, "INFO");
    }

    #[test]
    fn recent_filters_target_exact() {
        let buf = LogRingBuffer::new(100);
        buf.push(entry("INFO", "io_trace", "trace1"));
        buf.push(entry("INFO", "app", "normal"));
        let r = buf.recent(None, Some("io_trace"), 100);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].message, "trace1");
    }

    fn entry_with_inst(level: &str, inst: &str, message: &str) -> LogEntry {
        let mut e = entry(level, "plugin_instance", message);
        e.fields.insert("inst_id".into(), inst.into());
        e
    }

    #[test]
    fn query_filters_inst_id() {
        let buf = LogRingBuffer::new(100);
        buf.push(entry_with_inst("INFO", "inst_a", "a1"));
        buf.push(entry_with_inst("INFO", "inst_b", "b1"));
        buf.push(entry_with_inst("INFO", "inst_a", "a2"));
        let r = buf.query(
            LogQuery {
                inst_id: Some("inst_a"),
                ..Default::default()
            },
            100,
        );
        assert_eq!(r.len(), 2, "只返回 inst_a 的条目");
        assert!(r
            .iter()
            .all(|e| e.fields.get("inst_id").map(String::as_str) == Some("inst_a")));
    }

    #[test]
    fn query_inst_filter_precedes_limit() {
        // 关键回归：若先 take(limit) 再过滤，limit=1 会取到别的实例，返回空。
        let buf = LogRingBuffer::new(100);
        buf.push(entry_with_inst("INFO", "inst_a", "target"));
        for i in 0..5 {
            buf.push(entry_with_inst("INFO", "inst_b", &format!("noise{i}")));
        }
        let r = buf.query(
            LogQuery {
                inst_id: Some("inst_a"),
                ..Default::default()
            },
            1,
        );
        assert_eq!(r.len(), 1, "过滤先于 limit：仍能取到窗口外的 inst_a");
        assert_eq!(r[0].message, "target");
    }

    #[test]
    fn query_inst_id_absent_matches_nothing() {
        // 系统级日志没有 inst_id 字段，按实例过滤时不应被误收。
        let buf = LogRingBuffer::new(100);
        buf.push(entry("INFO", "rs_iot", "system log"));
        let r = buf.query(
            LogQuery {
                inst_id: Some("inst_a"),
                ..Default::default()
            },
            100,
        );
        assert!(r.is_empty(), "无 inst_id 的条目不属于任何实例");
    }

    #[test]
    fn query_combines_level_and_inst() {
        let buf = LogRingBuffer::new(100);
        buf.push(entry_with_inst("INFO", "inst_a", "i"));
        buf.push(entry_with_inst("ERROR", "inst_a", "e"));
        buf.push(entry_with_inst("ERROR", "inst_b", "e2"));
        let r = buf.query(
            LogQuery {
                level: Some("warn"),
                inst_id: Some("inst_a"),
                ..Default::default()
            },
            100,
        );
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].message, "e");
    }

    #[test]
    fn recent_respects_limit() {
        let buf = LogRingBuffer::new(100);
        for i in 0..10 {
            buf.push(entry("INFO", "a", &format!("m{i}")));
        }
        let r = buf.recent(None, None, 3);
        assert_eq!(r.len(), 3);
        // 最近 3 条(最近在前):m9 m8 m7
        assert_eq!(r[0].message, "m9");
        assert_eq!(r[2].message, "m7");
    }

    #[test]
    fn recent_empty_buffer() {
        let buf = LogRingBuffer::new(100);
        assert!(buf.recent(None, None, 100).is_empty());
    }

    #[test]
    fn now_iso8601_is_rfc3339() {
        // now_iso8601 已迁至 event_bus(crate 共用),此处验证其格式契约不变。
        let s = crate::event_bus::now_iso8601();
        // RFC3339 含 'T' 和 时区(Z 或 +00:00)
        assert!(s.contains('T'), "ISO8601 应含 T: {s}");
    }

    /// 用一个含 RingBufferLayer 的 dispatcher 驱动 tracing 宏,验 LogEntry 收集。
    fn with_layer_driver<F: FnOnce(&Arc<LogRingBuffer>)>(cap: usize, filter: &str, body: F) {
        let buffer = Arc::new(LogRingBuffer::new(cap));
        let layer = RingBufferLayer::new(buffer.clone(), crate::event_bus::EventBus::dummy())
            .with_filter(EnvFilter::new(filter));
        let subscriber = tracing_subscriber::registry().with(layer);
        let dispatch = tracing::dispatcher::Dispatch::new(subscriber);
        tracing::dispatcher::with_default(&dispatch, || body(&buffer));
    }

    #[test]
    fn layer_captures_info_event() {
        with_layer_driver(100, "info", |buf| {
            tracing::info!("hello world");
            let r = buf.recent(None, None, 100);
            assert_eq!(r.len(), 1);
            assert_eq!(r[0].level, "INFO");
            assert_eq!(r[0].message, "hello world", "message 应可读不带引号(R1)");
        });
    }

    #[test]
    fn layer_captures_structured_fields() {
        with_layer_driver(100, "info", |buf| {
            tracing::info!(inst_id = "modbus-1", dir = "TX", "frame");
            let r = buf.recent(None, None, 100);
            assert_eq!(
                r[0].fields.get("inst_id").unwrap(),
                "modbus-1",
                "str 字段不带引号"
            );
            assert_eq!(r[0].fields.get("dir").unwrap(), "TX");
        });
    }

    #[test]
    fn layer_message_with_format_args() {
        with_layer_driver(100, "info", |buf| {
            tracing::info!("v={}", 42);
            let r = buf.recent(None, None, 100);
            assert_eq!(r[0].message, "v=42", "格式化 message 可读(R1)");
        });
    }

    #[test]
    fn layer_captures_io_trace_target() {
        // 报文 trace:trace level + target io_trace。filter 含 io_trace=trace 才进。
        with_layer_driver(100, "info,io_trace=trace", |buf| {
            tracing::trace!(target: "io_trace", inst_id = "lua-1", hex = "01 03", "dump");
            let r = buf.recent(None, Some("io_trace"), 100);
            assert_eq!(r.len(), 1);
            assert_eq!(r[0].target, "io_trace");
            assert_eq!(r[0].fields.get("hex").unwrap(), "01 03");
        });
    }

    #[test]
    fn layer_filter_excludes_debug_by_default() {
        // filter=info → debug 不进 buffer
        with_layer_driver(100, "info", |buf| {
            tracing::debug!("not captured");
            assert!(buf.recent(None, None, 100).is_empty());
        });
    }

    #[test]
    fn layer_annotates_inst_id_from_span() {
        // 实例归属（2026-10-28）：事件在带 inst_id 字段的 span 内发出 →
        // entry.fields.inst_id 注入（instance.rs spawn 时 instrument 的效果等价复现）。
        with_layer_driver(100, "info", |buf| {
            let span = tracing::info_span!("plugin_instance", inst_id = "mqtt-pub-default");
            let _g = span.enter();
            tracing::warn!("[luaNorth] inst mqtt-pub-default MQTT 断连（测试）");
            drop(_g);
            let r = buf.recent(None, None, 100);
            assert_eq!(r.len(), 1);
            assert_eq!(
                r[0].fields.get("inst_id").map(String::as_str),
                Some("mqtt-pub-default"),
                "span 的 inst_id 必须注入 entry.fields"
            );
        });
    }

    #[test]
    fn layer_outside_span_has_no_inst_id() {
        // 无 span 的事件不受影响（fields 无 inst_id，系统日志语义不变）。
        with_layer_driver(100, "info", |buf| {
            tracing::info!("system log");
            let r = buf.recent(None, None, 100);
            assert_eq!(r.len(), 1);
            assert!(!r[0].fields.contains_key("inst_id"));
        });
    }

    #[test]
    fn layer_event_field_inst_id_wins_over_span() {
        // 事件自带 inst_id 字段（io_trace::dump 风格）时以事件字段为准（or_insert）。
        with_layer_driver(100, "info", |buf| {
            let span = tracing::info_span!("plugin_instance", inst_id = "span-inst");
            let _g = span.enter();
            tracing::info!(inst_id = "event-inst", "explicit");
            drop(_g);
            let r = buf.recent(None, None, 100);
            assert_eq!(
                r[0].fields.get("inst_id").map(String::as_str),
                Some("event-inst")
            );
        });
    }
}
