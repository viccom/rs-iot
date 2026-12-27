//! 实时数据缓存：把 Sample 最新值写入 lux Hash `rtdata:<devid>`。
//!
//! 对标 Lite_IOT `bDB.HandleSyncDataQueue → GlobalDBMap[devid][key]=[ts,localTime,value]`。
//! 区别：rs-iot 不再维护内存 map + sync 队列双套，直接落 lux Hash——
//! 但位于**独立的 rtdata lux runtime**（`Memory + Ephemeral`，不写 WAL/快照）：
//! 持久配置仍在配置 runtime（`Tiered + EverySecond/250ms`）。REST `/rtdatas`
//! 直接 HGETALL rtdata runtime、并发交给 lux。

use crate::error::RsIotError;
use crate::types::{SampleValue, TagQuality};
use lux::EmbeddedClient;
use std::borrow::Cow;

/// 单次 HSET 合并的最大点数（防止大 Sample / 突发批次一次性物化过大）。
const RTDATA_WRITE_MAX_POINTS: usize = 16_384;
/// 单次 HSET 合并的最大近似字节（field + cell + 固定开销）。
const RTDATA_WRITE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// 每个 field/cell 在 Vec/HashMap 中的固定开销估算。
const RTDATA_WRITE_PAIR_OVERHEAD_BYTES: usize = 64;

type PendingPairs<'a> = std::collections::HashMap<&'a str, Vec<(String, String)>>;

/// 把当前已聚合的一批点按 devid 发 HSET（调用方负责按点数/字节切块）。
///
/// lux `EmbeddedClient::execute` 对 RESP 错误（如 NoEviction 的 `-OOM ...`）
/// 仍返回 `Ok(Bytes)`；必须检查首字节 `-`，否则会把拒绝写入误记为成功。
async fn flush_pending(
    c: &EmbeddedClient,
    pending: &mut PendingPairs<'_>,
    outcome: &mut WriteBatchOutcome,
) {
    for (devid, pairs) in pending.drain() {
        if pairs.is_empty() {
            continue;
        }
        let key = format!("rtdata:{devid}");
        let mut argv: Vec<&str> = Vec::with_capacity(1 + pairs.len() * 2);
        argv.push(&key);
        for (f, v) in &pairs {
            argv.push(f.as_str());
            argv.push(v.as_str());
        }
        let failed = match c.execute("HSET", &argv[..]).await {
            Ok(resp) => crate::db::resp_error(&resp).is_some(),
            Err(_) => true,
        };
        if failed {
            outcome.failed_devids.insert(devid.to_string());
        }
    }
}

/// cell 形状：`[ts, localTime, value]`（长度 3，无质量）或
/// `[ts, localTime, value, [quality, reason?]]`（长度 4，有质量）。
///
/// **ts 语义（R3 裁决，2026-12-26）**：质量位不带独立时间戳——质量与第 1 位 ts
/// 同源（采集时刻）。前端看到的是"质量值所属采集拍"，不是"质量首次变坏的时刻"。
///
/// 设计见 `docs/designs/2026-12-26-quality-flag-design.md` §2 D4。
fn render_qcell(q: &TagQuality) -> serde_json::Value {
    match &q.reason {
        Some(r) => serde_json::json!([q.q.as_str(), r]),
        None => serde_json::json!([q.q.as_str()]),
    }
}

/// 从旧 cell 取 `[ts, localTime, value]` 三元（坏质量 RMW 保留旧值用）。
/// 旧 cell 非合法三元 → `None`（调用方按"无旧值"处理：不写 RMW，保持现状）。
fn parse_cell_triple(
    raw: &str,
) -> Option<(serde_json::Value, serde_json::Value, serde_json::Value)> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let a = v.as_array()?;
    if a.len() < 3 {
        return None;
    }
    Some((a[0].clone(), a[1].clone(), a[2].clone()))
}

/// 坏质量 RMW 待写：`(devid, field) → [quality, reason?]`。
///
/// 为什么 RMW：`[ts, localTime, value]` 单 field 同时承载值与质量。坏质量 tick 上
/// Sample 只有 `Null` + `Some(Bad)`（无值），要让"值 + 新质量"同屏可见（D1 目标），
/// 必须读回旧 cell 拼四元组。正常点仍走纯 HSET 批量，热路径在健康态零额外往返。
///
/// **键含 field**以支持批内后写覆盖：同一 (devid, field) 上更晚的有效值写入会移除
/// 本键的待写坏质量（见 `write_batch_with_limits`），否则"先坏后好"会被 rmw 回滚成
/// 旧值+坏质量（2026-12-25 审查 P0-1：rmw 在 pending 之后 flush，固定顺序会把批内
/// 更晚写入的值覆盖掉）。
type RmwPairs<'a> = std::collections::HashMap<(&'a str, String), serde_json::Value>;

