//! 设备级采集组与按包独立调度（T1.x，借鉴 ThingsGateway；D1–D5）。
//!
//! v1 配置面（D1/D2）：`DeviceBinding.bind` 的两个保留键——
//! - `collect_group`：组名（缺省 `"default"`）；同组设备共享一个到期计划；
//! - `interval_ms`：组采集周期（毫秒，[`MIN_INTERVAL_MS`]..=[`MAX_INTERVAL_MS`]），
//!   缺省回退实例 `period`。同组设备若都写了 `interval_ms` 必须一致。
//!
//! 调度语义：单实例单 I/O task、单会话串行——组只决定**到期时间**，不并行；插件在
//! `select!` 里 `wait_until(next_deadline())`，醒来后 `take_due(now)` 取**一个**到期组
//! 执行（多次到期逐次取，写命令分支优先，组间可插入写命令）。错过整拍按
//! `MissedTickBehavior::Skip` 语义跳到下一拍，不补拍风暴。
//!
//! 指标（D5）：实例级 `tick_ok/tick_fail` 保留为各组汇总；每组件计数
//! （`tick_count`/`fail_count`/`last_duration_ms`/`interval_ms`）经
//! [`GroupScheduler::sync_extra`] 写入 stat `extra.collect_groups`（`/inst/stats`
//! 可见，`/metrics` 由 `routes_metrics::render` 渲染为 per-group family）。

use crate::plugin::stat_tracker::StatTracker;
use crate::types::DeviceBinding;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// `bind` 保留键：采集组名。
pub const BIND_GROUP: &str = "collect_group";
/// `bind` 保留键：组采集周期（毫秒）。
pub const BIND_INTERVAL_MS: &str = "interval_ms";
/// 未指定 `collect_group` 时的默认组名。
pub const DEFAULT_GROUP: &str = "default";
/// `interval_ms` 下限（避免 0/1ms 打爆总线）。
pub const MIN_INTERVAL_MS: u64 = 10;
/// `interval_ms` 上限（24 小时；防 `Instant + Duration` 溢出）。
pub const MAX_INTERVAL_MS: u64 = 86_400_000;
/// 组名最大字符数。
const MAX_GROUP_NAME_CHARS: usize = 64;

/// 解析后的采集组（按组名排序，调度顺序确定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectGroup {
    /// 组名（`collect_group` 缺省 `"default"`）。
    pub name: String,
    /// 生效采集周期（`interval_ms` 优先，否则实例 `period`）。
    pub interval: Duration,
    /// 组内设备 devid（绑定顺序）。
    pub devids: Vec<String>,
}

/// 从绑定解析采集组（纯函数；启动期与配置保存期共用）。
///
/// 优先级（设计 §3.1）：组内显式 `interval_ms` > 设备级 `interval_ms` > 实例 `period`。
/// 由于组是设备级声明（D2），同组内任一设备的 `interval_ms` 即组周期；若同组多个设备
/// 声明了不同 `interval_ms` 则拒绝（配置冲突）。
pub fn resolve_groups(
    bindings: &[DeviceBinding],
    default_period: Duration,
) -> Result<Vec<CollectGroup>, String> {
    struct Pending {
        interval_ms: Option<u64>,
        devids: Vec<String>,
    }
    let mut groups: BTreeMap<String, Pending> = BTreeMap::new();
    for b in bindings {
        let group = match b.bind.get(BIND_GROUP) {
            Some(raw) => {
                let name = raw.trim();
                if name.is_empty() {
                    return Err(format!("设备 {} 的 bind.{BIND_GROUP} 不能为空", b.devid));
                }
                if name.chars().count() > MAX_GROUP_NAME_CHARS {
                    return Err(format!(
                        "设备 {} 的 bind.{BIND_GROUP} 超过 {MAX_GROUP_NAME_CHARS} 字符",
                        b.devid
                    ));
                }
                name.to_string()
            }
            None => DEFAULT_GROUP.to_string(),
        };
        let interval_ms = match b.bind.get(BIND_INTERVAL_MS) {
            Some(raw) => Some(parse_interval_ms(&b.devid, raw)?),
            None => None,
        };
        let pending = groups.entry(group.clone()).or_insert(Pending {
            interval_ms: None,
            devids: Vec::new(),
        });
        if let Some(ms) = interval_ms {
            if let Some(prev) = pending.interval_ms {
                if prev != ms {
                    return Err(format!(
                        "采集组 '{group}' 的 bind.{BIND_INTERVAL_MS} 冲突（{prev}ms vs {ms}ms，设备 {}）；同组设备必须一致",
                        b.devid
                    ));
                }
            }
            pending.interval_ms = Some(ms);
        }
        pending.devids.push(b.devid.clone());
    }
    let default_ms = u64::try_from(default_period.as_millis())
        .unwrap_or(u64::MAX)
        .clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS);
    Ok(groups
        .into_iter()
        .map(|(name, p)| CollectGroup {
            name,
            interval: Duration::from_millis(p.interval_ms.unwrap_or(default_ms)),
            devids: p.devids,
        })
        .collect())
}

