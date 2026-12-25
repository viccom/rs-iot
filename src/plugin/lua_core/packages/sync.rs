//! 在线目录同步（`lua-http`）：拉取签名索引、解析目标、逐包安装。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::index::{self, CatalogIndex, IndexPackage};
use super::install;
use super::manifest::{self, HostCaps};
use super::sidecar::{self, Sidecar};
use super::signature;
use super::{
    install_name_for, sha256_hex, InstallMeta, PackageError, PackageSource, PackageTrust,
    MAX_ARCHIVE_BYTES,
};

/// 同步模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncMode {
    /// 已安装包保持当前版本；未安装包取 channel 最新。
    Pin,
    /// 已安装包升级到 channel 最新兼容版本。
    Latest,
}

/// 同步请求（catalog_token 已由 route 捕获进 fetch 闭包，不进入本结构）。
#[derive(Debug, Clone)]
pub(crate) struct SyncRequest {
    pub(crate) catalog_url: String,
    pub(crate) channel: String,
    pub(crate) packages: Vec<String>,
    pub(crate) mode: SyncMode,
    pub(crate) dry_run: bool,
    pub(crate) overwrite_modified: bool,
    /// 允许的 publisher 白名单（来自目录 trust 条目；空 = 不限制）。
    pub(crate) allowed_publishers: Vec<String>,
}

impl SyncRequest {
    pub(crate) fn channel(&self) -> &str {
        if self.channel.is_empty() {
            "stable"
        } else {
            &self.channel
        }
    }
}

/// 一条将应用/已应用的变更。
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct SyncChange {
    pub(crate) install_name: String,
    pub(crate) id: String,
    pub(crate) from: Option<String>,
    pub(crate) to: String,
}

/// 跳过项。
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct SyncSkip {
    pub(crate) install_name: String,
    pub(crate) id: String,
    pub(crate) version: Option<String>,
    pub(crate) reason: String,
    pub(crate) message: String,
}

/// 失败项。
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct SyncFailure {
    pub(crate) install_name: String,
    pub(crate) id: String,
    pub(crate) version: Option<String>,
    pub(crate) code: String,
    pub(crate) message: String,
}

/// 同步结果（dry_run 时 applied 语义为 would_apply）。
#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct SyncOutcome {
    pub(crate) applied: Vec<SyncChange>,
    pub(crate) skipped: Vec<SyncSkip>,
    pub(crate) failed: Vec<SyncFailure>,
    pub(crate) warnings: Vec<String>,
}

// ---------- 目录浏览（V2G-G6：只读投影，不安装） ----------

/// 目录一条（每 id 取 channel 内最高版本），供市场页浏览。
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct CatalogEntry {
    /// 包 id（`<publisher>/<name>`）。
    pub(crate) id: String,
    /// publisher（id 前缀）。
    pub(crate) publisher: String,
    pub(crate) kind: String,
    pub(crate) version: String,
    pub(crate) channel: String,
    pub(crate) roles: Vec<String>,
    pub(crate) size: u64,
    /// 该 id 在本地是否已安装。
    pub(crate) installed: bool,
    /// 已安装版本（未装 → `null`）。
    pub(crate) installed_version: Option<String>,
    /// publisher 是否在信任白名单内（白名单为空 = 不限制 → true）。
    /// `false` = 前端置灰并说明原因（安装会被 `publisher_not_allowed` 拒）。
    pub(crate) allowed: bool,
}

/// 目录浏览结果。
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct CatalogListing {
    pub(crate) channel: String,
    pub(crate) generated_at: Option<serde_json::Value>,
    pub(crate) items: Vec<CatalogEntry>,
}

/// 目录浏览请求（`catalog_token` 已由 route 捕获进 fetch 闭包）。
#[derive(Debug, Clone)]
pub(crate) struct CatalogRequest {
    pub(crate) catalog_url: String,
    pub(crate) channel: String,
    /// publisher 白名单（来自目录 trust 条目；空 = 不限制）。
    pub(crate) allowed_publishers: Vec<String>,
}

/// 生产入口：reqwest + 可选 Bearer token。
#[cfg(feature = "lua-http")]
pub(crate) async fn fetch_catalog(
    scripts_root: &Path,
    request: CatalogRequest,
    keys: &[[u8; 32]],
    token: Option<String>,
) -> Result<CatalogListing, PackageError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| PackageError::internal(format!("构建 HTTP client 失败: {e}")))?;
    let fetch = move |url: String| {
        let client = client.clone();
        let token = token.clone();
        async move {
            let mut req = client.get(&url);
            if let Some(token) = token {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.map_err(|e| format!("GET {url}: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("GET {url}: HTTP {}", resp.status()));
            }
            resp.bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| format!("GET {url} 读响应体: {e}"))
        }
    };
    fetch_catalog_with_fetcher(scripts_root, &request, keys, fetch).await
}

