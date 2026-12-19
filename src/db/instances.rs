//! lux Hash `instances` 的类型化访问层（P2-2，2026-12-19 死代码/耦合审查）。
//!
//! 此前 `instances` 是全仓裸 lux 访问最多的一张表：api（`routes_inst` 9 处、
//! `routes_device` 4 处、`routes_sys` 1 处）、`model::store`（解绑级联）、
//! `model::migrate`（迁移改写）、`lua_north::compat`（默认北向实例）、
//! `lua_core::reload`（热加载）、`self_monitor`（名册）、`lib.rs`（auto_start）
//! ——同一个「HGETALL → 扁平数组 → 逐对解析」循环写了 8 遍，坏值容错口径
//! 各处不一。本模块收拢为：
//!
//! - [`get_raw`] / [`list_raw`]：原始 JSON 文本（Value 级改写与脱敏需要原文）；
//! - [`get`] / [`list`]：反序列化为 `InstConfig`，坏条目跳过并 warn（装载路径
//!   容错，与既有实现一致）；
//! - [`set_raw`] / [`delete`]：写入/删除（`set_raw` 不做校验——REST 入口自己
//!   校验过，迁移改写也要原样回写）；
//! - [`unbind_device`]：设备删除级联——从所有实例的 `devices[]` 移除该 devid
//!   并回写（原 `model::store::unbind_from_instances`，属跨表级联，移到此处）。
//!
//! 不在本模块放 REST 脱敏（`redact_inst_map` 留在 api——它依赖 AppState 口径
//! 的 password 字段白名单，属展示层职责）。

use crate::error::RsIotError;
use crate::types::InstConfig;
use lux::EmbeddedClient;

/// lux Hash key。
const KEY: &str = "instances";

/// `HGET instances <inst_id>` → 原始 JSON 文本；缺席/空 → `None`。
pub async fn get_raw(c: &EmbeddedClient, inst_id: &str) -> Result<Option<String>, RsIotError> {
    let v = c.execute_value("HGET", &[KEY, inst_id]).await?;
    Ok(match v {
        lux::EmbeddedValue::Nil => None,
        other => {
            let s = crate::db::str_from_value(&other);
            (!s.is_empty()).then_some(s)
        }
    })
}

/// `HSET instances <inst_id> <raw>`。
pub async fn set_raw(c: &EmbeddedClient, inst_id: &str, raw: &str) -> Result<(), RsIotError> {
    crate::db::execute_write(c, "HSET", &[KEY, inst_id, raw]).await
}

/// `HDEL instances <inst_id>`。
pub async fn delete(c: &EmbeddedClient, inst_id: &str) -> Result<(), RsIotError> {
    crate::db::execute_write(c, "HDEL", &[KEY, inst_id]).await
}

/// 全表原始文本对 `(inst_id, raw)`（lux 无序；调用方需要顺序自己 sort）。
pub async fn list_raw(c: &EmbeddedClient) -> Result<Vec<(String, String)>, RsIotError> {
    let v = c.execute_value("HGETALL", &[KEY]).await?;
    let lux::EmbeddedValue::Array(arr) = v else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len() / 2);
    let mut i = 0;
    while i + 1 < arr.len() {
        let inst_id = crate::db::str_from_value(&arr[i]);
        let raw = crate::db::str_from_value(&arr[i + 1]);
        if !inst_id.is_empty() {
            out.push((inst_id, raw));
        }
        i += 2;
    }
    Ok(out)
}

/// 单条 → `InstConfig`。
pub async fn get(c: &EmbeddedClient, inst_id: &str) -> Result<Option<InstConfig>, RsIotError> {
    match get_raw(c, inst_id).await? {
        Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
        None => Ok(None),
    }
}

/// 全表 → `Vec<(inst_id, InstConfig)>`；坏条目跳过并 warn（不阻断整表）。
pub async fn list(c: &EmbeddedClient) -> Result<Vec<(String, InstConfig)>, RsIotError> {
    Ok(list_with_errors(c)
        .await?
        .into_iter()
        .filter_map(|(id, r)| r.ok().map(|cfg| (id, cfg)))
        .collect())
}

