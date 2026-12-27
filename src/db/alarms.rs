//! 活跃告警清单（Q12 告警最小闭环，spec `2026-08-21-alarm-minimal-loop-design.md` §1.2）：
//! lux Hash `alarms`。
//!
//! - field = key（脚本自定义告警键，如 "dev1.temp_high"）；
//! - value = JSON `{level, source, message, ts, count}`（key 即 field，不重复存）；
//! - fire 同 key：覆盖写 + `count += 1`（重复报警次数——风暴可见性）。RMW 的
//!   HGET→HSET 非事务原子（EmbeddedClient Clone = 独立 session，跨实例并发同 key
//!   fire 可能丢 count 更新——count 仅风暴可见性指标，非正确性数据，接受；复审
//!   P3-1 修正原「无并发竞争」的不实注释）；
//! - clear：HDEL（不存在也 `Ok`，幂等）；
//! - 重启后活跃清单天然保留（lux 持久）——告警不因网关重启而消失，运维语义正确。
//!
//! 历史时序表明确不做（spec §0「最小」语义），本表只存**当前活跃**。

use crate::db::embedded_to_string;
use crate::error::RsIotError;
use lux::EmbeddedClient;

/// lux hash 名（全局单表）。
const HASH: &str = "alarms";

/// 确认态独立 Hash（ALM-T1，设计 D2）：field = key，value = JSON `{by, ts}`。
///
/// **为什么独立表**：`fire` 是 `HGET → 改 → HSET` 整包读改写；ack 若写进 `alarms`
/// 的 JSON，落在 HGET/HSET 之间会被 fire 覆盖（确认静默丢失，人动作不能接受）。
/// 独立表后 fire 完全不碰它，无竞态；`clear` 级联 `HDEL`（防孤儿）。
const ACK_HASH: &str = "alarm_acks";

/// 全局活跃告警键上限（复审 P1-1）：频控限速率不限基数——失控脚本若不设上限，
/// 20/s × 86400s ≈ 172 万键/天（~250MB/天持久写入 + 面板全量 HGETALL/渲染/排序
/// 同步占住 lux session）。达上限后新键拒（返回 [`FireOutcome::Capped`]），
/// 既有键更新不受限（运维清除后自动恢复容量）。
pub const ALARM_MAX_KEYS: usize = 1000;

/// fire 结果（api 层据此返 true/false 并计数）。
#[derive(Debug, PartialEq, Eq)]
pub enum FireOutcome {
    /// 已存储。
    Stored {
        /// 更新后的累计触发次数（排障用；SSE 帧不带 count）。
        count: u64,
        /// 首次触发时间（ALM-T1；发布会话帧回填用）。
        first_ts: String,
    },
    /// 新键被基数上限拒绝（`alarm_hash_capped` 计数）。
    Capped,
}

/// 单条活跃告警（REST list / 前端面板形状；key 来自 Hash field，spec §1.2/§4）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct AlarmItem {
    /// 告警键。
    pub key: String,
    /// 级别（"info"/"warn"/"error"）。
    pub level: String,
    /// 来源实例 ID（宿主填，脚本不可伪造）。
    pub source: String,
    /// 关联设备 ID（V2G-G8；脚本显式传入且宿主校验归属。内建系统告警/未传 → `None`）。
    pub devid: Option<String>,
    /// 人类可读描述。
    pub message: String,
    /// 最后一次 fire 的 ISO8601 时间戳。
    pub ts: String,
    /// 累计触发次数（同 key 重复 fire 递增）。
    pub count: u64,
    /// 首次 fire 的 ISO8601 时间戳（ALM-T1；旧记录无该字段 → 读时回退 `ts`）。
    pub first_ts: String,
    /// 确认人（user_id / "accesskey"；未确认 → `None`）。
    pub ack_by: Option<String>,
    /// 首次确认时间（ISO8601；未确认 → `None`）。
    pub ack_ts: Option<String>,
}

/// 存储记录（value JSON；key 即 field 不重复存，spec §1.2）。
#[derive(serde::Serialize, serde::Deserialize)]
struct AlarmRecord {
    level: String,
    source: String,
    /// V2G-G8：关联设备（`serde(default)` 向后兼容旧记录）。
    #[serde(default)]
    devid: Option<String>,
    message: String,
    ts: String,
    count: u64,
    /// ALM-T1：首次 fire 时间。`serde(default)`——旧记录无该字段可直接反序列化，
    /// 读取回退 `ts`（不要求迁移）。
    #[serde(default)]
    first_ts: Option<String>,
}