/// 可注入 fetcher 的目录浏览主体（测试用本地目录映射，生产用 reqwest）。
///
/// 只拉 `index.json` + 验签，**不下载 artifact**——纯只读投影。每 id 取 channel 内
/// 最高版本（`index::latest_in_channel`），标 `installed`/`allowed` 供前端展示。
pub(crate) async fn fetch_catalog_with_fetcher<F, Fut>(
    scripts_root: &Path,
    request: &CatalogRequest,
    keys: &[[u8; 32]],
    fetch: F,
) -> Result<CatalogListing, PackageError>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, String>>,
{
    let base = request.catalog_url.trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err(PackageError::bad_request(
            "catalog_invalid",
            "catalog_url 必须是 http/https 地址",
        ));
    }
    let channel = if request.channel.is_empty() {
        "stable".to_string()
    } else {
        request.channel.clone()
    };
    if channel != "stable" && channel != "beta" {
        return Err(PackageError::bad_request(
            "catalog_invalid",
            format!("channel={channel:?} 只支持 stable/beta"),
        ));
    }
    let index_url = format!("{base}/index.json?channel={channel}");
    let sig_url = format!("{base}/index.json.sig?channel={channel}");
    let index_bytes = fetch(index_url).await.map_err(|e| {
        PackageError::bad_gateway("catalog_unreachable", format!("拉取 index.json 失败: {e}"))
    })?;
    let sig_bytes = fetch(sig_url).await.map_err(|e| {
        PackageError::bad_gateway(
            "catalog_unreachable",
            format!("拉取 index.json.sig 失败: {e}"),
        )
    })?;
    signature::verify_bytes(&index_bytes, &sig_bytes, keys)?;
    let catalog = index::parse(&index_bytes)?;

    let installed = installed_map(scripts_root);
    let allow = |publisher: &str| {
        request.allowed_publishers.is_empty()
            || request.allowed_publishers.iter().any(|p| p == publisher)
    };
    // 每 id 取 channel 内最高版本。
    let mut by_id: BTreeMap<String, &IndexPackage> = BTreeMap::new();
    for pkg in &catalog.packages {
        if pkg.channel != channel {
            continue;
        }
        match by_id.get(&pkg.id) {
            Some(existing) if semver_ge(&existing.version, &pkg.version) => {}
            _ => {
                by_id.insert(pkg.id.clone(), pkg);
            }
        }
    }
    let items = by_id
        .into_values()
        .map(|pkg| {
            let publisher = publisher_of(&pkg.id).to_string();
            let side = installed.get(&pkg.id);
            CatalogEntry {
                id: pkg.id.clone(),
                allowed: allow(&publisher),
                publisher,
                kind: pkg.kind.clone(),
                version: pkg.version.clone(),
                channel: pkg.channel.clone(),
                roles: pkg.roles.clone(),
                size: pkg.size,
                installed: side.is_some(),
                installed_version: side.map(|s| s.version.clone()),
            }
        })
        .collect();
    Ok(CatalogListing {
        channel,
        generated_at: catalog.generated_at.clone(),
        items,
    })
}

/// `a >= b`（SemVer；解析失败按字符串兜底）。
fn semver_ge(a: &str, b: &str) -> bool {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(va), Ok(vb)) => va >= vb,
        _ => a >= b,
    }
}

/// 生产入口：reqwest + 可选 Bearer token。
pub(crate) async fn sync_packages(
    scripts_root: &Path,
    request: SyncRequest,
    keys: &[[u8; 32]],
    cache_versions: usize,
    token: Option<String>,
) -> Result<SyncOutcome, PackageError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| PackageError::internal(format!("构建 HTTP client 失败: {e}")))?;
    let fetch = move |url: String| {
        let client = client.clone();
        let token = token.clone();
        async move {
            let mut req = client.get(&url);
            if let Some(token) = token {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.map_err(|e| format!("GET {url}: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("GET {url}: HTTP {}", resp.status()));
            }
            resp.bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| format!("GET {url} 读响应体: {e}"))
        }
    };
    sync_with_fetcher(scripts_root, &request, keys, cache_versions, fetch).await
}

