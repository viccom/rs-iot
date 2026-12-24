//! 目录索引 `index.json` schema v1 的消费端解析与选择。

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use super::{is_sha256_hex, split_package_id, PackageError};

/// 目录索引（未知字段忽略）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CatalogIndex {
    pub(crate) schema: u32,
    #[serde(default)]
    pub(crate) channel: String,
    #[serde(default)]
    pub(crate) catalog_version: Option<serde_json::Value>,
    #[serde(default)]
    pub(crate) generated_at: Option<serde_json::Value>,
    #[serde(default)]
    pub(crate) packages: Vec<IndexPackage>,
}

/// 索引中的单版本条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct IndexPackage {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) channel: String,
    pub(crate) manifest_sha256: String,
    pub(crate) artifact_sha256: String,
    #[serde(default)]
    pub(crate) size: u64,
    #[serde(default)]
    pub(crate) roles: Vec<String>,
    #[serde(default = "default_api_ver")]
    pub(crate) api_ver: u32,
    #[serde(default)]
    pub(crate) api_ver_max: Option<u32>,
    #[serde(default)]
    pub(crate) stdlib: Option<String>,
    #[serde(default)]
    pub(crate) features: Vec<String>,
    #[serde(default)]
    pub(crate) published_at: Option<serde_json::Value>,
}

fn default_api_ver() -> u32 {
    1
}

/// 解析并校验索引结构（不验签；调用方先验签再调用）。
pub(crate) fn parse(bytes: &[u8]) -> Result<CatalogIndex, PackageError> {
    let index: CatalogIndex = serde_json::from_slice(bytes).map_err(|e| {
        PackageError::bad_gateway("catalog_invalid", format!("index.json 非法: {e}"))
    })?;
    validate(&index)?;
    Ok(index)
}

fn validate(index: &CatalogIndex) -> Result<(), PackageError> {
    if index.schema != 1 {
        return Err(PackageError::bad_gateway(
            "unsupported_index_schema",
            format!("index schema={}，消费端只支持 1", index.schema),
        ));
    }
    let mut seen = BTreeSet::new();
    for pkg in &index.packages {
        if split_package_id(&pkg.id).is_none() {
            return Err(PackageError::bad_gateway(
                "catalog_invalid",
                format!("index 条目 id={:?} 非法", pkg.id),
            ));
        }
        if semver::Version::parse(&pkg.version).is_err() {
            return Err(PackageError::bad_gateway(
                "catalog_invalid",
                format!("index 条目 {} version={:?} 非 SemVer", pkg.id, pkg.version),
            ));
        }
        if !is_sha256_hex(&pkg.manifest_sha256) || !is_sha256_hex(&pkg.artifact_sha256) {
            return Err(PackageError::bad_gateway(
                "catalog_invalid",
                format!("index 条目 {} 哈希字段非法", pkg.id),
            ));
        }
        if pkg.channel.trim().is_empty() {
            return Err(PackageError::bad_gateway(
                "catalog_invalid",
                format!("index 条目 {} channel 为空", pkg.id),
            ));
        }
        if !seen.insert(format!("{}@{}", pkg.id, pkg.version)) {
            return Err(PackageError::bad_gateway(
                "catalog_invalid",
                format!("index 重复条目 {}@{}", pkg.id, pkg.version),
            ));
        }
    }
    Ok(())
}

/// 在指定 channel 中选最高版本。
#[cfg(feature = "lua-http")]
pub(crate) fn latest_in_channel<'a>(
    index: &'a CatalogIndex,
    id: &str,
    channel: &str,
) -> Option<&'a IndexPackage> {
    index
        .packages
        .iter()
        .filter(|pkg| pkg.id == id && pkg.channel == channel)
        .filter_map(|pkg| {
            semver::Version::parse(&pkg.version)
                .ok()
                .map(|version| (version, pkg))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, pkg)| pkg)
}

/// 精确查找 `id@version`。
pub(crate) fn exact<'a>(
    index: &'a CatalogIndex,
    id: &str,
    version: &str,
) -> Option<&'a IndexPackage> {
    index
        .packages
        .iter()
        .find(|pkg| pkg.id == id && pkg.version == version)
}

/// 一个 id 在索引中的最高版本（不限 channel，bundle 导入用）。
pub(crate) fn latest<'a>(index: &'a CatalogIndex, id: &str) -> Option<&'a IndexPackage> {
    index
        .packages
        .iter()
        .filter(|pkg| pkg.id == id)
        .filter_map(|pkg| {
            semver::Version::parse(&pkg.version)
                .ok()
                .map(|version| (version, pkg))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, pkg)| pkg)
}

/// 索引中的全部包 id（去重、排序）。
pub(crate) fn all_ids(index: &CatalogIndex) -> Vec<String> {
    let mut ids: Vec<String> = index.packages.iter().map(|pkg| pkg.id.clone()).collect();
    ids.sort();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> CatalogIndex {
        let json = serde_json::json!({
          "schema": 1,
          "channel": "stable",
          "packages": [
            {"id":"acme/demo","kind":"script","version":"1.0.0","channel":"stable","manifest_sha256":"a".repeat(64),"artifact_sha256":"b".repeat(64),"roles":["collector"]},
            {"id":"acme/demo","kind":"script","version":"1.2.0","channel":"stable","manifest_sha256":"c".repeat(64),"artifact_sha256":"d".repeat(64),"roles":["collector"]},
            {"id":"acme/demo","kind":"script","version":"1.3.0-beta.1","channel":"beta","manifest_sha256":"e".repeat(64),"artifact_sha256":"f".repeat(64),"roles":["collector"]}
          ]
        });
        parse(&serde_json::to_vec(&json).unwrap()).unwrap()
    }

    #[cfg(feature = "lua-http")]
    #[test]
    fn parses_and_selects_latest_per_channel() {
        let idx = index();
        assert_eq!(
            latest_in_channel(&idx, "acme/demo", "stable")
                .unwrap()
                .version,
            "1.2.0"
        );
        assert_eq!(
            latest_in_channel(&idx, "acme/demo", "beta")
                .unwrap()
                .version,
            "1.3.0-beta.1"
        );
        assert_eq!(exact(&idx, "acme/demo", "1.0.0").unwrap().version, "1.0.0");
        assert!(latest_in_channel(&idx, "acme/demo", "nightly").is_none());
        assert_eq!(all_ids(&idx), vec!["acme/demo"]);
    }

    #[test]
    fn rejects_bad_schema_duplicates_and_hashes() {
        let mut idx = index();
        idx.schema = 2;
        assert_eq!(validate(&idx).unwrap_err().code, "unsupported_index_schema");
        let mut idx = index();
        idx.packages.push(idx.packages[0].clone());
        assert_eq!(validate(&idx).unwrap_err().code, "catalog_invalid");
        let mut idx = index();
        idx.packages[0].artifact_sha256 = "xyz".into();
        assert_eq!(validate(&idx).unwrap_err().code, "catalog_invalid");
    }

    #[test]
    fn accepts_integer_or_string_timestamps() {
        let json = serde_json::json!({
          "schema": 1,
          "channel": "stable",
          "generated_at": 1798095223,
          "catalog_version": "2026-12-24T06:53:43Z",
          "packages": [{
            "id":"acme/demo","kind":"script","version":"1.0.0","channel":"stable",
            "manifest_sha256":"a".repeat(64),"artifact_sha256":"b".repeat(64),
            "roles":["collector"],"published_at":1798095223
          }]
        });
        parse(&serde_json::to_vec(&json).unwrap()).unwrap();
    }
}
