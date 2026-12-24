//! 离线签名 bundle（`.luabundle`）导入。

use std::path::Path;

use super::archive;
use super::index::{self, CatalogIndex, IndexPackage};
use super::install;
use super::manifest::{self, HostCaps};
use super::signature;
use super::{install_name_for, sha256_hex, InstalledPackage, PackageError, MAX_ARCHIVE_BYTES};

/// 单包导入失败项。
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct ImportFailure {
    pub(crate) install_name: String,
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) code: String,
    pub(crate) message: String,
}

/// bundle 导入结果。
#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct BundleOutcome {
    pub(crate) installed: Vec<InstalledPackage>,
    pub(crate) failed: Vec<ImportFailure>,
    pub(crate) warnings: Vec<String>,
}

/// 导入签名 bundle。
///
/// `selection`：None = bundle 内全部包（每个 id 取最高版本）；Some = `publisher/name`
/// 或 `publisher/name@version` 列表。
pub(crate) fn import_bundle(
    scripts_root: &Path,
    bytes: &[u8],
    keys: &[[u8; 32]],
    selection: Option<&[String]>,
    overwrite_modified: bool,
    cache_versions: usize,
) -> Result<BundleOutcome, PackageError> {
    let bundle = archive::extract_bundle(bytes)?;
    signature::verify_bytes(&bundle.index_bytes, &bundle.sig_bytes, keys)?;
    let catalog = index::parse(&bundle.index_bytes)?;
    let caps = HostCaps::current(scripts_root);
    let mut outcome = BundleOutcome::default();
    let targets = match selection {
        None => index::all_ids(&catalog)
            .into_iter()
            .filter_map(|id| index::latest(&catalog, &id).cloned())
            .collect::<Vec<_>>(),
        Some(specs) => {
            let mut targets = Vec::new();
            for spec in specs {
                match resolve_spec(&catalog, spec) {
                    Ok(pkg) => targets.push(pkg.clone()),
                    Err(error) => outcome.failed.push(ImportFailure {
                        install_name: spec.clone(),
                        id: spec.clone(),
                        version: String::new(),
                        code: error.code.to_string(),
                        message: error.message,
                    }),
                }
            }
            targets
        }
    };
    for pkg in targets {
        if let Err(error) = import_one(
            &bundle.artifacts,
            &pkg,
            scripts_root,
            &caps,
            overwrite_modified,
            cache_versions,
            &mut outcome,
        ) {
            outcome.failed.push(failure_for(&pkg, error));
        }
    }
    Ok(outcome)
}

fn resolve_spec<'a>(
    catalog: &'a CatalogIndex,
    spec: &str,
) -> Result<&'a IndexPackage, PackageError> {
    let (id, version) = match spec.rsplit_once('@') {
        Some((id, version)) => (id, Some(version)),
        None => (spec, None),
    };
    if super::split_package_id(id).is_none() {
        return Err(PackageError::bad_request(
            "invalid_id",
            format!("包选择 {spec:?} 非法"),
        ));
    }
    match version {
        Some(version) => index::exact(catalog, id, version).ok_or_else(|| {
            PackageError::not_found(
                "version_yanked",
                format!("bundle 中不存在 {id}@{version}（可能已下架）"),
            )
        }),
        None => index::latest(catalog, id)
            .ok_or_else(|| PackageError::not_found("not_found", format!("bundle 中不存在 {id}"))),
    }
}