/// 可注入 fetcher 的同步主体（测试用本地目录映射，生产用 reqwest）。
pub(crate) async fn sync_with_fetcher<F, Fut>(
    scripts_root: &Path,
    request: &SyncRequest,
    keys: &[[u8; 32]],
    cache_versions: usize,
    fetch: F,
) -> Result<SyncOutcome, PackageError>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, String>>,
{
    let base = request.catalog_url.trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err(PackageError::bad_request(
            "catalog_invalid",
            "catalog_url 必须是 http/https 地址",
        ));
    }
    let channel = request.channel();
    if channel != "stable" && channel != "beta" {
        return Err(PackageError::bad_request(
            "catalog_invalid",
            format!("channel={channel:?} 只支持 stable/beta"),
        ));
    }
    let index_url = format!("{base}/index.json?channel={channel}");
    let sig_url = format!("{base}/index.json.sig?channel={channel}");
    let index_bytes = fetch(index_url).await.map_err(|e| {
        PackageError::bad_gateway("catalog_unreachable", format!("拉取 index.json 失败: {e}"))
    })?;
    let sig_bytes = fetch(sig_url).await.map_err(|e| {
        PackageError::bad_gateway(
            "catalog_unreachable",
            format!("拉取 index.json.sig 失败: {e}"),
        )
    })?;
    signature::verify_bytes(&index_bytes, &sig_bytes, keys)?;
    let catalog = index::parse(&index_bytes)?;
    let caps = HostCaps::current(scripts_root);
    let installed = installed_map(scripts_root);
    let mut outcome = SyncOutcome::default();
    let mut seen_targets = BTreeSet::new();

    let targets = resolve_targets(request, &catalog, &installed, &mut outcome);
    if !request.allowed_publishers.is_empty() {
        if let Some(bad) = targets.iter().find(|target| {
            !request
                .allowed_publishers
                .iter()
                .any(|publisher| publisher == publisher_of(&target.pkg.id))
        }) {
            return Err(PackageError::bad_request(
                "publisher_not_allowed",
                format!(
                    "目录信任条目不接受 publisher {:?}（允许: {}）",
                    publisher_of(&bad.pkg.id),
                    request.allowed_publishers.join(",")
                ),
            ));
        }
    }
    for target in targets {
        if !seen_targets.insert(format!("{}@{}", target.pkg.id, target.pkg.version)) {
            continue;
        }
        let install_name =
            install_name_for(&target.pkg.id).unwrap_or_else(|| target.pkg.id.clone());
        match prepare(scripts_root, &target, request.overwrite_modified, &caps) {
            Prepare::Skip(skip) => outcome.skipped.push(skip),
            Prepare::Fail(failure) => outcome.failed.push(failure),
            Prepare::Apply { warnings } => {
                outcome
                    .warnings
                    .extend(warnings.into_iter().map(|w| format!("{install_name}: {w}")));
                if request.dry_run {
                    outcome.applied.push(SyncChange {
                        install_name,
                        id: target.pkg.id,
                        from: target.from,
                        to: target.pkg.version,
                    });
                    continue;
                }
                match download_and_install(
                    scripts_root,
                    base,
                    &target,
                    cache_versions,
                    request.overwrite_modified,
                    &fetch,
                )
                .await
                {
                    Ok(warnings) => {
                        outcome
                            .warnings
                            .extend(warnings.into_iter().map(|w| format!("{install_name}: {w}")));
                        outcome.applied.push(SyncChange {
                            install_name,
                            id: target.pkg.id,
                            from: target.from,
                            to: target.pkg.version,
                        });
                    }
                    Err(error) => outcome.failed.push(SyncFailure {
                        install_name,
                        id: target.pkg.id,
                        version: Some(target.pkg.version),
                        code: error.code.to_string(),
                        message: error.message,
                    }),
                }
            }
        }
    }
    outcome.warnings.sort();
    outcome.warnings.dedup();
    Ok(outcome)
}

struct Target {
    pkg: IndexPackage,
    from: Option<String>,
}

fn installed_map(scripts_root: &Path) -> BTreeMap<String, Sidecar> {
    let mut map = BTreeMap::new();
    for sidecar in super::query::installed_sidecars(scripts_root) {
        map.insert(sidecar.id.clone(), sidecar);
    }
    map
}

fn publisher_of(id: &str) -> &str {
    id.split_once('/')
        .map(|(publisher, _)| publisher)
        .unwrap_or("")
}

