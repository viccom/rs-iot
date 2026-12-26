//! 设备模型平台**主动拉取**（V2G-G7 方案 A）：目录浏览 + 拉取 bundle。
//!
//! 与 `sync.rs`（入站 apply/adopt）互补：本模块让网关侧自助选型——`catalog`
//! 代理平台 `GET /sync/catalog` 列投影可见型号，`pull` 拉平台 `GET /sync/bundle`
//! 并交给既有 [`crate::model::sync::apply_bundle`] 落库（复用 schema/哈希/幂等全套校验）。
//!
//! 出站走 `lua-http` 的 reqwest 栈（与 Lua 商店 G6 同源），故整模块 `lua-http` 门控。
//! 平台是只读型号库，本模块不写回平台（平台不感知网关状态）。

use crate::model::sync;
use lux::EmbeddedClient;
use serde::Serialize;
use std::path::PathBuf;

/// 目录条目（`GET /devmodel/catalog` 输出；平台 `sync/catalog` 投影 + 本地已装标注）。
#[derive(Debug, Clone, Serialize)]
pub struct CatalogItem {
    /// 平台型号编码（`<model_code>`）。
    pub model_code: String,
    /// 平台模型 id（`<model_code>@<revision>`）。
    pub model_id: String,
    /// 年款版本号（型号内单调递增）。
    pub revision: u64,
    /// 厂商 id。
    pub vendor_id: String,
    /// 厂商显示名。
    pub vendor: String,
    /// 品类 id。
    pub category_id: String,
    /// 品类显示名。
    pub category: String,
    /// 型号编号（厂商侧）。
    pub model_no: String,
    /// 型号名称（可选）。
    pub name: Option<String>,
    /// 型号描述（可选）。
    pub desc: Option<String>,
    /// 投影点数（`content.tags`）。
    pub points: usize,
    /// 本地是否已托管该 `model_id`（消费方按本地 `sync/status` 比对；平台不感知）。
    pub synced: bool,
}

/// 目录浏览结果。
#[derive(Debug, Clone, Serialize)]
pub struct CatalogListing {
    /// 投影标识（`name@version`）。
    pub projection: String,
    /// 投影 output_schema（消费方按此拒绝不认识的新版本）。
    pub schema: u64,
    /// 目录条目（投影可见型号）。
    pub items: Vec<CatalogItem>,
}

/// 出站错误（REST 据此映射状态码）。
#[derive(Debug)]
pub enum PlatformError {
    /// 平台不可达 / 非 2xx（502 `catalog_unreachable`）。
    Unreachable(String),
    /// 缺 URL 配置（400 `catalog_invalid`）。
    Invalid(String),
    /// 平台返回体非法（502 `platform_invalid`）。
    InvalidBody(String),
}

