//! 托管包安装、缓存与原子替换。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use super::manifest::{self, HostCaps};
use super::sidecar::{self, Sidecar};
use super::{
    archive, install_name_for, parse_install_name, sha256_hex, InstallMeta, InstalledPackage,
    PackageError, PackageSource, PackageTrust,
};

/// 安装结果 + 非阻断 warning（如本地无 stdlib index）。
#[derive(Debug)]
pub(crate) struct InstallOutcome {
    pub(crate) package: InstalledPackage,
    pub(crate) warnings: Vec<String>,
}

/// 包写操作进程内单一互斥（sync/import/rollback/detach/remove 串行化）。
pub(crate) fn write_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 安装一个 `.luapkg` 字节流（调用方已验签/或显式离线导入）。
pub(crate) fn install_bytes(
    scripts_root: &Path,
    artifact: &[u8],
    meta: &InstallMeta,
    overwrite_modified: bool,
    cache_versions: usize,
) -> Result<InstallOutcome, PackageError> {
    let _guard = write_lock();
    install_bytes_locked(
        scripts_root,
        artifact,
        meta,
        overwrite_modified,
        cache_versions,
    )
}

/// 已持锁版本（rollback 复用，避免 std Mutex 重入死锁）。
struct ValidatedPackage {
    extracted: archive::ExtractedPackage,
    manifest: manifest::PackageManifest,
    manifest_raw: serde_json::Value,
    warnings: Vec<String>,
    install_name: String,
}

/// 解包 + 清单/能力/契约校验（不写盘，安装与 dry-run 共用）。
fn parse_and_validate(
    scripts_root: &Path,
    artifact: &[u8],
) -> Result<ValidatedPackage, PackageError> {
    let extracted = archive::extract_package(artifact)?;
    let (manifest, manifest_raw) = manifest::parse(&extracted.manifest_bytes)?;
    let caps = HostCaps::current(scripts_root);
    let warnings = manifest::validate(&manifest, &caps)?;
    let main = extracted
        .file("main.lua")
        .ok_or_else(|| PackageError::bad_request("entrypoint_missing", "缺少根 main.lua"))?;
    let main_source = std::str::from_utf8(main)
        .map_err(|_| PackageError::bad_request("manifest_invalid", "main.lua 必须是 UTF-8 文本"))?;
    for (rel, bytes) in &extracted.files {
        if rel.ends_with(".lua") && std::str::from_utf8(bytes).is_err() {
            return Err(PackageError::bad_request(
                "manifest_invalid",
                format!("{rel} 必须是 UTF-8 文本"),
            ));
        }
    }
    manifest::check_main_header(&manifest, main_source)?;
    let install_name = install_name_for(&manifest.id).ok_or_else(|| {
        PackageError::bad_request("invalid_id", format!("id={:?} 无法派生安装名", manifest.id))
    })?;
    Ok(ValidatedPackage {
        extracted,
        manifest,
        manifest_raw,
        warnings,
        install_name,
    })
}

/// 只校验不落盘（`POST /api/v1/lua/packages/import?dry_run=true` 冒烟门禁）。
pub(crate) fn validate_bytes(
    scripts_root: &Path,
    artifact: &[u8],
) -> Result<(manifest::PackageManifest, Vec<String>, String), PackageError> {
    let validated = parse_and_validate(scripts_root, artifact)?;
    Ok((
        validated.manifest,
        validated.warnings,
        validated.install_name,
    ))
}