fn resolve_targets(
    request: &SyncRequest,
    catalog: &CatalogIndex,
    installed: &BTreeMap<String, Sidecar>,
    outcome: &mut SyncOutcome,
) -> Vec<Target> {
    let mut targets = Vec::new();
    if request.packages.is_empty() {
        for sidecar in installed.values() {
            match resolve_installed(request, catalog, sidecar) {
                Ok(Some(target)) => targets.push(target),
                Ok(None) => outcome.skipped.push(SyncSkip {
                    install_name: sidecar.install_name.clone(),
                    id: sidecar.id.clone(),
                    version: Some(sidecar.version.clone()),
                    reason: "up_to_date".into(),
                    message: "已安装版本不低于目录目标".into(),
                }),
                Err(SkipOrFail::Skip(skip)) => outcome.skipped.push(skip),
                Err(SkipOrFail::Fail(failure)) => outcome.failed.push(failure),
            }
        }
        return targets;
    }
    for spec in &request.packages {
        let (id, explicit) = match spec.rsplit_once('@') {
            Some((id, version)) => (id, Some(version)),
            None => (spec.as_str(), None),
        };
        if super::split_package_id(id).is_none() {
            outcome.failed.push(SyncFailure {
                install_name: spec.clone(),
                id: spec.clone(),
                version: None,
                code: "invalid_id".into(),
                message: format!("包选择 {spec:?} 非法"),
            });
            continue;
        }
        let from = installed.get(id).map(|s| s.version.clone());
        let pkg = match explicit {
            Some(version) => index::exact(catalog, id, version).cloned().ok_or_else(|| {
                PackageError::not_found(
                    "version_yanked",
                    format!("目录中不存在 {id}@{version}（可能已下架）"),
                )
            }),
            None => {
                if request.mode == SyncMode::Pin {
                    if let Some(sidecar) = installed.get(id) {
                        index::exact(catalog, id, &sidecar.version)
                            .cloned()
                            .ok_or_else(|| {
                                PackageError::not_found(
                                    "version_yanked",
                                    format!(
                                        "已安装 {id}@{} 不在目录中；pin 模式保持现状",
                                        sidecar.version
                                    ),
                                )
                            })
                    } else {
                        index::latest_in_channel(catalog, id, request.channel())
                            .cloned()
                            .ok_or_else(|| {
                                PackageError::not_found(
                                    "not_found",
                                    format!("目录 channel={} 中不存在 {id}", request.channel()),
                                )
                            })
                    }
                } else {
                    index::latest_in_channel(catalog, id, request.channel())
                        .cloned()
                        .ok_or_else(|| {
                            PackageError::not_found(
                                "not_found",
                                format!("目录 channel={} 中不存在 {id}", request.channel()),
                            )
                        })
                }
            }
        };
        match pkg {
            Ok(pkg) => targets.push(Target { pkg, from }),
            Err(error) => outcome.failed.push(SyncFailure {
                install_name: install_name_for(id).unwrap_or_else(|| id.to_string()),
                id: id.to_string(),
                version: explicit.map(str::to_string),
                code: error.code.to_string(),
                message: error.message,
            }),
        }
    }
    targets
}

enum SkipOrFail {
    Skip(SyncSkip),
    Fail(SyncFailure),
}

fn resolve_installed(
    request: &SyncRequest,
    catalog: &CatalogIndex,
    sidecar: &Sidecar,
) -> Result<Option<Target>, SkipOrFail> {
    match request.mode {
        SyncMode::Pin => {
            if index::exact(catalog, &sidecar.id, &sidecar.version).is_none() {
                return Err(SkipOrFail::Skip(SyncSkip {
                    install_name: sidecar.install_name.clone(),
                    id: sidecar.id.clone(),
                    version: Some(sidecar.version.clone()),
                    reason: "version_yanked".into(),
                    message: "当前版本不在目录中，pin 模式保持现状".into(),
                }));
            }
            Ok(Some(Target {
                pkg: index::exact(catalog, &sidecar.id, &sidecar.version)
                    .expect("checked")
                    .clone(),
                from: Some(sidecar.version.clone()),
            }))
        }
        SyncMode::Latest => {
            let Some(pkg) = index::latest_in_channel(catalog, &sidecar.id, request.channel())
            else {
                return Err(SkipOrFail::Fail(SyncFailure {
                    install_name: sidecar.install_name.clone(),
                    id: sidecar.id.clone(),
                    version: Some(sidecar.version.clone()),
                    code: "not_found".into(),
                    message: format!("目录 channel={} 中不存在 {}", request.channel(), sidecar.id),
                }));
            };
            let current = semver::Version::parse(&sidecar.version).map_err(|_| {
                SkipOrFail::Fail(SyncFailure {
                    install_name: sidecar.install_name.clone(),
                    id: sidecar.id.clone(),
                    version: Some(sidecar.version.clone()),
                    code: "invalid_version".into(),
                    message: "本地 sidecar version 非 SemVer".into(),
                })
            })?;
            let next = semver::Version::parse(&pkg.version).expect("index validated");
            if next <= current {
                return Ok(None);
            }
            Ok(Some(Target {
                pkg: pkg.clone(),
                from: Some(sidecar.version.clone()),
            }))
        }
    }
}

