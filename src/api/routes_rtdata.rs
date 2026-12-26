//! 实时数据查询路由：从 rtdata 专用内存 lux Hash `rtdata:<devId>` 读取。
//!
//! - `GET /api/v1/rtdatas`：返回所有设备 `{devId: {field: <parsed cell>}}`
//! - `GET /api/v1/rtdatas?dev_id=xxx`：返回单个设备的 `{field: <parsed cell>}`
//! - `GET /api/v1/rtdatas?tag=foo`：tag 模糊过滤（field 形如 `<devid>.<tag>`，取末段匹配）
//! - `GET /api/v1/rtdatas?limit=N&offset=M`：每个 dev 的点位内存裁剪（限点数过大场景）
//! - `GET /api/v1/rtdata/summary`：每设备摘要（点数 / last_ts / 在线启发 / 关键值，V2B-16）

use crate::api::{hgetall, AppState};
use axum::extract::{Query, State};
use axum::Json;
use lux::EmbeddedValue;
use serde::Deserialize;

/// 查询参数：dev_id/tag 模糊过滤 + 每设备点位裁剪（limit/offset）+ 实例归属过滤（V2B-10）。
///
/// - `dev_id`：None 返回全部设备；Some 返回单设备。
/// - `tag`：模糊匹配 field 末段（`<devid>.<tag>` → 取 `<tag>` 做 `contains`），None 不过滤。
/// - `limit`/`offset`：每个 dev 的点位（field）内存裁剪，None 不裁剪。
/// - `inst_id`（V2B-10）：按归属实例过滤——查 `dev2inst` 归属表（SampleSender 发送时
///   登记，含 luaTransform 派生点与采集设备），返回该实例名下的设备实时数据；与
///   `dev_id` 同给时交集（通常只给其一）。未知实例返回空对象（与 logs `inst_id` 同口径）。
///
/// **类型过滤不支持**：rtdata cell `[ts, localTime, value]` 无类型信息（lux 不存原始类型），
/// 类型在 `ChildSpec.type`（InstConfig.devices），devId↔inst_id 反查贵，故推前端处理。
#[derive(Deserialize)]
pub struct DevQuery {
    /// 设备 ID；为 None 时返回全部设备的实时数据。
    pub dev_id: Option<String>,
    /// tag 模糊匹配（field 末段 contains）。
    pub tag: Option<String>,
    /// 每设备点位裁剪上限（offset 起算）。
    pub limit: Option<usize>,
    /// 每设备点位裁剪偏移。
    pub offset: Option<usize>,
    /// 归属实例 ID（V2B-10，按 `dev2inst` 归属表过滤；派生点/采集设备共用此归属）。
    pub inst_id: Option<String>,
}

/// 取 field 末段（`<devid>.<tag>` → `<tag>`；devid 不含 `.`，故 split 末段即 tag）。
pub(crate) fn tag_of(field: &str) -> &str {
    field.split('.').next_back().unwrap_or(field)
}

/// 对单设备 hgetall 结果做 tag 过滤 + limit/offset 裁剪（内存）。
///
/// 返回新 Object（过滤/裁剪后的 field→cell）。filter/limit/offset 任一 None 则该步跳过。
fn filter_dev(
    data: serde_json::Value,
    tag_filter: Option<&str>,
    limit: Option<usize>,
    offset: Option<usize>,
) -> serde_json::Value {
    // 快路径：无任何过滤/裁剪条件，原样返回。
    if tag_filter.is_none() && limit.is_none() && offset.is_none() {
        return data;
    }
    let mut entries = match data {
        serde_json::Value::Object(m) => m.into_iter().collect::<Vec<_>>(),
        other => return other,
    };
    // tag 过滤：field 末段 contains（大小写敏感，对标前端 devFilter 的 includes 语义）。
    if let Some(t) = tag_filter {
        entries.retain(|(k, _)| tag_of(k).contains(t));
    }
    // limit/offset 裁剪（offset 缺省 0）。
    let off = offset.unwrap_or(0);
    if limit.is_some() || off > 0 {
        let end = off
            .saturating_add(limit.unwrap_or(usize::MAX))
            .min(entries.len());
        entries = if off >= entries.len() {
            Vec::new()
        } else {
            entries[off..end].to_vec()
        };
    }
    serde_json::Value::Object(entries.into_iter().collect())
}