pub(crate) fn install_bytes_locked(
    scripts_root: &Path,
    artifact: &[u8],
    meta: &InstallMeta,
    overwrite_modified: bool,
    cache_versions: usize,
) -> Result<InstallOutcome, PackageError> {
    let ValidatedPackage {
        extracted,
        manifest,
        manifest_raw,
        warnings,
        install_name,
    } = parse_and_validate(scripts_root, artifact)?;

    let target = scripts_root.join(&install_name);
    let existing = match sidecar::read(&target) {
        Ok(Some(sidecar)) => Some(sidecar),
        Ok(None) if target.exists() => {
            return Err(PackageError::conflict(
                "local_collision",
                format!(
                    "安装名 {install_name} 已被本地脚本占用（{} 无 {})",
                    target.display(),
                    super::SIDECAR_FILE
                ),
            ))
        }
        Ok(None) => None,
        Err(_) => {
            return Err(PackageError::conflict(
                "package_managed",
                format!("{install_name} 的 .package.json 损坏，请先 detach 或手工修复"),
            ))
        }
    };
    if let Some(old) = &existing {
        if old.id != manifest.id {
            return Err(PackageError::conflict(
                "local_collision",
                format!(
                    "安装名 {install_name} 已属于包 {}，与 {} 冲突",
                    old.id, manifest.id
                ),
            ));
        }
        if sidecar::modified(&target, old) {
            if !overwrite_modified {
                return Err(PackageError::conflict(
                    "locally_modified",
                    format!(
                        "托管包 {install_name} 已被本地修改；需 overwrite_modified=true 或先 detach"
                    ),
                ));
            }
            snapshot_local(scripts_root, &manifest.id, &target)?;
        }
    }

    let tmp_root = scripts_root.join("_packages.tmp");
    std::fs::create_dir_all(&tmp_root)
        .map_err(|e| PackageError::internal(format!("创建 _packages.tmp 失败: {e}")))?;
    let tmp = tmp_root.join(&install_name);
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)
        .map_err(|e| PackageError::internal(format!("创建临时安装目录失败: {e}")))?;

    for (rel, bytes) in &extracted.files {
        let dest = tmp.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| PackageError::internal(format!("创建 {rel} 父目录失败: {e}")))?;
        }
        std::fs::write(&dest, bytes)
            .map_err(|e| PackageError::internal(format!("写 {rel} 失败: {e}")))?;
    }

    let sidecar = sidecar::build(
        &manifest.id,
        &install_name,
        &manifest.version,
        meta.channel.clone(),
        &manifest.kind,
        meta.source,
        meta.trust,
        sha256_hex(artifact),
        manifest::sha256_canonical(&manifest_raw),
        manifest_raw,
        sidecar::file_hashes(&extracted.files),
    );
    sidecar::write(&tmp, &sidecar)?;

    // 缓存先落盘：即使随后原子替换失败，也不影响当前安装；缓存是回滚素材。
    write_cache(scripts_root, artifact, &sidecar)?;
    atomic_swap(&tmp, &target, &tmp_root, &install_name)?;
    let _ = prune_cache(
        scripts_root,
        &install_name,
        &manifest.version,
        cache_versions,
    );

    Ok(InstallOutcome {
        package: sidecar.summary(),
        warnings,
    })
}

/// 缓存目录：`scripts/_packages/<publisher>/<name>/`。
pub(crate) fn cache_dir(scripts_root: &Path, install_name: &str) -> Option<PathBuf> {
    let (publisher, name) = parse_install_name(install_name)?;
    Some(scripts_root.join("_packages").join(publisher).join(name))
}

fn write_cache(
    scripts_root: &Path,
    artifact: &[u8],
    sidecar: &Sidecar,
) -> Result<(), PackageError> {
    let dir = cache_dir(scripts_root, &sidecar.install_name)
        .ok_or_else(|| PackageError::internal("安装名非法，无法定位缓存目录"))?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| PackageError::internal(format!("创建包缓存目录失败: {e}")))?;
    let artifact_path = dir.join(format!("{}.luapkg", sidecar.version));
    let sidecar_path = dir.join(format!("{}.json", sidecar.version));
    atomic_write_file(&artifact_path, artifact)?;
    let json = serde_json::to_vec_pretty(sidecar)
        .map_err(|e| PackageError::internal(format!("序列化缓存 sidecar 失败: {e}")))?;
    atomic_write_file(&sidecar_path, &json)?;
    Ok(())
}

fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), PackageError> {
    let tmp = path.with_file_name(format!(".tmp-{}-{}", std::process::id(), super::now_unix()));
    std::fs::write(&tmp, bytes)
        .map_err(|e| PackageError::internal(format!("写缓存临时文件失败: {e}")))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| PackageError::internal(format!("替换缓存文件失败: {e}")))?;
    Ok(())
}

fn snapshot_local(
    scripts_root: &Path,
    package_id: &str,
    package_dir: &Path,
) -> Result<(), PackageError> {
    let install_name =
        install_name_for(package_id).ok_or_else(|| PackageError::internal("包 id 非法"))?;
    let dir = cache_dir(scripts_root, &install_name)
        .ok_or_else(|| PackageError::internal("安装名非法"))?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| PackageError::internal(format!("创建本地快照目录失败: {e}")))?;
    let mut dest = dir.join(format!("local-{}", super::now_unix()));
    if dest.exists() {
        dest = dir.join(format!(
            "local-{}-{}",
            super::now_unix(),
            std::process::id()
        ));
    }
    copy_dir(package_dir, &dest)
        .map_err(|e| PackageError::internal(format!("快照本地修改失败: {e}")))?;
    Ok(())
}