enum Prepare {
    Apply { warnings: Vec<String> },
    Skip(SyncSkip),
    Fail(SyncFailure),
}

fn prepare(
    scripts_root: &Path,
    target: &Target,
    overwrite_modified: bool,
    caps: &HostCaps,
) -> Prepare {
    let install_name = install_name_for(&target.pkg.id).unwrap_or_else(|| target.pkg.id.clone());
    if target.pkg.size > MAX_ARCHIVE_BYTES {
        return Prepare::Fail(SyncFailure {
            install_name,
            id: target.pkg.id.clone(),
            version: Some(target.pkg.version.clone()),
            code: "package_too_large".into(),
            message: format!("目录声明大小 {} 超过上限", target.pkg.size),
        });
    }
    let warnings = match manifest::precheck_index_entry(
        &target.pkg.kind,
        target.pkg.api_ver,
        target.pkg.api_ver_max,
        &target.pkg.features,
        &target.pkg.roles,
        target.pkg.stdlib.as_deref(),
        caps,
    ) {
        Ok(warnings) => warnings,
        Err(error) => {
            return Prepare::Fail(SyncFailure {
                install_name,
                id: target.pkg.id.clone(),
                version: Some(target.pkg.version.clone()),
                code: error.code.to_string(),
                message: error.message,
            })
        }
    };
    let dir = scripts_root.join(&install_name);
    if dir.exists() {
        match sidecar::read(&dir) {
            Ok(None) => {
                return Prepare::Fail(SyncFailure {
                    install_name,
                    id: target.pkg.id.clone(),
                    version: Some(target.pkg.version.clone()),
                    code: "local_collision".into(),
                    message: "安装名已被本地脚本占用".into(),
                })
            }
            Err(error) => {
                return Prepare::Fail(SyncFailure {
                    install_name,
                    id: target.pkg.id.clone(),
                    version: Some(target.pkg.version.clone()),
                    code: "package_managed".into(),
                    message: error.message,
                })
            }
            Ok(Some(old)) => {
                if old.id != target.pkg.id {
                    return Prepare::Fail(SyncFailure {
                        install_name,
                        id: target.pkg.id.clone(),
                        version: Some(target.pkg.version.clone()),
                        code: "local_collision".into(),
                        message: format!("安装名已属于包 {}", old.id),
                    });
                }
                let same_version = old.version == target.pkg.version;
                let modified = sidecar::modified(&dir, &old);
                if same_version && !modified {
                    return Prepare::Skip(SyncSkip {
                        install_name,
                        id: target.pkg.id.clone(),
                        version: Some(target.pkg.version.clone()),
                        reason: if overwrite_modified {
                            "up_to_date".into()
                        } else {
                            "pinned".into()
                        },
                        message: "已安装同一版本".into(),
                    });
                }
                if modified && !overwrite_modified {
                    if same_version {
                        return Prepare::Skip(SyncSkip {
                            install_name,
                            id: target.pkg.id.clone(),
                            version: Some(target.pkg.version.clone()),
                            reason: "locally_modified".into(),
                            message: "本地修改过，pin 模式不覆盖".into(),
                        });
                    }
                    return Prepare::Fail(SyncFailure {
                        install_name,
                        id: target.pkg.id.clone(),
                        version: Some(target.pkg.version.clone()),
                        code: "locally_modified".into(),
                        message: "本地修改过，默认拒绝升级；需 overwrite_modified=true".into(),
                    });
                }
            }
        }
    }
    Prepare::Apply { warnings }
}