/// `GET /api/v1/rtdatas[?dev_id=xxx&tag=&limit=&offset=&inst_id=]`：读取 lux 实时数据。
pub async fn rtdatas(
    State(st): State<AppState>,
    Query(q): Query<DevQuery>,
) -> Json<serde_json::Value> {
    let tag = q.tag.as_deref();
    // V2B-10：inst_id 归属过滤（dev2inst 归属表 = SampleSender 发送时登记，
    // 含 transform 派生点与采集设备）。未知实例 → 空设备集（空对象）。
    let inst_devices: Option<std::collections::HashSet<String>> = match q.inst_id.as_deref() {
        Some(inst) => match crate::db::dev_registry::devices_of(&st.lux, inst).await {
            Ok(devs) => Some(devs.into_iter().collect()),
            Err(e) => {
                tracing::warn!("[routes_rtdata] dev2inst 反查 {inst} 失败: {e}");
                Some(std::collections::HashSet::new())
            }
        },
        None => None,
    };
    let in_scope = |devid: &str| inst_devices.as_ref().is_none_or(|set| set.contains(devid));
    match q.dev_id.as_deref() {
        Some(dev_id) => {
            let data = if in_scope(dev_id) {
                hgetall(&st.rtdata_lux, &format!("rtdata:{dev_id}")).await
            } else {
                serde_json::Value::Object(Default::default())
            };
            Json(filter_dev(data, tag, q.limit, q.offset))
        }
        None => {
            let mut map = serde_json::Map::new();
            if let Ok(EmbeddedValue::Array(keys)) =
                st.rtdata_lux.execute_value("KEYS", &["rtdata:*"]).await
            {
                for k in keys {
                    let key = match &k {
                        EmbeddedValue::Bulk(b) => String::from_utf8_lossy(b).to_string(),
                        EmbeddedValue::Simple(s) => s.clone(),
                        _ => continue,
                    };
                    let dev = key.strip_prefix("rtdata:").unwrap_or(&key).to_string();
                    if !in_scope(&dev) {
                        continue;
                    }
                    let data = hgetall(&st.rtdata_lux, &key).await;
                    let filtered = filter_dev(data, tag, q.limit, q.offset);
                    map.insert(dev, filtered);
                }
            }
            Json(serde_json::Value::Object(map))
        }
    }
}

// ---------- V2B-16：总览 / 设备宫格摘要 ----------

/// 单设备摘要行（`GET /api/v1/rtdata/summary` 的 `devices[]` 元素）。
///
/// 形状由 [`summary_row_from`] 产出（纯函数，单测锁字段）；`online` 为**启发**：
/// 最后时间戳距今 ≤ `staleness_secs`（缺省 30）视为在线——rtdata runtime 无心跳
/// 概念，采集周期大于阈值的慢设备会被误判离线，前端可按模型 period 自行校正。
#[derive(Debug, Clone, serde::Serialize)]
pub struct DeviceSummary {
    /// 设备 ID。
    pub devid: String,
    /// 实时点位数（rtdata Hash field 数）。
    pub points: usize,
    /// 最后更新 Unix 秒（点集内最大 ts；无数据 None）。
    pub last_ts: Option<i64>,
    /// 在线启发（last_ts 距今 ≤ staleness_secs）。
    pub online: bool,
    /// 每点最新值（`{tag: value}`；值解析失败/非标量省略该点——摘要不做全量投递）。
    pub values: serde_json::Map<String, serde_json::Value>,
}

/// rtdata cell `[ts, localTime, value(, [quality])]` → `(unix 秒, 解析后的值)`。
///
/// ts 取 cell[0]（lux 秒）；value 为 cell[2] 原样（数字/布尔/字符串）。
fn cell_ts_value(cell: &serde_json::Value) -> Option<(i64, serde_json::Value)> {
    let arr = cell.as_array()?;
    let ts = arr.first().and_then(serde_json::Value::as_i64)?;
    let value = arr.get(2).cloned().unwrap_or(serde_json::Value::Null);
    Some((ts, value))
}