/// 拉取平台目录（`GET {base}/api/v1/sync/catalog?projection=...`）。
///
/// `base` 是平台基址（如 `https://models.px.metme.top`）；内部拼 `/api/v1/sync/catalog`。
/// `local_managed` = 本地已托管 `model_id` 集合（来自 [`sync::status`]）——用于标 `synced`。
#[cfg(feature = "lua-http")]
pub async fn fetch_catalog(
    base: &str,
    projection: &str,
    token: Option<String>,
    local_managed: &std::collections::HashSet<String>,
) -> Result<CatalogListing, PlatformError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| PlatformError::Invalid(format!("构建 HTTP client 失败: {e}")))?;
    let url = format!(
        "{}/api/v1/sync/catalog?projection={}",
        base.trim_end_matches('/'),
        urlencode(projection)
    );
    let mut req = client.get(&url);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| PlatformError::Unreachable(format!("GET {url}: {e}")))?;
    if !resp.status().is_success() {
        return Err(PlatformError::Unreachable(format!(
            "GET {url}: HTTP {}",
            resp.status()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| PlatformError::Unreachable(format!("GET {url} 读响应体: {e}")))?;
    parse_catalog(&bytes, local_managed)
}

/// 解析平台目录响应 + 标注 `synced`（纯函数，便于测试）。
pub fn parse_catalog(
    bytes: &[u8],
    local_managed: &std::collections::HashSet<String>,
) -> Result<CatalogListing, PlatformError> {
    let v: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| PlatformError::InvalidBody(format!("平台目录 JSON 非法: {e}")))?;
    let projection = v
        .get("projection")
        .and_then(|x| x.as_str())
        .ok_or_else(|| PlatformError::InvalidBody("目录缺 projection".into()))?
        .to_string();
    let schema = v.get("schema").and_then(|x| x.as_u64()).unwrap_or(0);
    let items_raw = v
        .get("items")
        .and_then(|x| x.as_array())
        .ok_or_else(|| PlatformError::InvalidBody("目录缺 items 数组".into()))?;
    let mut items = Vec::with_capacity(items_raw.len());
    for it in items_raw {
        let model_id = it
            .get("model_id")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        items.push(CatalogItem {
            model_code: str_field(it, "model_code"),
            synced: local_managed.contains(&model_id),
            model_id,
            revision: it.get("revision").and_then(|x| x.as_u64()).unwrap_or(0),
            vendor_id: str_field(it, "vendor_id"),
            vendor: str_field(it, "vendor"),
            category_id: str_field(it, "category_id"),
            category: str_field(it, "category"),
            model_no: str_field(it, "model_no"),
            name: it.get("name").and_then(|x| x.as_str()).map(str::to_string),
            desc: it.get("desc").and_then(|x| x.as_str()).map(str::to_string),
            points: it.get("points").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
        });
    }
    Ok(CatalogListing {
        projection,
        schema,
        items,
    })
}

fn str_field(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string()
}

/// 极简 percent 编码（projection 值含 `@`，需转义为 `%40`）。
#[cfg(any(feature = "lua-http", test))]
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 拉取平台 bundle（`GET {base}/api/v1/sync/bundle?projection=...&models=...`）。
///
/// `models` 为空 = 全量（平台侧默认取每型号最高已发布版本）。返回原始 envelope JSON，
/// 由调用方交给 [`sync::apply_bundle`] 落库（**不在此解析/改写**，保持契约哈希口径）。
#[cfg(feature = "lua-http")]
pub async fn fetch_bundle(
    base: &str,
    projection: &str,
    models: &[String],
    include_retired: bool,
    token: Option<String>,
) -> Result<serde_json::Value, PlatformError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| PlatformError::Invalid(format!("构建 HTTP client 失败: {e}")))?;
    let mut url = format!(
        "{}/api/v1/sync/bundle?projection={}",
        base.trim_end_matches('/'),
        urlencode(projection)
    );
    if !models.is_empty() {
        let joined = models
            .iter()
            .map(|m| urlencode(m))
            .collect::<Vec<_>>()
            .join(",");
        url.push_str(&format!("&models={joined}"));
    }
    if include_retired {
        url.push_str("&include_retired=true");
    }
    let mut req = client.get(&url);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| PlatformError::Unreachable(format!("GET {url}: {e}")))?;
    if !resp.status().is_success() {
        return Err(PlatformError::Unreachable(format!(
            "GET {url}: HTTP {}",
            resp.status()
        )));
    }
    resp.json::<serde_json::Value>()
        .await
        .map_err(|e| PlatformError::InvalidBody(format!("bundle JSON 非法: {e}")))
}

/// 本地已托管 `model_id` 集合（供 `synced` 标注）。
pub async fn local_managed_ids(c: &EmbeddedClient) -> HashSet<String> {
    sync::status(c)
        .await
        .map(|models| models.into_iter().map(|m| m.model_id).collect())
        .unwrap_or_default()
}

use std::collections::HashSet;

/// 脚本目录根（与 sync 一致；当前未用，保留签名占位供将来缓存）。
#[allow(dead_code)]
pub fn scripts_root(_root: &PathBuf) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_catalog_marks_synced_and_reads_fields() {
        let body = r#"{"projection":"rs-iot-edge@3","schema":1,"items":[
            {"model_code":"acme-dtz341","model_id":"acme-dtz341@2","revision":2,
             "vendor_id":"acme","vendor":"ACME","category_id":"meter","category":"电表",
             "model_no":"DTZ341","name":"三相电表","desc":"d","points":20},
            {"model_code":"acme-x","model_id":"acme-x@1","revision":1,
             "vendor_id":"acme","vendor":"ACME","category_id":"meter","category":"电表",
             "model_no":"X","name":null,"desc":null,"points":3}
        ]}"#
        .as_bytes();
        let managed: HashSet<String> = ["acme-dtz341@2".to_string()].into_iter().collect();
        let listing = parse_catalog(body, &managed).unwrap();
        assert_eq!(listing.projection, "rs-iot-edge@3");
        assert_eq!(listing.schema, 1);
        assert_eq!(listing.items.len(), 2);
        assert!(listing.items[0].synced, "已托管标 synced");
        assert_eq!(listing.items[0].points, 20);
        assert!(!listing.items[1].synced);
        assert_eq!(listing.items[1].name, None);
    }

    #[test]
    fn parse_catalog_rejects_missing_items() {
        assert!(matches!(
            parse_catalog(br#"{"projection":"x@1"}"#, &HashSet::new()),
            Err(PlatformError::InvalidBody(_))
        ));
    }

    #[test]
    fn urlencode_escapes_at_sign() {
        assert_eq!(urlencode("rs-iot-edge@3"), "rs-iot-edge%403");
    }
}