/// 确认记录（value JSON；`alarm_acks`）。
#[derive(serde::Serialize, serde::Deserialize)]
struct AlarmAck {
    by: String,
    ts: String,
}

/// 触发/更新一条告警：HGET 现值 → `count+1`（无则 1）→ HSET 覆盖
/// （level/source/message/ts 均取本次值）。新键且基数达 [`ALARM_MAX_KEYS`] →
/// 拒存返回 [`FireOutcome::Capped`]（复审 P1-1；HLEN 与 HSET 间无事务，近似
/// 上限对护栏语义足够）；既有键更新恒放行。
///
/// 返回的 count 仅供调用方日志/排障（api 层当前不消费——抖动护栏走 AlarmState
/// 的 last_publish 表，与 count 无关；复审 P3 文档对齐）。
pub async fn fire(
    c: &EmbeddedClient,
    key: &str,
    level: &str,
    source: &str,
    message: &str,
    ts: &str,
    devid: Option<&str>,
) -> Result<FireOutcome, RsIotError> {
    // 单次 HGET 取现值（ALM-T1：count 与 first_ts 共用同一次读取，避免二次 HGET
    // 引入更大的 RMW 窗口；两者均非正确性数据，竞态语义可接受）。
    let existing = get(c, key).await?;
    let count = match &existing {
        Some(item) => item.count + 1,
        None => {
            // 新键：基数护栏（复审 P1-1）。execute_value 把 RESP 错误转 Err；
            // 非整数按 0（fail-open——护栏失效好过告警全拒，量级看 alarm_hash_capped）。
            let len: u64 = match c.execute_value("HLEN", &[HASH]).await? {
                lux::EmbeddedValue::Int(n) => n.max(0) as u64,
                _ => 0,
            };
            if len as usize >= ALARM_MAX_KEYS {
                return Ok(FireOutcome::Capped);
            }
            1
        }
    };
    // ALM-T1（D3）：首次 fire 记 first_ts，已有键 fire 保持不变。RMW 竞态下
    // 同键并发首 fire 可能取到两个几乎相同的值之一——不涉正确性，接受（同 count）。
    let first_ts = match &existing {
        Some(item) => item.first_ts.clone(),
        None => ts.to_string(),
    };
    let rec = AlarmRecord {
        level: level.to_string(),
        source: source.to_string(),
        devid: devid.map(str::to_string),
        message: message.to_string(),
        ts: ts.to_string(),
        count,
        first_ts: Some(first_ts.clone()),
    };
    crate::db::execute_write(c, "HSET", &[HASH, key, &serde_json::to_string(&rec)?]).await?;
    Ok(FireOutcome::Stored { count, first_ts })
}

/// 读一条告警（REST clear 取清除前条目用：level/message 沿用条目值；无则 `None`）。
///
/// value 损坏（非法 JSON）同样返回 `None`——与 [`list`] 跳过坏记录一致；clear 对其
/// 走幂等路径仍 HDEL（运维兜底恰要能清掉坏记录，只是无条目信息可发 Clear 事件）。
pub async fn get(c: &EmbeddedClient, key: &str) -> Result<Option<AlarmItem>, RsIotError> {
    let v = c.execute_value("HGET", &[HASH, key]).await?;
    let Some(raw) = embedded_to_string(v) else {
        return Ok(None);
    };
    let rec: AlarmRecord = match serde_json::from_str(&raw) {
        Ok(r) => r,
        Err(_) => return Ok(None),
    };
    Ok(Some(AlarmItem {
        key: key.to_string(),
        level: rec.level,
        source: rec.source,
        devid: rec.devid,
        message: rec.message,
        first_ts: rec.first_ts.unwrap_or_else(|| rec.ts.clone()),
        ts: rec.ts,
        count: rec.count,
        ack_by: None,
        ack_ts: None,
    }))
}