/// flush 坏质量 RMW 批次：每 devid 一次 `HMGET`（多 field）取旧 cell → 合成四元组 →
/// 一次 `HSET`（多对）。旧 cell 缺失/畸形 → 跳过该点（不写孤质量，保持现状）。
async fn flush_rmw(c: &EmbeddedClient, rmw: &mut RmwPairs<'_>, outcome: &mut WriteBatchOutcome) {
    if rmw.is_empty() {
        return;
    }
    // 按 devid 重新分组（保持每 devid 一次 HMGET / 一次 HSET）。
    let mut by_dev: std::collections::HashMap<&str, Vec<(String, serde_json::Value)>> =
        std::collections::HashMap::new();
    for ((devid, field), qcell) in rmw.drain() {
        by_dev.entry(devid).or_default().push((field, qcell));
    }
    for (devid, pairs) in by_dev {
        if pairs.is_empty() {
            continue;
        }
        let key = format!("rtdata:{devid}");
        // 一次 HMGET 取本批全部 field 的旧 cell。
        let mut get_argv: Vec<&str> = Vec::with_capacity(1 + pairs.len());
        get_argv.push(&key);
        for (field, _) in &pairs {
            get_argv.push(field.as_str());
        }
        let old = match c.execute_value("HMGET", &get_argv[..]).await {
            Ok(lux::EmbeddedValue::Array(a)) => a,
            _ => {
                outcome.failed_devids.insert(devid.to_string());
                continue;
            }
        };
        // 合成四元组 `[ts, localTime, value, [quality, reason?]]`：值与 ts 沿用旧 cell
        // （D1：坏质量不删值），质量取本拍。仅旧 cell 合法（有值）才写；否则跳过。
        let mut cells: Vec<(String, String)> = Vec::with_capacity(pairs.len());
        for (idx, (field, qcell)) in pairs.iter().enumerate() {
            let raw = match old.get(idx) {
                Some(lux::EmbeddedValue::Bulk(b)) => String::from_utf8_lossy(b).into_owned(),
                Some(lux::EmbeddedValue::Simple(s)) => s.clone(),
                // Nil（无旧 cell）/ 其它类型：无值可保留，跳过。
                _ => continue,
            };
            let Some((ts, lt, val)) = parse_cell_triple(&raw) else {
                continue;
            };
            let cell = serde_json::json!([ts, lt, val, qcell]);
            cells.push((field.clone(), cell.to_string()));
        }
        if cells.is_empty() {
            continue; // 全部无旧值可保留，无可写
        }
        let mut hset_argv: Vec<&str> = Vec::with_capacity(1 + cells.len() * 2);
        hset_argv.push(&key);
        for (field, cell) in &cells {
            hset_argv.push(field.as_str());
            hset_argv.push(cell.as_str());
        }
        let failed = match c.execute("HSET", &hset_argv[..]).await {
            Ok(resp) => crate::db::resp_error(&resp).is_some(),
            Err(_) => true,
        };
        if failed {
            outcome.failed_devids.insert(devid.to_string());
        }
    }
}

/// 写入一条 Sample 的所有变量到 `rtdata:<devid>`。
/// field = `<devid>.<tag>`（若 tag 已含 devid 则不重复），value = JSON `[ts, localTime, value]`。
///
/// **test-only 存量入口**（`lua_client/api/tests.rs` 用；REST `/rtdatas` 是 HGETALL 读路径，
/// 不调本函数）。内部委托 `write_batch`（单 Sample 切片）。`hwid` 不参与 rtdata 写入
/// （rtdata key 仅按 devid），构造空 Hwid 仅为填 Sample 结构（`write_batch` 不读 hwid）。
pub async fn write(
    c: &EmbeddedClient,
    hwid: &str,
    devid: &str,
    values: &std::collections::BTreeMap<String, SampleValue>,
    timestamp: i64,
) -> Result<(), RsIotError> {
    let _ = hwid;
    let sample = crate::types::Sample {
        hwid: crate::types::Hwid::from(String::new()),
        devid: devid.to_string(),
        values: values.clone(),
        timestamp,
        quality: std::collections::BTreeMap::new(),
    };
    write_batch(c, std::slice::from_ref(&sample))
        .await
        .map(|_| ())
}

/// 批量写入多个 Sample 到 lux rtdata（收益①：同 devid 多点合成一条 HSET 多对）。
///
/// **bench 修正（阶段0）**：实测 B 形态（逐 devid `execute("HSET", 多对)`，~1.65M 点/秒）
/// 优于 C 形态（PreparedPipeline，~1.38M 点/秒）——lux 的 pipeline 路径未比 N×execute 更优。
/// 故弃 PreparedPipeline，用 B 形态：聚合后逐 devid 一次 execute HSET 多对。
///
/// 同 devid 跨 Sample → 后入覆盖（HSET 多对后值覆盖前值，靠 field 名相同）。
/// 空批直接返回 `Ok(WriteBatchOutcome::default())`。local_time 批内取一次。
///
/// **per-devid 容错（I1）**：单个 devid execute 失败不丢整批剩余——记入 `failed_devids`
/// + continue 后续 devid。prep 错（serde_json cell 编码）仍 `?` 传播。
///
/// **内存上限（P1-2）**：按 `RTDATA_WRITE_MAX_POINTS` / `RTDATA_WRITE_MAX_BYTES`
/// 把输入流式切成多批 HSET，避免整批所有点对同时驻留；同一 devid 跨块仍按顺序写，
/// 后写覆盖先写，语义与单条大 HSET 一致。`NoEviction` 拒绝（RESP `-` 响应）按该
/// devid 失败处理，确保旁路消费者不会消费未入库样本。
///
/// **失败集合而非计数**：调用方的旁路消费者（discovery / history / SSE notify）必须
/// 只消费**真正入库**的样本，否则未写入 lux 的值会进发现队列、归档进历史引擎、推给 SSE
/// （历史与实时分叉，违反"lux rtdata 是唯一数据交汇点"）。故返回失败 devid 集合，
/// 由 [`WriteBatchOutcome::successful`] 过滤原始样本。
pub async fn write_batch(
    c: &EmbeddedClient,
    samples: &[crate::types::Sample],
) -> Result<WriteBatchOutcome, RsIotError> {
    write_batch_with_limits(c, samples, RTDATA_WRITE_MAX_POINTS, RTDATA_WRITE_MAX_BYTES).await
}