/// 校验绑定中的采集组保留键（不依赖实例 `period`；配置保存期用）。
pub fn validate_bindings(bindings: &[DeviceBinding]) -> Result<(), String> {
    resolve_groups(bindings, Duration::from_secs(1)).map(|_| ())
}

/// `bind.interval_ms` 解析 + 边界校验。
fn parse_interval_ms(devid: &str, raw: &str) -> Result<u64, String> {
    let text = raw.trim();
    let ms: u64 = text
        .parse()
        .map_err(|_| format!("设备 {devid} 的 bind.{BIND_INTERVAL_MS}={raw:?} 不是整数毫秒"))?;
    if ms < MIN_INTERVAL_MS {
        return Err(format!(
            "设备 {devid} 的 bind.{BIND_INTERVAL_MS}={ms} 小于下限 {MIN_INTERVAL_MS}ms"
        ));
    }
    if ms > MAX_INTERVAL_MS {
        return Err(format!(
            "设备 {devid} 的 bind.{BIND_INTERVAL_MS}={ms} 超过上限 {MAX_INTERVAL_MS}ms（24 小时）"
        ));
    }
    Ok(ms)
}

/// 组调度器（运行期）：每组的到期时刻与组内计数。
///
/// 纯内存状态、单 task 持有（无需锁）；与 [`wait_until`] 配合替代单 period ticker。
#[derive(Debug)]
pub struct GroupScheduler {
    groups: Vec<GroupState>,
    by_devid: HashMap<String, usize>,
}

#[derive(Debug)]
struct GroupState {
    name: String,
    interval: Duration,
    devids: Vec<String>,
    next_due: Instant,
    tick_count: u64,
    fail_count: u64,
    last_duration_ms: u64,
    dirty: bool,
}

impl GroupScheduler {
    /// 按解析后的组构造调度器；首拍按 `inst_id + 组名 + 周期` 确定性错峰。
    #[must_use]
    pub fn new(inst_id: &str, groups: Vec<CollectGroup>) -> Self {
        let now = Instant::now();
        let mut by_devid = HashMap::new();
        let mut states = Vec::with_capacity(groups.len());
        for (idx, g) in groups.into_iter().enumerate() {
            for devid in &g.devids {
                by_devid.insert(devid.clone(), idx);
            }
            let phase = crate::ticker::phase_ms(&format!("{inst_id}#group:{}", g.name), g.interval);
            states.push(GroupState {
                name: g.name,
                interval: g.interval,
                devids: g.devids,
                next_due: now + Duration::from_millis(phase),
                tick_count: 0,
                fail_count: 0,
                last_duration_ms: 0,
                dirty: false,
            });
        }
        Self {
            groups: states,
            by_devid,
        }
    }

    /// 装配期入口：解析绑定 + 构造调度器（错误即配置非法，插件启动失败）。
    pub fn from_bindings(
        inst_id: &str,
        bindings: &[DeviceBinding],
        default_period: Duration,
    ) -> Result<Self, String> {
        Ok(Self::new(
            inst_id,
            resolve_groups(bindings, default_period)?,
        ))
    }