/// 清除一条告警（幂等：不存在仍 `Ok`——HDEL 对缺失 field 天然无错）。
/// 宿主侧清除域服务（复审 P2-3 收口：REST 手动清除与脚本 ctx:clear_event 此前
/// 各写一遍且顺序相反——routes 先 publish 后 HDEL，HDEL 失败时前端已移除而后端
/// 仍活跃。统一 HDEL→publish：清除失败整轮报错不发帧）。
///
/// 层位注记：本函数在 db 模块但编排 EventBus——告警域的宿主服务（存储+多播）
/// 同属一个域，spec §0「存储与多播归宿主」；不引插件层依赖。
///
/// `publish_when_absent`：true = 无条目也发空 level/message 的 Clear 帧（脚本面
/// spec §2 恒发语义，多客户端视图收敛）；false = 幂等静默（REST 面 spec §1.2/§4）。
/// `absent_source`：无条目帧的 source（存在条目时恒用条目原 source——告警归属
/// 不因谁清除而变；脚本面传调用实例 id，REST 面不发无条目帧传空串）。
/// 返回清除前是否存在条目。
pub async fn clear_with_event(
    c: &EmbeddedClient,
    bus: &crate::event_bus::EventBus,
    key: &str,
    publish_when_absent: bool,
    absent_source: &str,
) -> Result<bool, RsIotError> {
    let existing = get(c, key).await?;
    // ALM-T3：Clear 帧回填 first_ts 与 ack_*（存在条目时用条目值；无条目用当下/None）。
    // ack 在 clear 前读取——clear 会级联删 ack，帧保留"清除前是否已确认"。
    let (existed, level, message, source, first_ts, devid) = match &existing {
        Some(it) => (
            true,
            it.level.clone(),
            it.message.clone(),
            it.source.clone(),
            it.first_ts.clone(),
            it.devid.clone(),
        ),
        None => (
            false,
            String::new(),
            String::new(),
            absent_source.to_string(),
            crate::event_bus::now_iso8601(),
            None,
        ),
    };
    let ack = if existed {
        get_ack(c, key).await?
    } else {
        None
    };
    clear(c, key).await?;
    if existed || publish_when_absent {
        bus.publish(crate::event_bus::EventPayload::Alarm {
            action: crate::event_bus::AlarmAction::Clear,
            key: key.to_string(),
            level,
            source,
            devid,
            message,
            first_ts,
            ack_by: ack.as_ref().map(|(by, _)| by.clone()),
            ack_ts: ack.as_ref().map(|(_, ts)| ts.clone()),
            ts: crate::event_bus::now_iso8601(),
        });
    }
    Ok(existed)
}

/// 清除一条告警（HDEL，不存在也 Ok——幂等）。纯存储原语；带 EventBus Clear 帧
/// 的宿主编排走 [`clear_with_event`]。
pub async fn clear(c: &EmbeddedClient, key: &str) -> Result<(), RsIotError> {
    // ALM-T1（R1）：级联删确认态，防孤儿 ack。两次 HDEL 非原子——若 ack 删成功而
    // alarms 删失败，最坏是告警仍在但确认丢失（用户可重新确认）；反向则 ack 变孤儿
    // （不会：先删 alarms 再删 ack，失败即整体 500，下次重试）。故先删 alarms。
    crate::db::execute_write(c, "HDEL", &[HASH, key]).await?;
    crate::db::execute_write(c, "HDEL", &[ACK_HASH, key]).await
}

/// 确认一条告警（ALM-T1，D1/D2）。写入独立 `alarm_acks`——`fire` 不碰它，无覆盖竞态。
///
/// 幂等（D1/§3.3）：已确认再确认 → 保留**最早**的 `by`/`ts`（审计语义「第一次有人
/// 响应」），返回 `false`（= 本次未改变状态，用于「仅首次 ack 发帧」判定）。
/// 返回 `true` = 本次首次确认。
///
/// 不校验 key 是否在 `alarms` 中——调用方（REST/编排）负责；ack 不存在的 key 无意义
/// 但不报错（与 clear 幂等一致）。**注意**：若对不存在于 alarms 的 key ack，会留下一条
/// 无对应告警的 ack 记录；REST 层先查条目再 ack 以避免（见 routes_alarm）。
pub async fn ack(c: &EmbeddedClient, key: &str, by: &str, ts: &str) -> Result<bool, RsIotError> {
    if get_ack(c, key).await?.is_some() {
        return Ok(false);
    }
    let rec = AlarmAck {
        by: by.to_string(),
        ts: ts.to_string(),
    };
    crate::db::execute_write(c, "HSET", &[ACK_HASH, key, &serde_json::to_string(&rec)?]).await?;
    Ok(true)
}