async fn write_batch_with_limits(
    c: &EmbeddedClient,
    samples: &[crate::types::Sample],
    max_points: usize,
    max_bytes: usize,
) -> Result<WriteBatchOutcome, RsIotError> {
    if samples.is_empty() {
        return Ok(WriteBatchOutcome::default());
    }
    let max_points = max_points.max(1);
    let max_bytes = max_bytes.max(1);
    let local_time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    // 当前块的 devid -> Vec<(field, cell)>；块满即 flush，峰值只与本块大小成正比。
    let mut pending: PendingPairs<'_> = PendingPairs::default();
    let mut pending_points = 0usize;
    let mut pending_bytes = 0usize;
    // 坏质量 RMW 批次（QLY-T-Q3）：值为空但有质量条目时，读回旧 cell 拼四元组。
    let mut rmw: RmwPairs<'_> = RmwPairs::default();
    let mut outcome = WriteBatchOutcome::default();
    for s in samples {
        for (tag, val) in &s.values {
            let field = crate::types::tag_key(&s.devid, tag);
            // 坏质量点（Null）：值不覆盖（保留上次有效值与旧 ts，F-3/F-4），但若本拍
            // 带了质量条目，则走 RMW 把"旧值 + 新质量"写进同一 cell（D1 目标）。
            if matches!(val, SampleValue::Null) {
                if let Some(q) = s.quality.get(tag) {
                    rmw.insert((s.devid.as_str(), field), render_qcell(q));
                }
                continue;
            }
            // F-4：非有限浮点（NaN/±Inf）不覆盖实时值——保留上次有效值，不把 "NaN"
            // 写进实时面冒充新鲜数据。历史侧另有 nonfinite 防线。
            let val_str: Cow<'_, str> = match val {
                crate::types::SampleValue::Float(f) => {
                    if !f.is_finite() {
                        continue;
                    }
                    Cow::Owned(f.to_string())
                }
                crate::types::SampleValue::Int(i) => Cow::Owned(i.to_string()),
                crate::types::SampleValue::UInt(u) => Cow::Owned(u.to_string()),
                crate::types::SampleValue::Bool(b) => Cow::Owned(b.to_string()),
                crate::types::SampleValue::Str(st) => Cow::Borrowed(st.as_str()),
                // Null 已在上方分支处理。
                crate::types::SampleValue::Null => continue,
            };
            // 有效值：若本拍该点带非 Good 质量（罕见——值可信但仍标 uncertain），
            // 一并写四元组；无质量则保持三元组（长度 3，兼容）。
            let cell = match s.quality.get(tag) {
                Some(q) => serde_json::to_string(&(
                    s.timestamp,
                    local_time.as_str(),
                    val_str.as_ref(),
                    render_qcell(q),
                ))?,
                None => {
                    serde_json::to_string(&(s.timestamp, local_time.as_str(), val_str.as_ref()))?
                }
            };
            // 批内后写覆盖（P0-1）：同一 (devid, field) 早先记为坏质量待写（值为 Null）
            // 时，本拍有效值须移除该待写项——否则末尾 flush_rmw 会用旧 cell 回滚本值。
            rmw.remove(&(s.devid.as_str(), field.clone()));
            let pair_bytes = field
                .len()
                .saturating_add(cell.len())
                .saturating_add(RTDATA_WRITE_PAIR_OVERHEAD_BYTES);
            if pending_points > 0
                && (pending_points >= max_points
                    || pending_bytes.saturating_add(pair_bytes) > max_bytes)
            {
                flush_pending(c, &mut pending, &mut outcome).await;
                pending_points = 0;
                pending_bytes = 0;
            }
            pending
                .entry(s.devid.as_str())
                .or_default()
                .push((field, cell));
            pending_points += 1;
            pending_bytes = pending_bytes.saturating_add(pair_bytes);
            if pending_points >= max_points || pending_bytes >= max_bytes {
                flush_pending(c, &mut pending, &mut outcome).await;
                pending_points = 0;
                pending_bytes = 0;
            }
        }
    }
    if pending_points > 0 {
        flush_pending(c, &mut pending, &mut outcome).await;
    }
    if !rmw.is_empty() {
        flush_rmw(c, &mut rmw, &mut outcome).await;
    }
    Ok(outcome)
}

/// [`write_batch`] 的结果：失败的 devid 集合（per-devid 容错）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WriteBatchOutcome {
    /// lux HSET 失败的 devid（这些设备的样本**未入库**）。
    pub failed_devids: std::collections::HashSet<String>,
}

impl WriteBatchOutcome {
    /// 失败 devid 数（既有 `n_failed` 口径，供 metrics/warn）。
    pub fn n_failed(&self) -> usize {
        self.failed_devids.len()
    }

    /// 是否全部成功。
    pub fn all_ok(&self) -> bool {
        self.failed_devids.is_empty()
    }

    /// 从原始样本中筛出**确认入库**的部分（所有权数组）：旁路消费者
    /// （discovery/history/SSE）只能消费它——未入库的值不得进发现队列/历史归档/推送
    /// （否则历史与实时分叉）。全部成功时返回完整克隆；调用方可在 `all_ok()` 时
    /// 走零拷贝借用路径完全跳过本函数。
    pub fn successful(&self, samples: &[crate::types::Sample]) -> Vec<crate::types::Sample> {
        if self.failed_devids.is_empty() {
            return samples.to_vec();
        }
        samples
            .iter()
            .filter(|s| !self.failed_devids.contains(s.devid.as_str()))
            .cloned()
            .collect()
    }

    /// 从所有权数组中**移动**出确认入库的样本（不深拷贝 BTreeMap/String），
    /// 并把原数组清空。pipeline partial-failure 路径使用，避免成功样本整批 clone。
    pub fn take_successful(
        &self,
        samples: &mut Vec<crate::types::Sample>,
    ) -> Vec<crate::types::Sample> {
        if self.failed_devids.is_empty() {
            return std::mem::take(samples);
        }
        samples
            .drain(..)
            .filter(|s| !self.failed_devids.contains(s.devid.as_str()))
            .collect()
    }
}

/// 删除某设备的全部实时数据（`DEL rtdata:<dev_id>` 整个 hash）。
///
/// 实例/设备删除时调，清孤儿数据——否则北向发布器（默认 luaNorth 实例）仍会周期 `KEYS rtdata:*`
/// 把已移除设备的点位发布到 broker。DEL 模式对标 `luakv::remove`。
pub async fn delete_device(c: &EmbeddedClient, dev_id: &str) -> Result<(), RsIotError> {
    crate::db::execute_write(c, "DEL", &[&format!("rtdata:{dev_id}")]).await
}

