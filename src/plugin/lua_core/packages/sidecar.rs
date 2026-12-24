//! 托管包权威 sidecar `.package.json` 的读写与本地修改检测。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::manifest::PackageManifest;
use super::{
    install_name_for, is_sha256_hex, now_unix, sha256_hex, InstalledPackage, PackageError,
    PackageSource, PackageTrust, SIDECAR_FILE,
};

/// 托管包 sidecar（安装器写入，包内 `@source` 不作为信任依据）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Sidecar {
    pub(crate) schema: u32,
    pub(crate) id: String,
    pub(crate) install_name: String,
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) channel: Option<String>,
    pub(crate) kind: String,
    pub(crate) source: PackageSource,
    pub(crate) trust: PackageTrust,
    pub(crate) artifact_sha256: String,
    pub(crate) manifest_sha256: String,
    pub(crate) installed_at: u64,
    /// 原始 manifest（保留未知字段，详情端点原样返回）。
    pub(crate) manifest: serde_json::Value,
    /// 安装时文件哈希（相对路径 → sha256），用于 `modified` 判定。
    #[serde(default)]
    pub(crate) files: BTreeMap<String, String>,
}

impl Sidecar {
    pub(crate) fn summary(&self) -> InstalledPackage {
        InstalledPackage {
            install_name: self.install_name.clone(),
            id: self.id.clone(),
            version: self.version.clone(),
            channel: self.channel.clone(),
            kind: self.kind.clone(),
            roles: parsed_manifest(self)
                .map(|m| m.runtime.roles)
                .unwrap_or_default(),
            source: self.source,
            trust: self.trust,
            artifact_sha256: self.artifact_sha256.clone(),
            installed_at: self.installed_at,
        }
    }
}

fn parsed_manifest(sidecar: &Sidecar) -> Option<PackageManifest> {
    serde_json::from_value(sidecar.manifest.clone()).ok()
}

pub(crate) fn sidecar_path(package_dir: &Path) -> PathBuf {
    package_dir.join(SIDECAR_FILE)
}

pub(crate) fn is_managed(package_dir: &Path) -> bool {
    sidecar_path(package_dir).is_file()
}

/// 读取 sidecar；不存在返回 None，损坏/身份不符返回 `manifest_invalid`。
pub(crate) fn read(package_dir: &Path) -> Result<Option<Sidecar>, PackageError> {
    let path = sidecar_path(package_dir);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| PackageError::internal(format!("读取 {} 失败: {e}", path.display())))?;
    let sidecar: Sidecar = serde_json::from_slice(&bytes)
        .map_err(|e| PackageError::internal(format!("解析 {} 失败: {e}", path.display())))?;
    validate(&sidecar)?;
    Ok(Some(sidecar))
}

fn validate(sidecar: &Sidecar) -> Result<(), PackageError> {
    if sidecar.schema != 1 {
        return Err(PackageError::internal(format!(
            "sidecar schema={} 不支持",
            sidecar.schema
        )));
    }
    if install_name_for(&sidecar.id).as_deref() != Some(sidecar.install_name.as_str()) {
        return Err(PackageError::internal(
            "sidecar id 与 install_name 不一致（文件被手工改写？）",
        ));
    }
    if semver::Version::parse(&sidecar.version).is_err() {
        return Err(PackageError::internal("sidecar version 非 SemVer"));
    }
    if !is_sha256_hex(&sidecar.artifact_sha256) || !is_sha256_hex(&sidecar.manifest_sha256) {
        return Err(PackageError::internal("sidecar 哈希字段非法"));
    }
    Ok(())
}

/// 写 sidecar（临时文件 + rename，避免半截 JSON）。
pub(crate) fn write(package_dir: &Path, sidecar: &Sidecar) -> Result<(), PackageError> {
    let bytes = serde_json::to_vec_pretty(sidecar)
        .map_err(|e| PackageError::internal(format!("序列化 sidecar 失败: {e}")))?;
    let path = sidecar_path(package_dir);
    let tmp = package_dir.join(format!("{SIDECAR_FILE}.tmp"));
    std::fs::write(&tmp, &bytes)
        .map_err(|e| PackageError::internal(format!("写 sidecar 失败: {e}")))?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| PackageError::internal(format!("替换 sidecar 失败: {e}")))?;
    Ok(())
}