/// 读一条确认记录（`None` = 未确认）。
pub async fn get_ack(
    c: &EmbeddedClient,
    key: &str,
) -> Result<Option<(String, String)>, RsIotError> {
    let v = c.execute_value("HGET", &[ACK_HASH, key]).await?;
    let Some(raw) = embedded_to_string(v) else {
        return Ok(None);
    };
    match serde_json::from_str::<AlarmAck>(&raw) {
        Ok(a) => Ok(Some((a.by, a.ts))),
        Err(_) => Ok(None),
    }
}

/// 列全部确认记录：`key → (by, ts)`（list 合并 ack 用）。
pub async fn list_acks(
    c: &EmbeddedClient,
) -> Result<std::collections::HashMap<String, (String, String)>, RsIotError> {
    let v = c.execute_value("HGETALL", &[ACK_HASH]).await?;
    let mut out = std::collections::HashMap::new();
    if let lux::EmbeddedValue::Array(arr) = v {
        let mut i = 0;
        while i + 1 < arr.len() {
            let k = embedded_to_string(arr[i].clone()).unwrap_or_default();
            let raw = embedded_to_string(arr[i + 1].clone()).unwrap_or_default();
            if !k.is_empty() {
                if let Ok(a) = serde_json::from_str::<AlarmAck>(&raw) {
                    out.insert(k, (a.by, a.ts));
                }
            }
            i += 2;
        }
    }
    Ok(out)
}

