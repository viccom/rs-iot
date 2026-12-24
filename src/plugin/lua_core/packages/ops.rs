//! 托管包 rollback / detach / remove。

use std::path::Path;

use super::install::{self, InstallOutcome};
use super::sidecar;
use super::PackageError;

/// 从本地缓存恢复指定版本。
pub(crate) fn rollback(
    scripts_root: &Path,
    install_name: &str,
    version: &str,
    cache_versions: usize,
) -> Result<InstallOutcome, PackageError> {
    super::parse_install_name(install_name).ok_or_else(|| {
        PackageError::bad_request("invalid_id", format!("install_name={install_name:?} 非法"))
    })?;
    if semver::Version::parse(version).is_err() {
        return Err(PackageError::bad_request(
            "invalid_version",
            format!("version={version:?} 非 SemVer"),
        ));
    }
    let _guard = install::write_lock();
    let (artifact, cached) = install::read_cached(scripts_root, install_name, version)?;
    super::archive::verify_identity(
        &artifact,
        &cached.id,
        &cached.version,
        &cached.manifest_sha256,
    )?;
    install::install_bytes_locked(
        scripts_root,
        &artifact,
        &install::meta_from_cached(&cached),
        true,
        cache_versions,
    )
}

/// 删除 sidecar，保留文件，转为本地脚本。
pub(crate) fn detach(scripts_root: &Path, install_name: &str) -> Result<(), PackageError> {
    super::parse_install_name(install_name).ok_or_else(|| {
        PackageError::bad_request("invalid_id", format!("install_name={install_name:?} 非法"))
    })?;
    let _guard = install::write_lock();
    let dir = scripts_root.join(install_name);
    if !dir.is_dir() {
        return Err(PackageError::not_found(
            "not_found",
            format!("托管包 {install_name} 不存在"),
        ));
    }
    if !sidecar::is_managed(&dir) {
        return Err(PackageError::conflict(
            "not_package_managed",
            format!("{install_name} 不是托管包（无 .package.json）"),
        ));
    }
    std::fs::remove_file(sidecar::sidecar_path(&dir))
        .map_err(|e| PackageError::internal(format!("删除 sidecar 失败: {e}")))?;
    Ok(())
}

/// 删除托管包目录；被实例引用时拒绝。
pub(crate) fn remove(
    scripts_root: &Path,
    install_name: &str,
    purge_cache: bool,
    referenced_by: &[String],
) -> Result<(), PackageError> {
    super::parse_install_name(install_name).ok_or_else(|| {
        PackageError::bad_request("invalid_id", format!("install_name={install_name:?} 非法"))
    })?;
    let _guard = install::write_lock();
    let dir = scripts_root.join(install_name);
    if !dir.is_dir() {
        return Err(PackageError::not_found(
            "not_found",
            format!("托管包 {install_name} 不存在"),
        ));
    }
    if !sidecar::is_managed(&dir) {
        return Err(PackageError::conflict(
            "not_package_managed",
            format!("{install_name} 不是托管包（无 .package.json）"),
        ));
    }
    if !referenced_by.is_empty() {
        return Err(PackageError::conflict(
            "referenced",
            format!("{install_name} 仍被实例引用，拒绝删除"),
        )
        .with_extra(serde_json::json!({ "referenced_by": referenced_by })));
    }
    std::fs::remove_dir_all(&dir)
        .map_err(|e| PackageError::internal(format!("删除托管包目录失败: {e}")))?;
    if purge_cache {
        install::purge_cache(scripts_root, install_name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::lua_core::packages::install::install_bytes;
    use crate::plugin::lua_core::packages::{InstallMeta, PackageSource, PackageTrust};
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    fn pkg(version: &str) -> Vec<u8> {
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

    fn install(root: &Path, version: &str) {
        install_bytes(
            root,
            &pkg(version),
            &InstallMeta {
                source: PackageSource::Import,
                trust: PackageTrust::UnsignedImport,
                channel: None,
            },
            false,
            3,
        )
        .unwrap();
    }

    fn tmp(tag: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rsiot-ops-{}-{tag}-{}",
            std::process::id(),
            super::super::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn rollback_restores_cached_version() {
        let root = tmp("rollback");
        install(&root, "1.0.0");
        install(&root, "1.1.0");
        let out = rollback(&root, "viccom__demo", "1.0.0", 3).unwrap();
        assert_eq!(out.package.version, "1.0.0");
        let sidecar = sidecar::read(&root.join("viccom__demo")).unwrap().unwrap();
        assert_eq!(sidecar.version, "1.0.0");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detach_and_remove_paths() {
        let root = tmp("detach");
        install(&root, "1.0.0");
        detach(&root, "viccom__demo").unwrap();
        assert!(!sidecar::is_managed(&root.join("viccom__demo")));
        assert!(root.join("viccom__demo/main.lua").is_file());
        assert_eq!(
            detach(&root, "viccom__demo").unwrap_err().code,
            "not_package_managed"
        );
        assert_eq!(
            remove(&root, "viccom__demo", false, &[]).unwrap_err().code,
            "not_package_managed"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_guards_references_and_purges_cache() {
        let root = tmp("remove");
        install(&root, "1.0.0");
        let err = remove(&root, "viccom__demo", true, &["inst_1".to_string()]).unwrap_err();
        assert_eq!(err.code, "referenced");
        assert_eq!(err.extra["referenced_by"][0], "inst_1");
        remove(&root, "viccom__demo", true, &[]).unwrap();
        assert!(!root.join("viccom__demo").exists());
        assert!(!root.join("_packages/viccom/demo").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