pub(super) fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else if entry.file_type()?.is_file() {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn atomic_swap(
    tmp: &Path,
    target: &Path,
    tmp_root: &Path,
    install_name: &str,
) -> Result<(), PackageError> {
    if !target.exists() {
        return std::fs::rename(tmp, target)
            .map_err(|e| PackageError::internal(format!("安装目录落盘失败: {e}")));
    }
    let old = tmp_root.join(format!(
        ".{install_name}.old.{}.{}",
        super::now_unix(),
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(target, &old)
        .map_err(|e| PackageError::internal(format!("旧安装目录移出失败: {e}")))?;
    if let Err(e) = std::fs::rename(tmp, target) {
        let _ = std::fs::rename(&old, target);
        return Err(PackageError::internal(format!(
            "安装目录替换失败（已回滚旧目录）: {e}"
        )));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// 缓存回收：保留当前版本 + 最近 N-1 个其他版本（按 mtime，mtime 相同按 SemVer）。
fn prune_cache(
    scripts_root: &Path,
    install_name: &str,
    current_version: &str,
    keep_versions: usize,
) -> Result<(), PackageError> {
    let Some(dir) = cache_dir(scripts_root, install_name) else {
        return Ok(());
    };
    let keep_count = keep_versions.max(1);
    let mut entries: Vec<(std::time::SystemTime, semver::Version, String)> = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(&dir) else {
        return Ok(());
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("luapkg") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(version) = semver::Version::parse(stem) else {
            continue;
        };
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        entries.push((mtime, version, stem.to_string()));
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut kept = 0usize;
    let mut keep: BTreeSet<String> = BTreeSet::new();
    keep.insert(current_version.to_string());
    for (_, _, version) in entries {
        if version == current_version {
            continue;
        }
        if kept + 1 < keep_count {
            keep.insert(version);
            kept += 1;
        }
    }
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if keep.contains(stem) {
            continue;
        }
        if semver::Version::parse(stem).is_err() {
            continue; // 只回收 <version>.*，不碰 local-* 或人工放入的其他文件
        }
        if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("luapkg") | Some("json")
        ) {
            let _ = std::fs::remove_file(path);
        }
    }
    Ok(())
}

/// 读取缓存版本（rollback 用），并校验 artifact 哈希。
pub(crate) fn read_cached(
    scripts_root: &Path,
    install_name: &str,
    version: &str,
) -> Result<(Vec<u8>, Sidecar), PackageError> {
    let dir = cache_dir(scripts_root, install_name)
        .ok_or_else(|| PackageError::not_found("version_not_cached", "安装名非法"))?;
    let sidecar_path = dir.join(format!("{version}.json"));
    let artifact_path = dir.join(format!("{version}.luapkg"));
    if !sidecar_path.is_file() || !artifact_path.is_file() {
        return Err(PackageError::not_found(
            "version_not_cached",
            format!("{install_name}@{version} 不在本地缓存"),
        ));
    }
    let sidecar: Sidecar = serde_json::from_slice(
        &std::fs::read(&sidecar_path)
            .map_err(|e| PackageError::internal(format!("读取缓存 sidecar 失败: {e}")))?,
    )
    .map_err(|e| PackageError::internal(format!("缓存 sidecar 非法: {e}")))?;
    if sidecar.version != version || sidecar.install_name != install_name {
        return Err(PackageError::internal("缓存 sidecar 身份与请求不符"));
    }
    let artifact = std::fs::read(&artifact_path)
        .map_err(|e| PackageError::internal(format!("读取缓存 artifact 失败: {e}")))?;
    let actual = sha256_hex(&artifact);
    if actual != sidecar.artifact_sha256 {
        return Err(PackageError::bad_request(
            "hash_mismatch",
            format!(
                "缓存 artifact sha256 不符：声明 {}，实际 {actual}",
                sidecar.artifact_sha256
            ),
        ));
    }
    Ok((artifact, sidecar))
}

/// 供 ops 复用：从缓存元数据恢复安装。
pub(crate) fn meta_from_cached(sidecar: &Sidecar) -> InstallMeta {
    InstallMeta {
        source: sidecar.source,
        trust: sidecar.trust,
        channel: sidecar.channel.clone(),
    }
}

/// 缓存清理（remove purge_cache）。
pub(crate) fn purge_cache(scripts_root: &Path, install_name: &str) {
    if let Some(dir) = cache_dir(scripts_root, install_name) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 离线 bundle 安装不经过目录，但仍应以 signed_bundle 记录。
pub(crate) fn bundle_meta(channel: Option<String>) -> InstallMeta {
    InstallMeta {
        source: PackageSource::Bundle,
        trust: PackageTrust::SignedBundle,
        channel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    fn tmp(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rsiot-install-{}-{tag}-{}",
            std::process::id(),
            super::super::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn package(version: &str, marker: &str) -> Vec<u8> {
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
            writer.write_all(marker.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn meta() -> InstallMeta {
        InstallMeta {
            source: PackageSource::Import,
            trust: PackageTrust::UnsignedImport,
            channel: None,
        }
    }

    #[test]
    fn validate_bytes_checks_without_writing() {
        let root = tmp("validate");
        let bytes = package("1.0.0", "function collect() end");
        let (manifest, warnings, install_name) = validate_bytes(&root, &bytes).unwrap();
        assert_eq!(manifest.id, "viccom/demo");
        assert_eq!(install_name, "viccom__demo");
        assert!(warnings.is_empty());
        assert!(!root.join("viccom__demo").exists(), "dry-run 不落盘");
        assert!(!root.join("_packages").exists());

        let bad = package("1.0.0", "-- @role transform\nfunction on_timer() end");
        let err = validate_bytes(&root, &bad).unwrap_err();
        assert_eq!(err.code, "manifest_mismatch");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_creates_sidecar_and_cache_and_detects_modified() {
        let root = tmp("install");
        let out = install_bytes(&root, &package("1.0.0", "v1"), &meta(), false, 3).unwrap();
        assert_eq!(out.package.install_name, "viccom__demo");
        assert!(root.join("viccom__demo/.package.json").is_file());
        assert!(root.join("_packages/viccom/demo/1.0.0.luapkg").is_file());
        assert!(root.join("_packages/viccom/demo/1.0.0.json").is_file());

        let sidecar = sidecar::read(&root.join("viccom__demo")).unwrap().unwrap();
        assert!(!sidecar::modified(&root.join("viccom__demo"), &sidecar));
        std::fs::write(root.join("viccom__demo/main.lua"), "local").unwrap();
        assert!(sidecar::modified(&root.join("viccom__demo"), &sidecar));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn local_collision_and_modified_guard() {
        let root = tmp("collision");
        std::fs::create_dir_all(root.join("viccom__demo")).unwrap();
        std::fs::write(root.join("viccom__demo/main.lua"), "local").unwrap();
        let err = install_bytes(&root, &package("1.0.0", "v1"), &meta(), false, 3).unwrap_err();
        assert_eq!(err.code, "local_collision");

        std::fs::remove_dir_all(root.join("viccom__demo")).unwrap();
        install_bytes(&root, &package("1.0.0", "v1"), &meta(), false, 3).unwrap();
        std::fs::write(root.join("viccom__demo/main.lua"), "edited").unwrap();
        let err = install_bytes(&root, &package("1.1.0", "v2"), &meta(), false, 3).unwrap_err();
        assert_eq!(err.code, "locally_modified");

        install_bytes(&root, &package("1.1.0", "v2"), &meta(), true, 3).unwrap();
        let cache = root.join("_packages/viccom/demo");
        assert!(
            std::fs::read_dir(cache)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("local-")),
            "覆盖前应有 local-* 快照"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_retention_keeps_current_plus_recent() {
        let root = tmp("prune");
        for (version, marker) in [
            ("1.0.0", "a"),
            ("1.1.0", "b"),
            ("1.2.0", "c"),
            ("1.3.0", "d"),
        ] {
            install_bytes(&root, &package(version, marker), &meta(), true, 3).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let cache = root.join("_packages/viccom/demo");
        let mut versions: Vec<String> = std::fs::read_dir(cache)
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.strip_suffix(".luapkg").map(str::to_string)
            })
            .collect();
        versions.sort();
        assert_eq!(versions, vec!["1.1.0", "1.2.0", "1.3.0"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_cached_roundtrip() {
        let root = tmp("cache-read");
        install_bytes(&root, &package("1.0.0", "v1"), &meta(), false, 3).unwrap();
        let (bytes, sidecar) = read_cached(&root, "viccom__demo", "1.0.0").unwrap();
        assert_eq!(sidecar.version, "1.0.0");
        assert_eq!(sha256_hex(&bytes), sidecar.artifact_sha256);
        assert_eq!(
            read_cached(&root, "viccom__demo", "9.9.9")
                .unwrap_err()
                .code,
            "version_not_cached"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_non_utf8_lua() {
        let root = tmp("utf8");
        let manifest = br#"{"schema":1,"kind":"script","id":"viccom/demo","version":"1.0.0","name":"Demo","description":"demo","license":"MIT","entrypoint":"main.lua","runtime":{"kind":"rs-iot-lua","api_ver":1,"features":[],"roles":["collector"]},"dependencies":[]}"#;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            writer
                .start_file("manifest.json", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(manifest).unwrap();
            writer
                .start_file("main.lua", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(&[0xff, 0xfe, 0x00]).unwrap();
            writer.finish().unwrap();
        }
        let err = install_bytes(&root, &cursor.into_inner(), &meta(), false, 3).unwrap_err();
        assert_eq!(err.code, "manifest_invalid");
        let _ = std::fs::remove_dir_all(&root);
    }
}