/// 列全部活跃告警，按 ts 倒序（最新在前；spec §4）。
///
/// 排序按 ts 字符串比较：宿主统一 `to_rfc3339()` 生成（同格式 UTC），字典序 == 时间序。
/// value 损坏（非法 JSON/缺字段）跳过不阻断清单——告警展示不该被一条坏记录拖垮。
pub async fn list(c: &EmbeddedClient) -> Result<Vec<AlarmItem>, RsIotError> {
    let v = c.execute_value("HGETALL", &[HASH]).await?;
    let mut out = Vec::new();
    // ALM-T1（D2/§5 T1）：一次性取全部确认记录，按 key 合并（n ≤ 1000 可忽略）。
    let acks = list_acks(c).await?;
    if let lux::EmbeddedValue::Array(arr) = v {
        // RESP 扁平序列：k1, v1, k2, v2, ...（同 secrets::list 解析形态）。
        let mut i = 0;
        while i + 1 < arr.len() {
            let k = embedded_to_string(arr[i].clone()).unwrap_or_default();
            let raw = embedded_to_string(arr[i + 1].clone()).unwrap_or_default();
            if !k.is_empty() {
                if let Ok(rec) = serde_json::from_str::<AlarmRecord>(&raw) {
                    let ack = acks.get(&k);
                    out.push(AlarmItem {
                        key: k,
                        level: rec.level,
                        source: rec.source,
                        devid: rec.devid,
                        message: rec.message,
                        // 旧记录无 first_ts → 回退 ts（D3，不要求迁移）。
                        first_ts: rec.first_ts.unwrap_or_else(|| rec.ts.clone()),
                        ts: rec.ts,
                        count: rec.count,
                        ack_by: ack.map(|(by, _)| by.clone()),
                        ack_ts: ack.map(|(_, ts)| ts.clone()),
                    });
                }
            }
            i += 2;
        }
    }
    out.sort_by(|a, b| b.ts.cmp(&a.ts));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 唯一临时 data_dir（tag 区分用例，防并行测试互扰；照 secrets::tests 模式）。
    async fn test_client(tag: &str) -> lux::EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("alarms-{tag}-{}", std::process::id()))
                    .to_str()
                    .unwrap()
                    .to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("lux");
        // lux ≥0.37.1：ServerHandle drop 即发起优雅停机——测试 helper 只回
        // client，绑定保活至函数尾（进程退出统一回收）。
        let client = handle.client();
        std::mem::forget(handle); // lux ≥0.37.1：drop=停机——async helper 栈帧随 future 完成销毁，绑定保活无效，须 forget
        client
    }

    /// 新 key 首次 fire：count=1，字段原样落库。
    #[tokio::test]
    async fn fire_new_key_starts_count_1() {
        let c = test_client("fire-new").await;
        let n = fire(
            &c,
            "dev1.temp_high",
            "warn",
            "inst-a",
            "温度过高",
            "2026-08-21T01:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            n,
            FireOutcome::Stored {
                count: 1,
                first_ts: "2026-08-21T01:00:00+00:00".to_string()
            },
            "首次 fire 应 Stored(count=1) 且 first_ts=ts"
        );

        let item = get(&c, "dev1.temp_high").await.unwrap().expect("应存在");
        assert_eq!(item.count, 1);
        assert_eq!(item.level, "warn");
        assert_eq!(item.source, "inst-a");
        assert_eq!(item.message, "温度过高");
        assert_eq!(item.ts, "2026-08-21T01:00:00+00:00");
    }

    /// 同 key 重复 fire：count 累计 + level/message/ts 覆盖为最新（spec §1.2 覆盖写）。
    #[tokio::test]
    async fn fire_same_key_increments_and_overwrites() {
        let c = test_client("fire-inc").await;
        fire(
            &c,
            "k",
            "info",
            "s1",
            "m1",
            "2026-08-21T01:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        let n = fire(
            &c,
            "k",
            "error",
            "s1",
            "m2",
            "2026-08-21T02:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            n,
            FireOutcome::Stored {
                count: 2,
                first_ts: "2026-08-21T01:00:00+00:00".to_string()
            },
            "二次 fire：count=2 且 first_ts 保持首次值"
        );

        let item = get(&c, "k").await.unwrap().unwrap();
        assert_eq!(item.count, 2);
        assert_eq!(item.level, "error", "level 取最新");
        assert_eq!(item.message, "m2", "message 取最新");
        assert_eq!(item.ts, "2026-08-21T02:00:00+00:00", "ts 取最新");
    }

    /// clear 幂等：不存在 → Ok；清除后清单空；再清仍 Ok（spec §1.2）。
    /// 复审 P1-1：全局基数上限——新键达 [`ALARM_MAX_KEYS`] 拒存（Capped），
    /// 既有键更新不受限；HDEL 释放容量后恢复。
    #[tokio::test]
    async fn fire_new_key_capped_at_limit() {
        let c = test_client("alarms-cap").await;
        for i in 0..ALARM_MAX_KEYS {
            let r = fire(&c, &format!("k{i}"), "warn", "s", "m", "t", None)
                .await
                .unwrap();
            assert!(
                matches!(r, FireOutcome::Stored { count: 1, .. }),
                "达上限前新键应 Stored(count=1)：k{i}"
            );
        }
        // 第 1001 个新键：Capped。
        let r = fire(&c, "k_new", "warn", "s", "m", "t", None)
            .await
            .unwrap();
        assert_eq!(r, FireOutcome::Capped, "达上限后新键应 Capped");
        // 既有键更新不受限（count 递增）。
        let r = fire(&c, "k0", "warn", "s", "m2", "t2", None).await.unwrap();
        assert!(
            matches!(r, FireOutcome::Stored { count: 2, .. }),
            "既有键更新恒放行（count=2）"
        );
        // 清除一个键释放容量后新键恢复。
        clear(&c, "k0").await.unwrap();
        let r = fire(&c, "k_new", "warn", "s", "m", "t", None)
            .await
            .unwrap();
        assert!(
            matches!(r, FireOutcome::Stored { count: 1, .. }),
            "容量释放后新键恢复 Stored"
        );
    }

    #[tokio::test]
    async fn clear_is_idempotent() {
        let c = test_client("clear").await;
        clear(&c, "missing").await.unwrap();

        fire(&c, "k", "warn", "s", "m", "2026-08-21T01:00:00+00:00", None)
            .await
            .unwrap();
        clear(&c, "k").await.unwrap();
        assert!(list(&c).await.unwrap().is_empty(), "清除后清单应空");
        clear(&c, "k").await.unwrap();
    }

    /// ALM-T1：新键 fire 写 first_ts；已有键 fire 保持 first_ts、更新 ts。
    #[tokio::test]
    async fn fire_first_ts_stable_across_updates() {
        let c = test_client("first-ts").await;
        fire(
            &c,
            "k",
            "warn",
            "s",
            "m1",
            "2026-08-21T01:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        fire(
            &c,
            "k",
            "error",
            "s",
            "m2",
            "2026-08-21T05:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        let item = get(&c, "k").await.unwrap().unwrap();
        assert_eq!(item.ts, "2026-08-21T05:00:00+00:00", "ts 取最新");
        assert_eq!(
            item.first_ts, "2026-08-21T01:00:00+00:00",
            "first_ts 保持首次"
        );
    }

    /// ALM-T1：旧 JSON（无 first_ts）反序列化成功，读取回退 ts。
    #[tokio::test]
    async fn get_legacy_record_without_first_ts_falls_back_to_ts() {
        let c = test_client("legacy-first-ts").await;
        // 模拟旧记录：直接 HSET 一条无 first_ts 的 JSON（旧版本形态）。
        crate::db::execute_write(
            &c,
            "HSET",
            &[
                HASH,
                "old",
                r#"{"level":"warn","source":"s","message":"m","ts":"2026-08-21T01:00:00+00:00","count":3}"#,
            ],
        )
        .await
        .unwrap();
        let item = get(&c, "old").await.unwrap().expect("旧记录可读");
        assert_eq!(item.first_ts, "2026-08-21T01:00:00+00:00", "回退 ts");
        assert_eq!(item.count, 3);
        // list 同样回退。
        let items = list(&c).await.unwrap();
        assert_eq!(items[0].first_ts, "2026-08-21T01:00:00+00:00");
    }

    /// ALM-T1/D1：ack 首次写入；幂等（保留最早 by/ts）；list 合并；clear 级联删。
    #[tokio::test]
    async fn ack_first_wins_and_clear_cascades() {
        let c = test_client("ack").await;
        fire(
            &c,
            "k",
            "error",
            "s",
            "m",
            "2026-08-21T01:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        // 首次 ack → true。
        assert!(ack(&c, "k", "admin", "2026-08-21T02:00:00+00:00")
            .await
            .unwrap());
        // 重复 ack → false 且保留最早 by/ts（审计"第一次有人响应"）。
        assert!(!ack(&c, "k", "other", "2026-08-21T03:00:00+00:00")
            .await
            .unwrap());
        let (by, ts) = get_ack(&c, "k").await.unwrap().expect("ack 存在");
        assert_eq!(by, "admin");
        assert_eq!(ts, "2026-08-21T02:00:00+00:00");
        // list 合并 ack。
        let items = list(&c).await.unwrap();
        assert_eq!(items[0].ack_by.as_deref(), Some("admin"));
        assert_eq!(
            items[0].ack_ts.as_deref(),
            Some("2026-08-21T02:00:00+00:00")
        );
        // clear 级联删 ack（无孤儿）。
        clear(&c, "k").await.unwrap();
        assert!(
            get_ack(&c, "k").await.unwrap().is_none(),
            "ack 应随 clear 消失"
        );
    }

    /// list 按 ts 倒序（最新在前，spec §4）；不同 key 各自独立。
    #[tokio::test]
    async fn list_orders_by_ts_desc() {
        let c = test_client("list-desc").await;
        fire(
            &c,
            "old",
            "info",
            "s",
            "m",
            "2026-08-21T01:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        fire(
            &c,
            "mid",
            "warn",
            "s",
            "m",
            "2026-08-21T02:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        fire(
            &c,
            "new",
            "error",
            "s",
            "m",
            "2026-08-21T03:00:00+00:00",
            None,
        )
        .await
        .unwrap();

        let items = list(&c).await.unwrap();
        let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, vec!["new", "mid", "old"], "ts 倒序");
    }

    /// lux 持久语义（spec §1.2）：shutdown + 同 data_dir 重启 → 活跃清单与 count 保留。
    #[tokio::test]
    async fn list_persists_across_lux_restart() {
        let data_dir = std::env::temp_dir().join(format!("alarms-restart-{}", std::process::id()));
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: data_dir.to_str().unwrap().to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("lux");
        let c = handle.client();
        fire(
            &c,
            "dev1.temp_high",
            "warn",
            "inst-a",
            "m",
            "2026-08-21T01:00:00+00:00",
            None,
        )
        .await
        .unwrap();
        fire(
            &c,
            "dev1.temp_high",
            "warn",
            "inst-a",
            "m",
            "2026-08-21T01:01:00+00:00",
            None,
        )
        .await
        .unwrap();
        crate::db::shutdown_lux(handle).await.unwrap();

        // 重启（同 data_dir）：清单保留、count 不丢——告警不因网关重启而消失。
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("lux restart");
        let c = handle.client();
        let items = list(&c).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].key, "dev1.temp_high");
        assert_eq!(items[0].count, 2, "count 跨重启保留");
    }
}