/// 删除给定 client 上全部 `rtdata:*` key（启动迁移清理旧配置库副本 /
/// `POST /api/v1/purge` 的 rtdata 范围）。
///
/// 返回成功删除的 key 数；`KEYS` 失败向上传播，单个 `DEL` 失败仅告警继续
/// （对齐 `routes_inst::del_by_pattern` 的 best-effort 语义）。
pub async fn purge_all(c: &EmbeddedClient) -> Result<usize, RsIotError> {
    let keys = match c.execute_value("KEYS", &["rtdata:*"]).await? {
        lux::EmbeddedValue::Array(keys) => keys,
        _ => return Ok(0),
    };
    let mut n = 0usize;
    for k in keys {
        let key = match &k {
            lux::EmbeddedValue::Bulk(b) => String::from_utf8_lossy(b).to_string(),
            lux::EmbeddedValue::Simple(s) => s.clone(),
            _ => continue,
        };
        match crate::db::execute_write(c, "DEL", &[&key]).await {
            Ok(()) => n += 1,
            Err(e) => tracing::warn!("[rtdata] DEL {key} failed: {e}"),
        }
    }
    Ok(n)
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    use crate::types::{Hwid, Sample, SampleValue};
    use std::collections::BTreeMap;

    /// 启动测试 lux（Tiered + save 60s + 端口 0 OS 分配 + 按 name+pid 唯一 data_dir）。
    /// 注：ServerHandle 非 Clone（lux/src/lib.rs:505），client(&self) 借用返回 owned client，
    /// 故返回 `(handle, handle.client())` —— 对标 tests/common::start_lux 与 examples/bench_rtdata。
    async fn start_lux(name: &str) -> (lux::ServerHandle, lux::EmbeddedClient) {
        let dir = std::env::temp_dir().join(format!("rtdata-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::db::prepare_lux_data_dir(&dir).unwrap();
        let mut sc = lux::ServerConfig::default();
        sc.port = 0; // OS 分配空闲端口，避免与运行中 rs-iot/redis 冲突
        sc.data_dir = dir.to_str().unwrap().to_string();
        sc.storage = lux::StorageConfig {
            mode: lux::StorageMode::Tiered,
            dir: sc.data_dir.clone(),
        };
        sc.save_interval = std::time::Duration::from_secs(60);
        let h = lux::run_with_config(sc).await.unwrap();
        let c = h.client();
        (h, c)
    }

    fn sample(devid: &str, pts: &[(&str, f64)]) -> Sample {
        let mut values = BTreeMap::new();
        for (t, v) in pts {
            values.insert((*t).to_string(), SampleValue::Float(*v));
        }
        Sample {
            hwid: Hwid::from("h"),
            devid: devid.into(),
            values,
            timestamp: 1_700_000_000,
            quality: BTreeMap::new(),
        }
    }

    /// 从 HGETALL 结果(Array)抽取所有 field 名(偶数下标)。
    fn extract_fields(arr: &lux::EmbeddedValue) -> Vec<String> {
        match arr {
            lux::EmbeddedValue::Array(a) => a
                .iter()
                .step_by(2)
                .filter_map(|v| match v {
                    lux::EmbeddedValue::Bulk(b) => Some(String::from_utf8_lossy(b).to_string()),
                    lux::EmbeddedValue::Simple(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
            _ => vec![],
        }
    }

    #[tokio::test]
    async fn write_batch_same_devid_multi_points_one_hset() {
        let (_h, c) = start_lux("same_devid").await;
        let s = sample("d1", &[("t1", 1.0), ("t2", 2.0), ("t3", 3.0)]);
        write_batch(&c, std::slice::from_ref(&s)).await.unwrap();
        // 验证三个 field 都写入
        let arr = c.execute_value("HGETALL", &["rtdata:d1"]).await.unwrap();
        let fields = extract_fields(&arr);
        assert!(fields.contains(&"d1.t1".to_string()));
        assert!(fields.contains(&"d1.t2".to_string()));
        assert!(fields.contains(&"d1.t3".to_string()));
    }

    #[tokio::test]
    async fn write_batch_cross_devid_same_pipeline() {
        let (_h, c) = start_lux("cross_devid").await;
        let s1 = sample("d1", &[("t1", 1.0)]);
        let s2 = sample("d2", &[("t1", 2.0)]);
        write_batch(&c, &[s1, s2]).await.unwrap();
        assert!(
            extract_fields(&c.execute_value("HGETALL", &["rtdata:d1"]).await.unwrap())
                .contains(&"d1.t1".to_string())
        );
        assert!(
            extract_fields(&c.execute_value("HGETALL", &["rtdata:d2"]).await.unwrap())
                .contains(&"d2.t1".to_string())
        );
    }

    #[tokio::test]
    async fn write_batch_same_devid_later_sample_overrides() {
        let (_h, c) = start_lux("override").await;
        let s1 = sample("d1", &[("t1", 1.0)]);
        let mut s2 = sample("d1", &[("t1", 99.0)]);
        s2.timestamp = 1_700_000_010; // 后到
        write_batch(&c, &[s1, s2]).await.unwrap();
        // 最终值应是 99（后入覆盖）；取 value（field d1.t1 对应 cell [ts,localTime,valStr]）。
        // cell = [ts, localTime, valStr]，解析后精确断言 valStr == "99"
        // （非子串匹配：避免 "199"/"990" 假阳性通过）。
        let arr = c.execute_value("HGETALL", &["rtdata:d1"]).await.unwrap();
        let cells: Vec<String> = match &arr {
            lux::EmbeddedValue::Array(a) => a
                .iter()
                .skip(1)
                .step_by(2)
                .filter_map(|v| match v {
                    lux::EmbeddedValue::Bulk(b) => Some(String::from_utf8_lossy(b).to_string()),
                    lux::EmbeddedValue::Simple(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
            _ => vec![],
        };
        let cell_json: serde_json::Value =
            serde_json::from_str(cells.first().expect("至少一个 cell")).expect("cell 是合法 JSON");
        assert_eq!(
            cell_json[2],
            serde_json::json!("99"),
            "后入应覆盖，最终值应是 99，实际 cells: {cells:?}"
        );
    }

    #[tokio::test]
    async fn write_batch_empty_noop() {
        let (_h, c) = start_lux("empty").await;
        let o = write_batch(&c, &[]).await.unwrap(); // 不 panic 不报错
        assert!(o.all_ok() && o.n_failed() == 0);
    }

    /// P1 回归锁：失败集合的过滤语义——旁路消费者只能拿到确认入库的样本。
    /// 构造方式：`successful()` 直接对合成 outcome 断言（lux 无法按 devid 定点注入故障，
    /// 故在此锁纯函数契约；pipeline 的三个旁路均已改为消费 `written`）。
    #[test]
    fn outcome_successful_filters_failed_devids() {
        let samples = vec![
            sample("d1", &[("t1", 1.0)]),
            sample("d2", &[("t1", 2.0)]),
            sample("d3", &[("t1", 3.0)]),
        ];
        let mut o = WriteBatchOutcome::default();
        o.failed_devids.insert("d2".to_string());
        assert!(!o.all_ok());
        assert_eq!(o.n_failed(), 1);
        let kept_owned = o.successful(&samples);
        let kept: Vec<&str> = kept_owned.iter().map(|s| s.devid.as_str()).collect();
        assert_eq!(
            kept,
            vec!["d1", "d3"],
            "失败 devid 的样本必须被过滤（不得进发现/历史/SSE）"
        );
        // 全成功：原样全收
        let ok = WriteBatchOutcome::default();
        assert!(ok.all_ok());
        assert_eq!(ok.successful(&samples).len(), 3);
    }

    /// P1-2：partial failure 的零深拷贝过滤——成功样本被移出，原数组清空。
    #[test]
    fn outcome_take_successful_moves_without_cloning() {
        let mut samples = vec![
            sample("d1", &[("t1", 1.0)]),
            sample("d2", &[("t1", 2.0)]),
            sample("d3", &[("t1", 3.0)]),
        ];
        let mut o = WriteBatchOutcome::default();
        o.failed_devids.insert("d2".to_string());
        let kept = o.take_successful(&mut samples);
        let devids: Vec<&str> = kept.iter().map(|s| s.devid.as_str()).collect();
        assert_eq!(devids, vec!["d1", "d3"]);
        assert!(samples.is_empty(), "原数组应被 drain 清空");
    }

    /// 删除设备实时数据（B 修复）：写后 delete_device 应清掉整个 rtdata:<dev> hash，
    /// 其他设备的 rtdata 不受影响。
    #[tokio::test]
    async fn delete_device_removes_only_target_dev() {
        let (_h, c) = start_lux("deldev").await;
        write_batch(
            &c,
            &[sample("d1", &[("t1", 1.0)]), sample("d2", &[("t2", 2.0)])],
        )
        .await
        .unwrap();
        delete_device(&c, "d1").await.unwrap();
        // d1 已清空（HGETALL 返回空数组）。
        let arr = c.execute_value("HGETALL", &["rtdata:d1"]).await.unwrap();
        assert!(
            matches!(&arr, lux::EmbeddedValue::Array(a) if a.is_empty()),
            "d1 rtdata 应被删除，实际: {arr:?}"
        );
        // d2 保留。
        assert!(
            extract_fields(&c.execute_value("HGETALL", &["rtdata:d2"]).await.unwrap())
                .contains(&"d2.t2".to_string()),
            "d2 rtdata 不受影响"
        );
    }

    /// HGETALL → (field, cell JSON) 映射（测试断言用）。
    async fn cells(
        c: &lux::EmbeddedClient,
        devid: &str,
    ) -> std::collections::BTreeMap<String, serde_json::Value> {
        let arr = c
            .execute_value("HGETALL", &[&format!("rtdata:{devid}")])
            .await
            .unwrap();
        let mut out = std::collections::BTreeMap::new();
        if let lux::EmbeddedValue::Array(a) = &arr {
            for pair in a.chunks(2) {
                let to_s = |v: &lux::EmbeddedValue| match v {
                    lux::EmbeddedValue::Bulk(b) => Some(String::from_utf8_lossy(b).to_string()),
                    lux::EmbeddedValue::Simple(s) => Some(s.clone()),
                    _ => None,
                };
                if let (Some(f), Some(v)) =
                    (pair.first().and_then(to_s), pair.get(1).and_then(to_s))
                {
                    out.insert(
                        f,
                        serde_json::from_str(&v).unwrap_or(serde_json::Value::Null),
                    );
                }
            }
        }
        out
    }

    /// F-9 回归锁：空 values 的 Sample（全坏质量）不得触发 `HSET key`（0 field）。
    ///
    /// 旧实现 `by_devid` 里留下空 Vec → `execute("HSET", ["rtdata:d1"])` →
    /// lux `ERR wrong number of arguments` → 计入 failed_devids → 监控表现为
    /// "采集正常但存储一直报错"。
    #[tokio::test]
    async fn write_batch_empty_values_noop_no_hset() {
        let (_h, c) = start_lux("empty_vals").await;
        let s = sample("d_empty", &[]);
        let o = write_batch(&c, std::slice::from_ref(&s)).await.unwrap();
        assert!(o.all_ok(), "空 values 不应被记为写失败: {o:?}");
        let arr = c
            .execute_value("HGETALL", &["rtdata:d_empty"])
            .await
            .unwrap();
        assert!(
            matches!(&arr, lux::EmbeddedValue::Array(a) if a.is_empty()),
            "空 values 不应创建 rtdata entry，实际: {arr:?}"
        );
    }

    /// F-3/F-4 回归锁：坏质量（Null）与非有限 Float 不覆盖上次有效值——
    /// 保留原值与**原时间戳**（ts 不前进 = 陈旧，可据此判活），实时面不出现 "NaN"。
    #[tokio::test]
    async fn write_batch_bad_values_keep_last_good() {
        let (_h, c) = start_lux("bad_quality").await;
        let good = sample("d1", &[("t1", 1.0)]);
        write_batch(&c, std::slice::from_ref(&good)).await.unwrap();
        let mut bad = sample("d1", &[]);
        bad.timestamp = 1_700_000_050;
        bad.values
            .insert("t1".to_string(), SampleValue::Float(f64::NAN));
        bad.values.insert("t2".to_string(), SampleValue::Null);
        bad.values
            .insert("t3".to_string(), SampleValue::Float(f64::INFINITY));
        write_batch(&c, std::slice::from_ref(&bad)).await.unwrap();
        let cells = cells(&c, "d1").await;
        let t1 = cells.get("d1.t1").expect("t1 保留上次有效值");
        assert_eq!(t1[2], serde_json::json!("1"), "NaN 不得覆盖有效值");
        assert_eq!(
            t1[0],
            serde_json::json!(1_700_000_000),
            "ts 不前进（陈旧可判）"
        );
        assert!(!cells.contains_key("d1.t2"), "Null 点不落 rtdata");
        assert!(!cells.contains_key("d1.t3"), "Inf 点不落 rtdata");
    }

    /// QLY-T-Q3（方案 A RMW）：坏质量点保留旧值 + 把质量写进 cell 第 4 位。
    ///
    /// 场景：先写一次 good 值 → 再发一拍的 `Null 值 + bad 质量` → cell 应为
    /// `[旧 ts, 旧 localTime, 旧值, ["bad", "BadTimeout"]]`（值与 ts 沿用旧 cell）。
    #[tokio::test]
    async fn write_batch_bad_quality_rmw_keeps_value_and_adds_quality() {
        use crate::types::{Quality, TagQuality};
        let (_h, c) = start_lux("rmw_bad").await;
        let good = sample("d1", &[("t1", 47.6)]);
        write_batch(&c, std::slice::from_ref(&good)).await.unwrap();
        // 第二拍：值 Null + bad 质量。
        let mut bad = sample("d1", &[]);
        bad.timestamp = 1_700_000_050;
        bad.values.insert("t1".to_string(), SampleValue::Null);
        bad.quality.insert(
            "t1".to_string(),
            TagQuality::with_reason(Quality::Bad, "BadTimeout"),
        );
        write_batch(&c, std::slice::from_ref(&bad)).await.unwrap();
        let cells = cells(&c, "d1").await;
        let t1 = cells.get("d1.t1").expect("t1 保留");
        // 长度 4：值沿用旧 cell（47.6 → "47.6"），ts 不前进。
        assert_eq!(
            t1.as_array().map(|a| a.len()),
            Some(4),
            "四元组，实际 {t1:?}"
        );
        assert_eq!(t1[0], serde_json::json!(1_700_000_000), "ts 沿用旧值");
        assert_eq!(
            t1[2],
            serde_json::json!("47.6"),
            "值沿用旧值（D1：坏质量不删值）"
        );
        assert_eq!(
            t1[3],
            serde_json::json!(["bad", "BadTimeout"]),
            "质量 + 原因"
        );
    }

    /// QLY-T-Q3：坏质量但**无旧 cell**（首次即坏）→ 无可保留值，不写孤质量。
    #[tokio::test]
    async fn write_batch_bad_quality_without_prior_value_writes_nothing() {
        use crate::types::{Quality, TagQuality};
        let (_h, c) = start_lux("rmw_no_prior").await;
        let mut bad = sample("d1", &[]);
        bad.values.insert("t1".to_string(), SampleValue::Null);
        bad.quality
            .insert("t1".to_string(), TagQuality::new(Quality::Bad));
        write_batch(&c, std::slice::from_ref(&bad)).await.unwrap();
        let cells = cells(&c, "d1").await;
        assert!(
            !cells.contains_key("d1.t1"),
            "无旧值时不写孤质量，实际 {cells:?}"
        );
    }

    /// QLY-T-Q3：有效值 + 非 Good 质量 → 直接写四元组（不 RMW）。
    #[tokio::test]
    async fn write_batch_good_value_with_uncertain_quality_writes_quad() {
        use crate::types::{Quality, TagQuality};
        let (_h, c) = start_lux("quad_uncertain").await;
        let mut s = sample("d1", &[("t1", 12.0)]);
        s.quality
            .insert("t1".to_string(), TagQuality::new(Quality::Uncertain));
        write_batch(&c, std::slice::from_ref(&s)).await.unwrap();
        let cells = cells(&c, "d1").await;
        let t1 = cells.get("d1.t1").expect("t1 写入");
        assert_eq!(t1.as_array().map(|a| a.len()), Some(4));
        assert_eq!(t1[2], serde_json::json!("12"), "有效值原样");
        assert_eq!(t1[3], serde_json::json!(["uncertain"]), "无原因时质量 1 元");
    }

    /// QLY-T-Q3：无质量的有效值仍写**三元组**（长度 3，向后兼容——旧消费者正向索引）。
    #[tokio::test]
    async fn write_batch_good_value_no_quality_stays_triple() {
        let (_h, c) = start_lux("triple_compat").await;
        let good = sample("d1", &[("t1", 1.5)]);
        write_batch(&c, std::slice::from_ref(&good)).await.unwrap();
        let cells = cells(&c, "d1").await;
        let t1 = cells.get("d1.t1").expect("t1 写入");
        assert_eq!(t1.as_array().map(|a| a.len()), Some(3), "无质量仍是三元组");
    }

    /// 审查 P0-1 回归：**同一批内先坏后好**——坏质量 RMW 与有效值 HSET 的顺序
    /// 必须等价于"按输入顺序后写覆盖"。旧实现先 flush_pending 再 flush_rmw，rmw
    /// 用旧 cell 把本批更晚写入的有效值回滚成"旧值 + 坏质量"（静默数据损坏）。
    #[tokio::test]
    async fn write_batch_intra_batch_bad_then_good_keeps_good_value() {
        use crate::types::{Quality, TagQuality};
        let (_h, c) = start_lux("intra_bad_good").await;
        // 先落一个基线值，确保 rmw 有旧 cell 可读（否则被测路径退化为"跳过"）。
        write_batch(&c, &[sample("d1", &[("t1", 1.0)])])
            .await
            .unwrap();
        // 同一批：先坏（Null + bad）后好（有效值）——后者必须胜出。
        let mut bad = sample("d1", &[]);
        bad.timestamp = 1_700_000_050;
        bad.values.insert("t1".to_string(), SampleValue::Null);
        bad.quality.insert(
            "t1".to_string(),
            TagQuality::with_reason(Quality::Bad, "BadTimeout"),
        );
        let mut good = sample("d1", &[("t1", 9.9)]);
        good.timestamp = 1_700_000_100;
        write_batch(&c, &[bad, good]).await.unwrap();
        let cells = cells(&c, "d1").await;
        let t1 = cells.get("d1.t1").expect("t1");
        assert_eq!(
            t1.as_array().map(|a| a.len()),
            Some(3),
            "后写的好值应清除本批早先的坏质量（三元组），实际 {t1:?}"
        );
        assert_eq!(t1[2], serde_json::json!("9.9"), "值取后写的好值");
        assert_eq!(t1[0], serde_json::json!(1_700_000_100), "ts 取后写好值");
    }

    /// 审查 P0-1 回归：**同一批内先好后坏**——坏质量在后，应保留旧值 + 写入质量。
    #[tokio::test]
    async fn write_batch_intra_batch_good_then_bad_keeps_value_with_quality() {
        use crate::types::{Quality, TagQuality};
        let (_h, c) = start_lux("intra_good_bad").await;
        let mut good = sample("d1", &[("t1", 5.0)]);
        good.timestamp = 1_700_000_000;
        let mut bad = sample("d1", &[]);
        bad.timestamp = 1_700_000_050;
        bad.values.insert("t1".to_string(), SampleValue::Null);
        bad.quality.insert(
            "t1".to_string(),
            TagQuality::with_reason(Quality::Bad, "BadTimeout"),
        );
        write_batch(&c, &[good, bad]).await.unwrap();
        let cells = cells(&c, "d1").await;
        let t1 = cells.get("d1.t1").expect("t1");
        assert_eq!(
            t1.as_array().map(|a| a.len()),
            Some(4),
            "坏质量在后 → 四元组，实际 {t1:?}"
        );
        assert_eq!(t1[2], serde_json::json!("5"), "保留本批写入的值");
        assert_eq!(t1[3], serde_json::json!(["bad", "BadTimeout"]));
    }

    /// 审查 P0-1 回归：**跨分块**先坏后好（rmw 与 pending 分属不同块）仍后写覆盖。
    /// max_points=1 强制每个点独立成块，暴露固定 flush 顺序的缺陷。
    #[tokio::test]
    async fn write_batch_cross_chunk_bad_then_good_keeps_good() {
        use crate::types::{Quality, TagQuality};
        let (_h, c) = start_lux("cross_bad_good").await;
        write_batch_with_limits(&c, &[sample("d1", &[("t1", 1.0)])], 1, usize::MAX)
            .await
            .unwrap();
        let mut bad = sample("d1", &[]);
        bad.values.insert("t1".to_string(), SampleValue::Null);
        bad.quality
            .insert("t1".to_string(), TagQuality::new(Quality::Bad));
        let mut good = sample("d1", &[("t1", 7.5)]);
        good.timestamp = 1_700_000_100;
        write_batch_with_limits(&c, &[bad, good], 1, usize::MAX)
            .await
            .unwrap();
        let cells = cells(&c, "d1").await;
        let t1 = cells.get("d1.t1").expect("t1");
        assert_eq!(
            t1.as_array().map(|a| a.len()),
            Some(3),
            "跨块后写好值仍胜出，实际 {t1:?}"
        );
        assert_eq!(t1[2], serde_json::json!("7.5"));
    }

    /// 启动迁移 / purge 用：只清 `rtdata:*`，不碰其他表 key。
    #[tokio::test]
    async fn purge_all_removes_only_rtdata_keys() {
        let (_h, c) = start_lux("purge_all").await;
        c.execute("HSET", &["rtdata:d1", "d1.t1", "v"])
            .await
            .unwrap();
        c.execute("HSET", &["rtdata:d2", "d2.t1", "v"])
            .await
            .unwrap();
        c.execute("HSET", &["instances", "i1", "{}"]).await.unwrap();
        let n = purge_all(&c).await.unwrap();
        assert_eq!(n, 2, "应删两个 rtdata key");
        assert_eq!(
            c.execute_value("EXISTS", &["rtdata:d1"]).await.unwrap(),
            lux::EmbeddedValue::Int(0)
        );
        assert_eq!(
            c.execute_value("EXISTS", &["rtdata:d2"]).await.unwrap(),
            lux::EmbeddedValue::Int(0)
        );
        assert_eq!(
            c.execute_value("EXISTS", &["instances"]).await.unwrap(),
            lux::EmbeddedValue::Int(1),
            "非 rtdata key 必须保留"
        );
    }

    async fn info_used_memory(c: &lux::EmbeddedClient) -> usize {
        let v = c.execute_value("INFO", &[]).await.unwrap();
        let text = match v {
            lux::EmbeddedValue::Bulk(b) => String::from_utf8_lossy(&b).into_owned(),
            lux::EmbeddedValue::Simple(s) => s,
            other => panic!("INFO 返回非字符串: {other:?}"),
        };
        text.lines()
            .find_map(|line| line.strip_prefix("used_memory_bytes:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .expect("INFO 必须含 used_memory_bytes")
    }

    /// P1-1 运行期回归：rtdata runtime 超预算后拒绝写入（NoEviction），
    /// 不静默淘汰已有值，也不允许内存继续无界增长。
    #[tokio::test]
    async fn rtdata_memory_budget_rejects_writes_and_keeps_existing_value() {
        let cfg: crate::config::AppConfig =
            toml::from_str("[rtdata]\nmax_memory_mb = 1\n").unwrap();
        let sc = crate::db::build_rtdata_lux_config(&cfg);
        assert_eq!(sc.eviction.max_memory, 1024 * 1024, "测试预算应为 1 MiB");
        let handle = lux::run_with_config(sc).await.unwrap();
        let c = handle.client();

        let keep = sample("keep", &[("t", 1.0)]);
        write_batch(&c, std::slice::from_ref(&keep)).await.unwrap();

        let payload = "x".repeat(128);
        let mut saw_failure = false;
        for round in 0..64 {
            let s = Sample {
                hwid: Hwid::from("h"),
                devid: format!("flood{round}"),
                values: (0..200)
                    .map(|i| (format!("t{i}"), SampleValue::Str(payload.clone())))
                    .collect(),
                timestamp: 1_700_000_000 + round,
                quality: BTreeMap::new(),
            };
            let outcome = write_batch(&c, std::slice::from_ref(&s)).await.unwrap();
            if !outcome.all_ok() {
                saw_failure = true;
                break;
            }
        }
        assert!(saw_failure, "1 MiB 预算下持续写入必须触发 NoEviction 拒绝");

        let cells = cells(&c, "keep").await;
        assert_eq!(
            cells.get("keep.t").map(|v| v[2].clone()),
            Some(serde_json::json!("1")),
            "超限拒绝不得淘汰已有设备的最新值"
        );
        let used = info_used_memory(&c).await;
        assert!(
            used <= 2 * 1024 * 1024,
            "1 MiB 预算下内存不得无界增长，实际 used_memory_bytes={used}"
        );
    }

    async fn info_total_commands(c: &lux::EmbeddedClient) -> u64 {
        let v = c.execute_value("INFO", &[]).await.unwrap();
        let text = match v {
            lux::EmbeddedValue::Bulk(b) => String::from_utf8_lossy(&b).into_owned(),
            lux::EmbeddedValue::Simple(s) => s,
            other => panic!("INFO 返回非字符串: {other:?}"),
        };
        text.lines()
            .find_map(|line| line.strip_prefix("total_commands_processed:"))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .expect("INFO 必须含 total_commands_processed")
    }

    /// P1-2：单个大 Sample 必须按点数/字节上限拆成多次 HSET，
    /// 不能一次性物化全部点对再发一条超级 HSET。
    #[tokio::test]
    async fn write_batch_chunks_large_sample_by_point_budget() {
        let (_h, c) = start_lux("chunk-large").await;
        let mut values = BTreeMap::new();
        for i in 0..20_000 {
            values.insert(format!("t{i}"), SampleValue::Int(i));
        }
        let s = Sample {
            hwid: Hwid::from("h"),
            devid: "devA".into(),
            values,
            timestamp: 1_700_000_000,
            quality: BTreeMap::new(),
        };

        let before = info_total_commands(&c).await;
        let outcome = write_batch(&c, std::slice::from_ref(&s)).await.unwrap();
        let after = info_total_commands(&c).await;
        assert!(outcome.all_ok(), "大样本写入应全部成功: {outcome:?}");
        assert!(
            after - before >= 3,
            "20k 点应拆成至少 2 次 HSET（INFO 自身也计数，故增量应 >=3），实际增量 {}",
            after - before
        );
        assert_eq!(
            c.execute_value("HLEN", &["rtdata:devA"]).await.unwrap(),
            lux::EmbeddedValue::Int(20_000),
            "拆分写入不得丢点"
        );
    }

    /// P1-2：字节预算同样触发分块；单点超预算时单独成块且不会死循环/丢点。
    #[tokio::test]
    async fn write_batch_with_limits_splits_by_bytes() {
        let (_h, c) = start_lux("chunk-bytes").await;
        let s = sample("d1", &[("t1", 1.0), ("t2", 2.0), ("t3", 3.0)]);
        let before = info_total_commands(&c).await;
        let outcome = write_batch_with_limits(&c, std::slice::from_ref(&s), 100, 1)
            .await
            .unwrap();
        let after = info_total_commands(&c).await;
        assert!(outcome.all_ok(), "分块写入应全部成功: {outcome:?}");
        assert!(
            after - before >= 4,
            "3 个点各超 1 字节预算应发 3 次 HSET（含 INFO 增量 >=4），实际 {}",
            after - before
        );
        assert_eq!(
            c.execute_value("HLEN", &["rtdata:d1"]).await.unwrap(),
            lux::EmbeddedValue::Int(3)
        );
    }

    /// P1-2：跨分块仍保持同批后写覆盖（同一 field 后到的 Sample 最终生效）。
    #[tokio::test]
    async fn write_batch_chunks_preserve_last_write_wins() {
        let (_h, c) = start_lux("chunk-last-wins").await;
        let s1 = sample("d1", &[("t1", 1.0), ("t2", 2.0), ("t3", 3.0)]);
        let mut s2 = sample("d1", &[("t1", 9.0)]);
        s2.timestamp = 1_700_000_010;
        let outcome = write_batch_with_limits(&c, &[s1, s2], 2, usize::MAX)
            .await
            .unwrap();
        assert!(outcome.all_ok(), "分块写入应全部成功: {outcome:?}");
        let cells = cells(&c, "d1").await;
        assert_eq!(
            cells.get("d1.t1").map(|v| &v[2]),
            Some(&serde_json::json!("9")),
            "后到 Sample 的 t1 必须覆盖先前的值"
        );
        assert_eq!(
            cells.get("d1.t1").map(|v| &v[0]),
            Some(&serde_json::json!(1_700_000_010)),
            "后到 Sample 的时间戳必须生效"
        );
        assert!(cells.contains_key("d1.t2") && cells.contains_key("d1.t3"));
    }

    /// RESP 命令级错误检测（根因回归）：lux 裸 `execute` 对 `-ERR` 仍返回
    /// `Ok(Bytes)`，`db::execute_write` 必须把它转成 `Err`——否则写失败会被当成功
    /// （静默丢配置/告警/实时值；rtdata NoEviction `-OOM` 已在写路径实证）。
    #[tokio::test]
    async fn execute_write_surfaces_resp_command_error() {
        let (_h, c) = start_lux("exec-write").await;
        // 根因实证：参数不足的 HSET 返回 Ok(Bytes)，错误藏在首字节 '-'。
        let raw = c.execute("HSET", &["k"]).await;
        assert!(raw.is_ok(), "lux 裸 execute 对 -ERR 仍返回 Ok（漏检根因）");
        assert_eq!(raw.unwrap().first(), Some(&b'-'));
        // helper 必须转 Err，且错误消息带 lux 命令错误原文。
        let err = crate::db::execute_write(&c, "HSET", &["k"])
            .await
            .expect_err("execute_write 必须把 RESP 错误转成 Err");
        assert!(
            err.to_string().contains("wrong number of arguments"),
            "错误消息应含 lux 命令错误原文，实际: {err}"
        );
        // 正常写仍 Ok，且确实写入。
        crate::db::execute_write(&c, "HSET", &["k", "f", "v"])
            .await
            .unwrap();
        match c.execute_value("HGET", &["k", "f"]).await.unwrap() {
            lux::EmbeddedValue::Bulk(b) => assert_eq!(&b[..], b"v"),
            other => panic!("expected bulk, got {other:?}"),
        }
    }
}