    /// 组数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.groups.len()
    }

    /// 是否没有任何组（如空 devices）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// 设备所属组下标；未登记返回 `None`。
    #[must_use]
    pub fn group_of(&self, devid: &str) -> Option<usize> {
        self.by_devid.get(devid).copied()
    }

    /// 组名。
    #[must_use]
    pub fn name(&self, idx: usize) -> &str {
        &self.groups[idx].name
    }

    /// 组采集周期。
    #[must_use]
    pub fn interval(&self, idx: usize) -> Duration {
        self.groups[idx].interval
    }

    /// 组内设备列表（绑定顺序）。
    #[must_use]
    pub fn devids(&self, idx: usize) -> &[String] {
        &self.groups[idx].devids
    }

    /// 最近一个到期时刻（无组 → `None`）。
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.groups.iter().map(|g| g.next_due).min()
    }

    /// 取一个已到期组（按组名顺序）并推进其 `next_due`。
    ///
    /// 错过至少一整拍时直接跳到 `now + interval`（等价 `MissedTickBehavior::Skip`，
    /// 不补拍）；否则按原节奏推进（保持相位）。
    pub fn take_due(&mut self, now: Instant) -> Option<usize> {
        let idx = self.groups.iter().position(|g| g.next_due <= now)?;
        let g = &mut self.groups[idx];
        let behind = now.saturating_duration_since(g.next_due);
        if behind >= g.interval {
            g.next_due = now + g.interval;
        } else {
            g.next_due += g.interval;
        }
        Some(idx)
    }

    /// 记录一组的一次采集结果（成功/失败 + 耗时）。
    pub fn record(&mut self, idx: usize, ok: bool, elapsed: Duration) {
        let g = &mut self.groups[idx];
        if ok {
            g.tick_count = g.tick_count.saturating_add(1);
        } else {
            g.fail_count = g.fail_count.saturating_add(1);
        }
        g.last_duration_ms = elapsed.as_millis() as u64;
        g.dirty = true;
    }

    /// 当前各组计数快照（`extra.collect_groups` 的 JSON 形态；纯函数便于测试）。
    #[must_use]
    pub fn extra_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for g in &self.groups {
            map.insert(
                g.name.clone(),
                serde_json::json!({
                    "interval_ms": g.interval.as_millis() as u64,
                    "tick_count": g.tick_count,
                    "fail_count": g.fail_count,
                    "last_duration_ms": g.last_duration_ms,
                }),
            );
        }
        serde_json::Value::Object(map)
    }

    /// 把组计数写入 stat `extra.collect_groups`（仅在有新观测时写）。
    pub fn sync_extra(&mut self, tracker: &mut StatTracker) {
        if !self.groups.iter().any(|g| g.dirty) {
            return;
        }
        tracker.extra_insert("collect_groups", self.extra_json());
        for g in &mut self.groups {
            g.dirty = false;
        }
    }

    /// 某组某计数（测试用）。
    #[cfg(test)]
    pub fn counts_for_test(&self, idx: usize) -> (u64, u64, u64) {
        let g = &self.groups[idx];
        (g.tick_count, g.fail_count, g.last_duration_ms)
    }
}

