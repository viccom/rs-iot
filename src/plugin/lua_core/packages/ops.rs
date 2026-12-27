//! 托管包 rollback / detach / clone / remove。

use std::path::Path;

use super::install::{self, InstallOutcome};
use super::sidecar;
use super::PackageError;

/// 本地脚本目录名白名单（与 `routes_lua::resolve_script_path_under` 同口径）：
/// 非空、仅 `[A-Za-z0-9_-]`、不得占用保留目录。
fn valid_local_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !super::RESERVED_SCRIPT_DIRS.contains(&name)
}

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

/// 复刻托管包为本地脚本：复制整包目录、移除 `.package.json`，原托管包保留。
///
/// 目标 `new_name` 按本地脚本目录名白名单校验；目标已存在返回 409
/// `local_collision`；源必须是托管包（无 sidecar → 409 `not_package_managed`）。
/// 复制先在 `_packages.tmp` 临时目录完成，再 rename 到位；任一步失败清理临时目录。
pub(crate) fn clone_local(
    scripts_root: &Path,
    install_name: &str,
    new_name: &str,
) -> Result<(), PackageError> {
    super::parse_install_name(install_name).ok_or_else(|| {
        PackageError::bad_request("invalid_id", format!("install_name={install_name:?} 非法"))
    })?;
    if !valid_local_name(new_name) {
        return Err(PackageError::bad_request(
            "invalid_id",
            format!("new_name={new_name:?} 非法（仅允许 [A-Za-z0-9_-]，且不得使用保留目录名）"),
        ));
    }
    let _guard = install::write_lock();
    let source = scripts_root.join(install_name);
    if !source.is_dir() {
        return Err(PackageError::not_found(
            "not_found",
            format!("托管包 {install_name} 不存在"),
        ));
    }
    if !sidecar::is_managed(&source) {
        return Err(PackageError::conflict(
            "not_package_managed",
            format!("{install_name} 不是托管包（无 .package.json）"),
        ));
    }
    let target = scripts_root.join(new_name);
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(PackageError::conflict(
            "local_collision",
            format!("目标脚本名 {new_name} 已存在"),
        ));
    }

    let tmp_root = scripts_root.join("_packages.tmp");
    std::fs::create_dir_all(&tmp_root)
        .map_err(|e| PackageError::internal(format!("创建 _packages.tmp 失败: {e}")))?;
    let tmp = tmp_root.join(format!(
        "clone-{new_name}-{}-{}",
        std::process::id(),
        super::now_unix()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let copied = install::copy_dir(&source, &tmp).and_then(|()| {
        std::fs::remove_file(tmp.join(super::SIDECAR_FILE))
            .map_err(|e| std::io::Error::new(e.kind(), format!("移除克隆副本 sidecar 失败: {e}")))
    });
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(PackageError::internal(format!("复制整包目录失败: {e}")));
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_dir_all(&tmp);
        return if std::fs::symlink_metadata(&target).is_ok() {
            Err(PackageError::conflict(
                "local_collision",
                format!("目标脚本名 {new_name} 已存在"),
            ))
        } else {
            Err(PackageError::internal(format!("克隆目录落盘失败: {e}")))
        };
    }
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
    fn clone_copies_whole_package_without_sidecar_and_keeps_source() {
        let root = tmp("clone");
        install(&root, "1.0.0");
        let source = root.join("viccom__demo");
        std::fs::write(source.join("README.md"), b"docs").unwrap();
        std::fs::create_dir_all(source.join("lib")).unwrap();
        std::fs::write(source.join("lib/helper.lua"), b"return {}").unwrap();

        clone_local(&root, "viccom__demo", "demo-local").unwrap();
        let cloned = root.join("demo-local");
        assert!(cloned.join("main.lua").is_file());
        assert!(cloned.join("manifest.json").is_file());
        assert_eq!(std::fs::read(cloned.join("README.md")).unwrap(), b"docs");
        assert!(cloned.join("lib/helper.lua").is_file());
        assert!(!sidecar::is_managed(&cloned), "副本不得带 .package.json");
        assert!(sidecar::is_managed(&source), "原托管包保留 sidecar");

        let err = clone_local(&root, "viccom__demo", "demo-local").unwrap_err();
        assert_eq!(err.code, "local_collision");
        let err = clone_local(&root, "viccom__demo", "../escape").unwrap_err();
        assert_eq!(err.code, "invalid_id");
        let err = clone_local(&root, "missing__pkg", "x-local").unwrap_err();
        assert_eq!(err.code, "not_found");
        std::fs::create_dir_all(root.join("other__local")).unwrap();
        std::fs::write(
            root.join("other__local/main.lua"),
            b"function collect() end",
        )
        .unwrap();
        let err = clone_local(&root, "other__local", "another").unwrap_err();
        assert_eq!(err.code, "not_package_managed");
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