/// 安装时文件哈希表。
pub(crate) fn file_hashes(files: &[(String, Vec<u8>)]) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(path, bytes)| (path.clone(), sha256_hex(bytes)))
        .collect()
}

/// 当前目录是否偏离 sidecar 记录（缺失/内容变化/新增文件均算 modified）。
///
/// 忽略 `.package.json`、`.package.json.tmp` 与顶层 `versions/`（本地版本快照）。
pub(crate) fn modified(package_dir: &Path, sidecar: &Sidecar) -> bool {
    let mut current = BTreeMap::new();
    if collect_files(package_dir, package_dir, &mut current).is_err() {
        return true;
    }
    if current.len() != sidecar.files.len() {
        return true;
    }
    current
        .iter()
        .any(|(path, hash)| sidecar.files.get(path) != Some(hash))
}

fn collect_files(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), std::io::Error> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path == root.join(SIDECAR_FILE) || name == format!("{SIDECAR_FILE}.tmp") {
            continue;
        }
        if dir == root && name == "versions" && path.is_dir() {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            // 符号链接不是包内合法内容；标记为当前文件集合的一部分（必然 mismatch）。
            out.insert(rel_path(root, &path), "symlink".into());
            continue;
        }
        if meta.is_dir() {
            collect_files(root, &path, out)?;
            continue;
        }
        let bytes = std::fs::read(&path)?;
        out.insert(rel_path(root, &path), sha256_hex(&bytes));
    }
    Ok(())
}

fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// 构造新 sidecar（安装器内部使用）。
#[expect(
    clippy::too_many_arguments,
    reason = "安装器一次性组装 sidecar；字段来自独立来源，拆结构体只会把噪音移到调用点"
)]
pub(crate) fn build(
    id: &str,
    install_name: &str,
    version: &str,
    channel: Option<String>,
    kind: &str,
    source: PackageSource,
    trust: PackageTrust,
    artifact_sha256: String,
    manifest_sha256: String,
    manifest: serde_json::Value,
    files: BTreeMap<String, String>,
) -> Sidecar {
    Sidecar {
        schema: 1,
        id: id.to_string(),
        install_name: install_name.to_string(),
        version: version.to_string(),
        channel,
        kind: kind.to_string(),
        source,
        trust,
        artifact_sha256,
        manifest_sha256,
        installed_at: now_unix(),
        manifest,
        files,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::lua_core::packages::sha256_hex;

    fn tmp(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rsiot-sidecar-{}-{tag}-{}",
            std::process::id(),
            now_unix()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn sample(dir: &Path) -> Sidecar {
        std::fs::write(dir.join("main.lua"), "print(1)").unwrap();
        let files = BTreeMap::from([("main.lua".to_string(), sha256_hex(b"print(1)"))]);
        build(
            "viccom/demo",
            "viccom__demo",
            "1.0.0",
            Some("stable".into()),
            "script",
            PackageSource::Import,
            PackageTrust::UnsignedImport,
            "a".repeat(64),
            "b".repeat(64),
            serde_json::json!({"schema": 1}),
            files,
        )
    }

    #[test]
    fn write_read_and_modified_detection() {
        let dir = tmp("rw");
        let sidecar = sample(&dir);
        write(&dir, &sidecar).unwrap();
        let read_back = read(&dir).unwrap().unwrap();
        assert_eq!(read_back.id, "viccom/demo");
        assert!(!modified(&dir, &read_back));

        std::fs::write(dir.join("main.lua"), "print(2)").unwrap();
        assert!(modified(&dir, &read_back));

        std::fs::write(dir.join("main.lua"), "print(1)").unwrap();
        std::fs::write(dir.join("extra.lua"), "x").unwrap();
        assert!(modified(&dir, &read_back), "新增文件也算 modified");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn versions_and_sidecar_are_ignored() {
        let dir = tmp("ignore");
        let sidecar = sample(&dir);
        write(&dir, &sidecar).unwrap();
        std::fs::create_dir_all(dir.join("versions")).unwrap();
        std::fs::write(dir.join("versions/1.lua"), "old").unwrap();
        assert!(!modified(&dir, &sidecar));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