/// 由单设备 HGETALL 结果构建摘要行（纯函数；`now`/`staleness_secs` 注入便于测试）。
pub(crate) fn summary_row_from(
    devid: &str,
    data: &serde_json::Value,
    now: i64,
    staleness_secs: i64,
) -> DeviceSummary {
    let obj = data.as_object();
    let points = obj.map(serde_json::Map::len).unwrap_or(0);
    let mut last_ts: Option<i64> = None;
    let mut values = serde_json::Map::new();
    for (field, cell) in obj.into_iter().flatten() {
        // tag = field 末段（与 /rtdatas 的 tag_of 同口径；去 `<devid>.` 前缀）。
        let tag = field.split('.').next_back().unwrap_or(field).to_string();
        let Some((ts, value)) = cell_ts_value(cell) else {
            continue;
        };
        last_ts = Some(match last_ts {
            Some(prev) => prev.max(ts),
            None => ts,
        });
        // 非标量值不进摘要（对象/数组投给宫格只会撑大响应；cell 值是 lux 字符串
        // 解析产物，正常只有数字/布尔/字符串）。
        if value.is_number() || value.is_boolean() || value.is_string() {
            values.insert(tag, value);
        }
    }
    let online = last_ts.is_some_and(|ts| now - ts <= staleness_secs);
    DeviceSummary {
        devid: devid.to_string(),
        points,
        last_ts,
        online,
        values,
    }
}

/// `GET /api/v1/rtdata/summary?staleness=30`：每设备摘要（V2B-16，总览宫格）。
///
/// 缺省 `staleness_secs=30`（clamp [1, 86400]）；轻量端点——每设备只回点数/时间戳/
/// 值，不带 cell 三元组与质量位（全量仍走 `/rtdatas`）。
pub async fn summary(
    State(st): State<AppState>,
    Query(q): Query<SummaryQuery>,
) -> Json<serde_json::Value> {
    let staleness = q.staleness.unwrap_or(30).clamp(1, 86_400);
    let now = chrono::Utc::now().timestamp();
    let mut devices = Vec::new();
    if let Ok(EmbeddedValue::Array(keys)) = st.rtdata_lux.execute_value("KEYS", &["rtdata:*"]).await
    {
        for k in keys {
            let key = match &k {
                EmbeddedValue::Bulk(b) => String::from_utf8_lossy(b).to_string(),
                EmbeddedValue::Simple(s) => s.clone(),
                _ => continue,
            };
            let devid = key.strip_prefix("rtdata:").unwrap_or(&key).to_string();
            let data = hgetall(&st.rtdata_lux, &key).await;
            devices.push(
                serde_json::to_value(summary_row_from(&devid, &data, now, staleness))
                    .unwrap_or(serde_json::Value::Null),
            );
        }
    }
    devices.sort_by(|a, b| {
        a["devid"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["devid"].as_str().unwrap_or_default())
    });
    Json(serde_json::json!({ "devices": devices, "staleness_secs": staleness }))
}

/// `GET /api/v1/rtdata/summary` query。
#[derive(Deserialize, Default)]
pub struct SummaryQuery {
    /// 在线判定阈值秒（缺省 30，clamp [1,86400]）。
    pub staleness: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 构造一个 fake dev Object：field `<dev>.<tag>` → cell。
    fn dev_obj(dev: &str, tags: &[(&str, &str)]) -> serde_json::Value {
        let mut m = serde_json::Map::new();
        for (tag, val) in tags {
            m.insert(format!("{dev}.{tag}"), json!([0, "t", val]));
        }
        serde_json::Value::Object(m)
    }

    #[test]
    fn tag_of_takes_last_segment() {
        assert_eq!(tag_of("devA.temp"), "temp");
        assert_eq!(tag_of("devB.humidity_out"), "humidity_out");
        // devid 不含 '.' 时 field 可能无分隔——取原串。
        assert_eq!(tag_of("plainfield"), "plainfield");
    }

    #[test]
    fn filter_no_args_returns_unchanged() {
        let data = dev_obj("devA", &[("temp", "1"), ("humidity", "2")]);
        let got = filter_dev(data.clone(), None, None, None);
        assert_eq!(got, data, "无过滤条件原样返回");
    }