/// 全表 → `(inst_id, Result<InstConfig, serde_json::Error>)`：调用方需要区分
/// 「旧内联形态需迁移」与普通坏条目时用（`lib.rs` auto_start 装载给迁移强提示）。
pub async fn list_with_errors(
    c: &EmbeddedClient,
) -> Result<Vec<(String, Result<InstConfig, serde_json::Error>)>, RsIotError> {
    let mut out = Vec::new();
    for (inst_id, raw) in list_raw(c).await? {
        out.push((inst_id, serde_json::from_str::<InstConfig>(&raw)));
    }
    Ok(out)
}

/// 设备删除级联：从所有实例的 `devices[]` 移除 `devid` 并回写。无 `devices`
/// 字段的实例（luaNorth 等）与坏值条目不动。返回改写的实例数。
pub async fn unbind_device(c: &EmbeddedClient, devid: &str) -> Result<usize, RsIotError> {
    let pairs = list_raw(c).await?;
    let mut n = 0usize;
    for (inst_id, raw) in pairs {
        let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue; // 坏值容错（同 migrate 口径）
        };
        let Some(devs) = json.get_mut("devices").and_then(|d| d.as_array_mut()) else {
            continue;
        };
        let before = devs.len();
        devs.retain(|d| d.get("devid").and_then(|x| x.as_str()) != Some(devid));
        if devs.len() != before {
            let rewritten = serde_json::to_string(&json)?;
            set_raw(c, &inst_id, &rewritten).await?;
            n += 1;
            tracing::info!("[instances] 实例 {inst_id} 已解绑设备 {devid}（设备删除级联）");
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 唯一临时 data_dir（照 secrets::tests 模式；handle forget 保活）。
    async fn test_client(tag: &str) -> EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("instances-{tag}-{}", std::process::id()))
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
        let client = handle.client();
        std::mem::forget(handle);
        client
    }

    fn inst(inst_id: &str, devices: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "inst_id": inst_id,
            "inst_name": inst_id,
            "app_code": "dataSim",
            "app_type": "south",
            "auto_start": false,
            "app_config": {},
            "devices": devices.iter().map(|d| serde_json::json!({"devid": d, "bind": {}})).collect::<Vec<_>>(),
            "host_kind": "builtin",
        })
    }

    #[tokio::test]
    async fn roundtrip_get_set_delete_and_list_skips_bad_entries() {
        let c = test_client("roundtrip").await;
        assert!(get_raw(&c, "i1").await.unwrap().is_none());

        set_raw(&c, "i1", &inst("i1", &["d1"]).to_string())
            .await
            .unwrap();
        set_raw(&c, "bad", "not json").await.unwrap();

        let got = get(&c, "i1").await.unwrap().expect("i1 存在");
        assert_eq!(got.inst_id.as_str(), "i1");
        assert_eq!(got.devices.len(), 1);

        // list：坏条目跳过，好条目保留
        let all = list(&c).await.unwrap();
        assert_eq!(all.len(), 1, "坏条目必须跳过：{all:?}");
        // list_raw：原文保留（Value 级改写需要）
        assert_eq!(list_raw(&c).await.unwrap().len(), 2);

        delete(&c, "i1").await.unwrap();
        assert!(get_raw(&c, "i1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn unbind_device_rewrites_only_instances_that_reference_it() {
        let c = test_client("unbind").await;
        set_raw(&c, "a", &inst("a", &["d1", "d2"]).to_string())
            .await
            .unwrap();
        set_raw(&c, "b", &inst("b", &["d9"]).to_string())
            .await
            .unwrap();
        // 无 devices 字段（luaNorth 形态）——不动
        set_raw(&c, "north", r#"{"inst_id":"north","app_code":"luaNorth"}"#)
            .await
            .unwrap();
        // 坏值——不动
        set_raw(&c, "broken", "not json").await.unwrap();

        let n = unbind_device(&c, "d1").await.unwrap();
        assert_eq!(n, 1, "只有 a 引用 d1");
        let a = get(&c, "a").await.unwrap().expect("a");
        assert_eq!(a.devices.len(), 1);
        assert_eq!(a.devices[0].devid, "d2");
        let b = get(&c, "b").await.unwrap().expect("b");
        assert_eq!(b.devices.len(), 1, "b 不引用 d1，不得改写");
        assert_eq!(
            get_raw(&c, "north").await.unwrap().unwrap(),
            r#"{"inst_id":"north","app_code":"luaNorth"}"#
        );
        assert_eq!(get_raw(&c, "broken").await.unwrap().unwrap(), "not json");
    }
}