/// 等待下一个组到期；无组时挂起（仅保留取消/命令分支可唤醒）。
pub async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(t) => tokio::time::sleep_until(tokio::time::Instant::from_std(t)).await,
        None => std::future::pending::<()>().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(devid: &str, pairs: &[(&str, &str)]) -> DeviceBinding {
        DeviceBinding {
            devid: devid.to_string(),
            bind: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn default_group_uses_instance_period() {
        let groups = resolve_groups(
            &[binding("d1", &[]), binding("d2", &[])],
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, DEFAULT_GROUP);
        assert_eq!(groups[0].interval, Duration::from_secs(3));
        assert_eq!(groups[0].devids, vec!["d1", "d2"]);
    }

    #[test]
    fn explicit_groups_and_interval() {
        let groups = resolve_groups(
            &[
                binding("d1", &[("collect_group", "fast")]),
                binding("d2", &[("collect_group", "fast"), ("interval_ms", "200")]),
                binding("d3", &[("collect_group", "slow"), ("interval_ms", "5000")]),
                binding("d4", &[]),
            ],
            Duration::from_secs(3),
        )
        .unwrap();
        // BTreeMap 按组名排序：default < fast < slow
        assert_eq!(
            groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            vec!["default", "fast", "slow"]
        );
        let fast = &groups[1];
        assert_eq!(fast.interval, Duration::from_millis(200));
        assert_eq!(fast.devids, vec!["d1", "d2"]);
        let slow = &groups[2];
        assert_eq!(slow.interval, Duration::from_millis(5000));
        assert_eq!(groups[0].interval, Duration::from_secs(3));
        assert_eq!(groups[0].devids, vec!["d4"]);
    }

    #[test]
    fn conflicting_interval_in_same_group_rejected() {
        let err = resolve_groups(
            &[
                binding("d1", &[("collect_group", "g"), ("interval_ms", "100")]),
                binding("d2", &[("collect_group", "g"), ("interval_ms", "200")]),
            ],
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(err.contains("冲突") && err.contains("g"), "{err}");
    }

    #[test]
    fn invalid_group_and_interval_rejected() {
        for (pairs, needle) in [
            (vec![("collect_group", "  ")], "不能为空"),
            (vec![("interval_ms", "abc")], "不是整数"),
            (vec![("interval_ms", "0")], "小于下限"),
            (vec![("interval_ms", "999999999999")], "超过上限"),
        ] {
            let err = resolve_groups(&[binding("d1", &pairs)], Duration::from_secs(1)).unwrap_err();
            assert!(err.contains(needle), "pairs={pairs:?} err={err}");
        }
        let long = "x".repeat(MAX_GROUP_NAME_CHARS + 1);
        let err = resolve_groups(
            &[binding("d1", &[("collect_group", &long)])],
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(err.contains("超过"), "{err}");
    }

    #[test]
    fn scheduler_take_due_skips_missed_and_advances_by_group() {
        let mut s = GroupScheduler::new(
            "inst",
            vec![
                CollectGroup {
                    name: "a".into(),
                    interval: Duration::from_millis(100),
                    devids: vec!["d1".into()],
                },
                CollectGroup {
                    name: "b".into(),
                    interval: Duration::from_millis(500),
                    devids: vec!["d2".into()],
                },
            ],
        );
        let t0 = Instant::now();
        let a_due = s.groups[0].next_due;
        let b_due = s.groups[1].next_due;
        // 未到期不取。
        assert_eq!(
            s.take_due(t0.min(a_due).min(b_due) - Duration::from_millis(1)),
            None
        );
        // 均到期：按组名顺序先 a 后 b。
        let far = a_due.max(b_due) + Duration::from_millis(1);
        assert_eq!(s.take_due(far), Some(0));
        assert_eq!(s.take_due(far), Some(1));
        assert_eq!(s.take_due(far), None);
        // 长时间停滞：直接跳到 now+interval（不补拍）。
        let very_late = far + Duration::from_secs(10);
        assert_eq!(s.take_due(very_late), Some(0));
        assert!(s.groups[0].next_due >= very_late + Duration::from_millis(100));
        assert_eq!(s.take_due(very_late), Some(1));
        assert!(s.groups[1].next_due >= very_late + Duration::from_millis(500));
        assert_eq!(s.group_of("d1"), Some(0));
        assert_eq!(s.group_of("d2"), Some(1));
        assert_eq!(s.group_of("missing"), None);
    }

    #[test]
    fn scheduler_records_counts_and_extra_json() {
        let mut s = GroupScheduler::new(
            "inst",
            vec![CollectGroup {
                name: "g".into(),
                interval: Duration::from_millis(250),
                devids: vec!["d1".into()],
            }],
        );
        s.record(0, true, Duration::from_millis(12));
        s.record(0, false, Duration::from_millis(30));
        s.record(0, true, Duration::from_millis(8));
        assert_eq!(s.counts_for_test(0), (2, 1, 8));
        let json = s.extra_json();
        assert_eq!(
            json,
            serde_json::json!({
                "g": {"interval_ms": 250, "tick_count": 2, "fail_count": 1, "last_duration_ms": 8}
            })
        );
    }

    /// `validate_bindings` 只读 `bind` 的两个保留键，与 app_code 无关——`routes_inst::set`
    /// 现已对**所有**实例无条件调用它（删除了只校验轮询插件的 `GROUPED_APP_CODES` 白名单，
    /// 避免新插件漏登记时校验静默失效）。本测试锁两条不变量：
    /// - bind 无保留键 → 通过（对非轮询插件零副作用，故无条件调用安全）；
    /// - bind 有非法保留键 → 被拒（保存期即拦，不必等 startinst）。
    #[test]
    fn validate_bindings_only_cares_about_reserved_keys() {
        // 非轮询插件常见的 bind（只有协议参数）→ 空过。
        assert!(validate_bindings(&[binding("d1", &[("slave_id", "1")])]).is_ok());
        assert!(validate_bindings(&[binding("d1", &[])]).is_ok());
        // 非法保留键 → 无条件被拒。
        assert!(
            validate_bindings(&[binding("d1", &[("interval_ms", "0")])]).is_err(),
            "interval_ms 低于下限必须被拒"
        );
        assert!(
            validate_bindings(&[binding("d1", &[("collect_group", "  ")])]).is_err(),
            "空组名必须被拒"
        );
        assert!(
            validate_bindings(&[
                binding("d1", &[("collect_group", "g"), ("interval_ms", "100")]),
                binding("d2", &[("collect_group", "g"), ("interval_ms", "200")]),
            ])
            .is_err(),
            "同组 interval_ms 冲突必须被拒"
        );
    }
}