fn import_one(
    artifacts: &std::collections::BTreeMap<String, Vec<u8>>,
    pkg: &IndexPackage,
    scripts_root: &Path,
    caps: &HostCaps,
    overwrite_modified: bool,
    cache_versions: usize,
    outcome: &mut BundleOutcome,
) -> Result<(), PackageError> {
    if pkg.size > MAX_ARCHIVE_BYTES {
        return Err(PackageError::bad_request(
            "package_too_large",
            format!("{} 声明大小 {} 超过上限", pkg.id, pkg.size),
        ));
    }
    let warnings = manifest::precheck_index_entry(
        &pkg.kind,
        pkg.api_ver,
        pkg.api_ver_max,
        &pkg.features,
        &pkg.roles,
        pkg.stdlib.as_deref(),
        caps,
    )?;
    let artifact = artifacts.get(&pkg.artifact_sha256).ok_or_else(|| {
        PackageError::bad_request(
            "bundle_invalid",
            format!("bundle 缺少 artifact {}", pkg.artifact_sha256),
        )
    })?;
    let actual = sha256_hex(artifact);
    if actual != pkg.artifact_sha256 {
        return Err(PackageError::bad_request(
            "hash_mismatch",
            format!("{} artifact sha256 不符", pkg.id),
        ));
    }
    archive::verify_identity(artifact, &pkg.id, &pkg.version, &pkg.manifest_sha256)?;
    let meta = install::bundle_meta(Some(pkg.channel.clone()));
    let installed = install::install_bytes(
        scripts_root,
        artifact,
        &meta,
        overwrite_modified,
        cache_versions,
    )?;
    if installed.package.id != pkg.id || installed.package.version != pkg.version {
        return Err(PackageError::internal(format!(
            "安装结果 {}@{} 与索引 {}@{} 不符",
            installed.package.id, installed.package.version, pkg.id, pkg.version
        )));
    }
    outcome.warnings.extend(warnings);
    outcome.warnings.extend(installed.warnings);
    outcome.installed.push(installed.package);
    Ok(())
}

fn failure_for(pkg: &IndexPackage, error: PackageError) -> ImportFailure {
    ImportFailure {
        install_name: install_name_for(&pkg.id).unwrap_or_else(|| pkg.id.clone()),
        id: pkg.id.clone(),
        version: pkg.version.clone(),
        code: error.code.to_string(),
        message: error.message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    fn package(id: &str, version: &str) -> Vec<u8> {
        let manifest = format!(
            r#"{{"schema":1,"kind":"script","id":"{id}","version":"{version}","name":"Demo","description":"demo","license":"MIT","entrypoint":"main.lua","runtime":{{"kind":"rs-iot-lua","api_ver":1,"features":[],"roles":["collector"]}},"dependencies":[]}}"#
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

    fn signed_bundle(key: &ed25519_dalek::SigningKey, artifact: &[u8]) -> Vec<u8> {
        use ed25519_dalek::Signer;
        let artifact_sha = sha256_hex(artifact);
        let extracted = super::super::archive::extract_package(artifact).unwrap();
        let manifest_value: serde_json::Value =
            serde_json::from_slice(&extracted.manifest_bytes).unwrap();
        let manifest_sha = super::super::manifest::sha256_canonical(&manifest_value);
        let index = serde_json::json!({
            "schema": 1,
            "channel": "stable",
            "packages": [{
                "id": "viccom/demo",
                "kind": "script",
                "version": "1.0.0",
                "channel": "stable",
                "manifest_sha256": manifest_sha,
                "artifact_sha256": artifact_sha,
                "size": artifact.len(),
                "roles": ["collector"],
                "api_ver": 1,
                "features": []
            }]
        });
        let index_bytes = serde_json::to_vec(&index).unwrap();
        let sig = key.sign(&index_bytes).to_bytes();
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            writer
                .start_file("index.json", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(&index_bytes).unwrap();
            writer
                .start_file("index.json.sig", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(&sig).unwrap();
            writer
                .start_file(
                    format!("artifacts/{artifact_sha}.luapkg"),
                    SimpleFileOptions::default(),
                )
                .unwrap();
            writer.write_all(artifact).unwrap();
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn imports_signed_bundle_and_rejects_tampering() {
        let sk = ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]);
        let vk = sk.verifying_key().to_bytes();
        let root = std::env::temp_dir().join(format!(
            "rsiot-bundle-{}-{}",
            std::process::id(),
            super::super::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let artifact = package("viccom/demo", "1.0.0");
        let bundle = signed_bundle(&sk, &artifact);
        let outcome = import_bundle(&root, &bundle, &[vk], None, false, 3).unwrap();
        assert_eq!(outcome.installed.len(), 1);
        assert_eq!(outcome.installed[0].install_name, "viccom__demo");
        assert_eq!(outcome.installed[0].trust.as_str(), "signed_bundle");

        let bad_key = ed25519_dalek::SigningKey::from_bytes(&[4u8; 32])
            .verifying_key()
            .to_bytes();
        let err = import_bundle(&root, &bundle, &[bad_key], None, false, 3).unwrap_err();
        assert_eq!(err.code, "signature_invalid");
        let _ = std::fs::remove_dir_all(&root);
    }
}