async fn download_and_install<F, Fut>(
    scripts_root: &Path,
    base: &str,
    target: &Target,
    cache_versions: usize,
    overwrite_modified: bool,
    fetch: &F,
) -> Result<Vec<String>, PackageError>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, String>>,
{
    let url = format!("{base}/artifacts/{}.luapkg", target.pkg.artifact_sha256);
    let artifact = fetch(url.clone()).await.map_err(|e| {
        PackageError::bad_gateway("catalog_unreachable", format!("下载 artifact 失败: {e}"))
    })?;
    let actual = sha256_hex(&artifact);
    if actual != target.pkg.artifact_sha256 {
        return Err(PackageError::bad_request(
            "hash_mismatch",
            format!(
                "artifact sha256 不符：目录 {}，实际 {actual}",
                target.pkg.artifact_sha256
            ),
        ));
    }
    super::archive::verify_identity(
        &artifact,
        &target.pkg.id,
        &target.pkg.version,
        &target.pkg.manifest_sha256,
    )?;
    let meta = InstallMeta {
        source: PackageSource::Hub,
        trust: PackageTrust::SignedCatalog,
        channel: Some(target.pkg.channel.clone()),
    };
    let installed = install::install_bytes(
        scripts_root,
        &artifact,
        &meta,
        overwrite_modified,
        cache_versions,
    )?;
    Ok(installed.warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    fn package(version: &str) -> Vec<u8> {
        let manifest = format!(
            r#"{{"schema":1,"kind":"script","id":"viccom/demo","version":"{version}","name":"Demo","description":"demo","license":"MIT","entrypoint":"main.lua","runtime":{{"kind":"rs-iot-lua","api_ver":1,"features":[],"roles":["collector"]}},"dependencies":[]}}"#
        );
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            writer
                .start_file("manifest.json", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(manifest.as_bytes()).unwrap();
            writer
                .start_file("main.lua", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"function collect() end").unwrap();
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn manifest_sha(version: &str) -> String {
        // 从 package 里解出 manifest 原始字节，保证目录哈希与 artifact 一致。
        let bytes = package(version);
        let extracted = super::super::archive::extract_package(&bytes).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&extracted.manifest_bytes).unwrap();
        super::super::manifest::sha256_canonical(&value)
    }

    fn catalog(entries: &[(&str, &str)]) -> (CatalogIndex, Vec<u8>, Vec<u8>) {
        use ed25519_dalek::Signer;
        let sk = ed25519_dalek::SigningKey::from_bytes(&[5u8; 32]);
        let packages: Vec<serde_json::Value> = entries
            .iter()
            .map(|(version, sha)| {
                serde_json::json!({
                    "id": "viccom/demo",
                    "kind": "script",
                    "version": version,
                    "channel": "stable",
                    "manifest_sha256": manifest_sha(version),
                    "artifact_sha256": sha,
                    "size": package(version).len(),
                    "roles": ["collector"],
                    "api_ver": 1,
                    "features": []
                })
            })
            .collect();
        let index = serde_json::json!({"schema":1,"channel":"stable","packages":packages});
        let index_bytes = serde_json::to_vec(&index).unwrap();
        let sig = sk.sign(&index_bytes).to_bytes().to_vec();
        (index::parse(&index_bytes).unwrap(), index_bytes, sig)
    }

    fn fetcher(
        index_bytes: Vec<u8>,
        sig: Vec<u8>,
        artifacts: BTreeMap<String, Vec<u8>>,
    ) -> impl Fn(String) -> std::future::Ready<Result<Vec<u8>, String>> {
        move |url: String| {
            std::future::ready({
                let path = url.split('?').next().unwrap_or(&url);
                if path.ends_with("/index.json") {
                    Ok(index_bytes.clone())
                } else if path.ends_with("/index.json.sig") {
                    Ok(sig.clone())
                } else if let Some(sha) = path
                    .rsplit('/')
                    .next()
                    .and_then(|n| n.strip_suffix(".luapkg"))
                {
                    artifacts
                        .get(sha)
                        .cloned()
                        .ok_or_else(|| format!("missing artifact {sha}"))
                } else {
                    Err(format!("unexpected url {url}"))
                }
            })
        }
    }

    fn root(tag: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rsiot-sync-{}-{tag}-{}",
            std::process::id(),
            super::super::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// G6：可注入 fetcher 的目录浏览投影（多 id / 多版本 / installed / allowed）。
    fn catalog_fixture() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        use ed25519_dalek::Signer;
        let sk = ed25519_dalek::SigningKey::from_bytes(&[5u8; 32]);
        let mk = |id: &str, version: &str, channel: &str| {
            serde_json::json!({
                "id": id, "kind": "script", "version": version, "channel": channel,
                "manifest_sha256": sha256_hex(b"m"), "artifact_sha256": sha256_hex(b"a"),
                "size": 10, "roles": ["collector"], "api_ver": 1, "features": []
            })
        };
        // viccom/demo 两个版本（1.0.0 + 1.2.0 stable）+ beta 2.0.0；acme/tool 一个版本。
        let packages = vec![
            mk("viccom/demo", "1.0.0", "stable"),
            mk("viccom/demo", "1.2.0", "stable"),
            mk("viccom/demo", "2.0.0", "beta"),
            mk("acme/tool", "0.1.0", "stable"),
        ];
        let index = serde_json::json!({"schema":1,"channel":"stable","packages":packages});
        let index_bytes = serde_json::to_vec(&index).unwrap();
        let vk_bytes = sk.verifying_key().to_bytes().to_vec();
        let sig = sk.sign(&index_bytes).to_bytes().to_vec();
        (index_bytes, sig, vk_bytes)
    }

    #[tokio::test]
    async fn catalog_projects_latest_per_id_with_installed_and_allowed() {
        let (index_bytes, sig, sk) = catalog_fixture();
        let key: [u8; 32] = sk.try_into().unwrap();
        let root = root("catalog");
        // 预装一个包（viccom/demo 1.0.0，install_name = viccom__demo）。
        {
            let dir = root.join("viccom__demo");
            std::fs::create_dir_all(&dir).unwrap();
            let side = sidecar::build(
                "viccom/demo",
                "viccom__demo",
                "1.0.0",
                Some("stable".into()),
                "script",
                PackageSource::Import,
                PackageTrust::UnsignedImport,
                sha256_hex(b"a"),
                sha256_hex(b"m"),
                serde_json::json!({"schema":1}),
                BTreeMap::new(),
            );
            sidecar::write(&dir, &side).unwrap();
        }
        let fetch = fetcher(index_bytes, sig, BTreeMap::new());
        let req = CatalogRequest {
            catalog_url: "http://example/catalog".into(),
            channel: "stable".into(),
            allowed_publishers: vec!["viccom".into()], // 白名单只含 viccom
        };
        let listing = fetch_catalog_with_fetcher(&root, &req, &[key], fetch)
            .await
            .unwrap();
        assert_eq!(listing.channel, "stable");
        // stable 下每 id 取最高版本：demo=1.2.0、tool=0.1.0（beta 2.0.0 被排除）。
        let demo = listing
            .items
            .iter()
            .find(|i| i.id == "viccom/demo")
            .unwrap();
        assert_eq!(demo.version, "1.2.0", "取 stable 最高版本");
        assert!(demo.installed);
        assert_eq!(demo.installed_version.as_deref(), Some("1.0.0"));
        assert!(demo.allowed, "viccom 在白名单");
        assert_eq!(demo.publisher, "viccom");
        let tool = listing.items.iter().find(|i| i.id == "acme/tool").unwrap();
        assert!(!tool.installed);
        assert!(!tool.allowed, "acme 不在白名单 → allowed=false");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn catalog_empty_whitelist_allows_all_and_beta_channel() {
        let (index_bytes, sig, sk) = catalog_fixture();
        let key: [u8; 32] = sk.try_into().unwrap();
        let root = root("catalog-beta");
        let fetch = fetcher(index_bytes, sig, BTreeMap::new());
        let req = CatalogRequest {
            catalog_url: "http://example/catalog".into(),
            channel: "beta".into(),
            allowed_publishers: vec![], // 空 = 不限制
        };
        let listing = fetch_catalog_with_fetcher(&root, &req, &[key], fetch)
            .await
            .unwrap();
        assert_eq!(listing.channel, "beta");
        let demo = listing
            .items
            .iter()
            .find(|i| i.id == "viccom/demo")
            .unwrap();
        assert_eq!(demo.version, "2.0.0", "beta 取 2.0.0");
        assert!(demo.allowed, "空白名单 = 不限制");
        assert!(!demo.installed);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn publisher_not_allowed_rejects_whole_sync() {
        let root = root("pub");
        let bytes = package("1.0.0");
        let sha = sha256_hex(&bytes);
        let (_, index_bytes, sig) = catalog(&[("1.0.0", &sha)]);
        let fetch = fetcher(index_bytes, sig, BTreeMap::new());
        let request = SyncRequest {
            catalog_url: "http://example/catalog".into(),
            channel: "stable".into(),
            packages: vec!["viccom/demo@1.0.0".into()],
            mode: SyncMode::Pin,
            dry_run: false,
            allowed_publishers: vec!["other".into()],
            overwrite_modified: false,
        };
        let keys = [ed25519_dalek::SigningKey::from_bytes(&[5u8; 32])
            .verifying_key()
            .to_bytes()];
        let err = sync_with_fetcher(&root, &request, &keys, 3, fetch)
            .await
            .unwrap_err();
        assert_eq!(err.code, "publisher_not_allowed");
        assert!(!root.join("viccom__demo").exists(), "拒绝时不得落盘");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn dry_run_plans_without_writing() {
        let root = root("dry");
        let bytes = package("1.0.0");
        let sha = sha256_hex(&bytes);
        let (_, index_bytes, sig) = catalog(&[("1.0.0", &sha)]);
        let fetch = fetcher(index_bytes, sig, BTreeMap::new());
        let request = SyncRequest {
            catalog_url: "http://example/catalog".into(),
            channel: "stable".into(),
            packages: vec!["viccom/demo@1.0.0".into()],
            mode: SyncMode::Pin,
            dry_run: true,
            allowed_publishers: Vec::new(),
            overwrite_modified: false,
        };
        let keys = [ed25519_dalek::SigningKey::from_bytes(&[5u8; 32])
            .verifying_key()
            .to_bytes()];
        let outcome = sync_with_fetcher(&root, &request, &keys, 3, fetch)
            .await
            .unwrap();
        assert_eq!(outcome.applied.len(), 1);
        assert!(!root.join("viccom__demo").exists(), "dry-run 不写盘");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn applies_pin_and_latest_upgrade() {
        let root = root("apply");
        let v1 = package("1.0.0");
        let v2 = package("1.1.0");
        let sha1 = sha256_hex(&v1);
        let sha2 = sha256_hex(&v2);
        let (_, index_bytes, sig) = catalog(&[("1.0.0", &sha1), ("1.1.0", &sha2)]);
        let mut artifacts = BTreeMap::new();
        artifacts.insert(sha1.clone(), v1);
        let fetch = fetcher(index_bytes.clone(), sig.clone(), artifacts.clone());
        let request = SyncRequest {
            catalog_url: "http://example/catalog".into(),
            channel: "stable".into(),
            packages: vec!["viccom/demo@1.0.0".into()],
            mode: SyncMode::Pin,
            dry_run: false,
            allowed_publishers: Vec::new(),
            overwrite_modified: false,
        };
        let keys = [ed25519_dalek::SigningKey::from_bytes(&[5u8; 32])
            .verifying_key()
            .to_bytes()];
        let outcome = sync_with_fetcher(&root, &request, &keys, 3, fetch)
            .await
            .unwrap();
        assert_eq!(outcome.applied.len(), 1, "{outcome:?}");
        assert_eq!(outcome.applied[0].to, "1.0.0");

        artifacts.insert(sha1, package("1.0.0"));
        artifacts.insert(sha2, v2);
        let fetch = fetcher(index_bytes, sig, artifacts);
        let request = SyncRequest {
            catalog_url: "http://example/catalog".into(),
            channel: "stable".into(),
            packages: vec![],
            mode: SyncMode::Latest,
            dry_run: false,
            allowed_publishers: Vec::new(),
            overwrite_modified: false,
        };
        let outcome = sync_with_fetcher(&root, &request, &keys, 3, fetch)
            .await
            .unwrap();
        assert_eq!(outcome.applied.len(), 1, "{outcome:?}");
        assert_eq!(outcome.applied[0].to, "1.1.0");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn modified_package_is_not_overwritten_by_default() {
        let root = root("modified");
        let v1 = package("1.0.0");
        let v2 = package("1.1.0");
        let sha1 = sha256_hex(&v1);
        let sha2 = sha256_hex(&v2);
        let (_, index_bytes, sig) = catalog(&[("1.0.0", &sha1), ("1.1.0", &sha2)]);
        let mut artifacts = BTreeMap::new();
        artifacts.insert(sha1, v1);
        let fetch = fetcher(index_bytes.clone(), sig.clone(), artifacts);
        let request = SyncRequest {
            catalog_url: "http://example/catalog".into(),
            channel: "stable".into(),
            packages: vec!["viccom/demo@1.0.0".into()],
            mode: SyncMode::Pin,
            dry_run: false,
            allowed_publishers: Vec::new(),
            overwrite_modified: false,
        };
        let keys = [ed25519_dalek::SigningKey::from_bytes(&[5u8; 32])
            .verifying_key()
            .to_bytes()];
        let first = sync_with_fetcher(&root, &request, &keys, 3, fetch)
            .await
            .unwrap();
        assert_eq!(first.applied.len(), 1, "{first:?}");
        std::fs::write(root.join("viccom__demo/main.lua"), "local edit").unwrap();
        let mut artifacts = BTreeMap::new();
        artifacts.insert(sha2, v2);
        let fetch = fetcher(index_bytes, sig, artifacts);
        let request = SyncRequest {
            catalog_url: "http://example/catalog".into(),
            channel: "stable".into(),
            packages: vec![],
            mode: SyncMode::Latest,
            dry_run: false,
            allowed_publishers: Vec::new(),
            overwrite_modified: false,
        };
        let outcome = sync_with_fetcher(&root, &request, &keys, 3, fetch)
            .await
            .unwrap();
        assert_eq!(outcome.failed.len(), 1, "{outcome:?}");
        assert_eq!(outcome.failed[0].code, "locally_modified");
        assert_eq!(
            std::fs::read_to_string(root.join("viccom__demo/main.lua")).unwrap(),
            "local edit",
            "默认不得覆盖本地修改"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