    #[test]
    fn filter_by_tag_keeps_matching_only() {
        let data = dev_obj(
            "devA",
            &[("temp", "1"), ("humidity", "2"), ("pressure", "3")],
        );
        // tag_of 取 field 末段：<dev>.<tag> → <tag>。"hum" 匹配 humidity，不匹配 temp/pressure。
        let got = filter_dev(data, Some("hum"), None, None);
        let fields: Vec<String> = got.as_object().unwrap().keys().cloned().collect();
        assert_eq!(fields, vec!["devA.humidity".to_string()]);
    }

    #[test]
    fn filter_limit_offset_slices_fields() {
        let data = dev_obj("devA", &[("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")]);
        // offset=1 limit=2 → 跳过 a，取 b、c（依赖 field 顺序稳定——serde_json Map 保留插入序）。
        let got = filter_dev(data, None, Some(2), Some(1));
        let fields: Vec<&String> = got.as_object().unwrap().keys().collect();
        assert_eq!(fields.len(), 2);
    }

    #[test]
    fn filter_offset_beyond_empty() {
        let data = dev_obj("devA", &[("a", "1")]);
        let got = filter_dev(data, None, None, Some(10));
        assert!(got.as_object().unwrap().is_empty(), "offset 超界返回空");
    }

    #[test]
    fn filter_combines_tag_and_limit() {
        let data = dev_obj(
            "devA",
            &[
                ("temp1", "1"),
                ("temp2", "2"),
                ("humid1", "3"),
                ("temp3", "4"),
            ],
        );
        // tag="temp" 匹配 temp1/temp2/temp3（3 条），limit=1 offset=1 → temp2。
        let got = filter_dev(data, Some("temp"), Some(1), Some(1));
        assert_eq!(got.as_object().unwrap().len(), 1);
    }

    // ===== V2B-16 summary =====

    use super::summary_row_from;

    /// 摘要行：点数/last_ts（取最大）/值抽取（去 dev 前缀）。
    #[test]
    fn summary_row_points_last_ts_and_values() {
        let data = serde_json::json!({
            "devA.temp": [1700, "10:00:00", "23.5"],
            "devA.hum": [1800, "10:00:01", "60"],
            "devA.state": [1600, "09:59:00", true]
        });
        let row = summary_row_from("devA", &data, 1800, 30);
        assert_eq!(row.devid, "devA");
        assert_eq!(row.points, 3);
        assert_eq!(row.last_ts, Some(1800), "last_ts 取点集最大");
        assert_eq!(row.values["hum"], serde_json::json!("60"));
        assert_eq!(row.values["temp"], serde_json::json!("23.5"));
        assert_eq!(row.values["state"], serde_json::json!(true));
        assert!(row.online, "now-last=0 ≤ 30");
    }

    /// 在线启发边界：staleness 恰好相等在线、超 1 秒离线；无数据恒离线。
    #[test]
    fn summary_row_online_heuristic_boundary() {
        let data = serde_json::json!({ "devA.temp": [1750, "t", "1"] });
        assert!(
            summary_row_from("devA", &data, 1780, 30).online,
            "恰 30s 在线"
        );
        assert!(
            !summary_row_from("devA", &data, 1781, 30).online,
            "31s > 30 离线"
        );
        let empty = summary_row_from("devA", &serde_json::json!({}), 1800, 30);
        assert_eq!(empty.points, 0);
        assert_eq!(empty.last_ts, None);
        assert!(!empty.online, "无数据不算在线");
    }

    /// 非标量值（理论不可达，防御）不进 values；坏 cell（缺 ts/非数组）跳过不 panic。
    #[test]
    fn summary_row_skips_bad_cells_and_nonscalar_values() {
        let data = serde_json::json!({
            "devA.bad": "not-a-cell",
            "devA.nots": [123, "t"],
            "devA.obj": [1800, "t", {"nested": true}],
            "devA.ok": [1800, "t", "42"]
        });
        let row = summary_row_from("devA", &data, 1800, 30);
        assert_eq!(row.points, 4, "points 数 field 数，与值解析无关");
        assert_eq!(row.values.len(), 1, "{:?}", row.values);
        assert_eq!(row.values["ok"], serde_json::json!("42"));
    }
}
