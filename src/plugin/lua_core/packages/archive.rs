//! `.luapkg` / `.luabundle` ZIP 解包安全（manifest v1 §2.1）。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};

use super::{
    is_sha256_hex, PackageError, MAX_ARCHIVE_BYTES, MAX_BUNDLE_BYTES, MAX_ENTRIES, MAX_FILE_BYTES,
    MAX_MANIFEST_BYTES, MAX_UNPACKED_BYTES,
};

const ALLOWED_EXTENSIONS: &[&str] = &["lua", "md", "txt", "json", "yaml", "yml", "png"];
/// 离线 bundle 解压后上限（内含已压缩的 .luapkg，适度放宽）。
const MAX_BUNDLE_UNPACKED: u64 = 64 * 1024 * 1024;
const MAX_INDEX_BYTES: u64 = 8 * 1024 * 1024;

/// 解包后的单包内容（文件相对路径 + 原始字节）。
#[derive(Debug)]
pub(crate) struct ExtractedPackage {
    pub(crate) files: Vec<(String, Vec<u8>)>,
    pub(crate) manifest_bytes: Vec<u8>,
}

impl ExtractedPackage {
    pub(crate) fn file(&self, path: &str) -> Option<&[u8]> {
        self.files
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, b)| b.as_slice())
    }
}

/// 离线 bundle 内容。
#[derive(Debug)]
pub(crate) struct ExtractedBundle {
    pub(crate) index_bytes: Vec<u8>,
    pub(crate) sig_bytes: Vec<u8>,
    pub(crate) artifacts: BTreeMap<String, Vec<u8>>,
}

/// 读取并校验 `.luapkg`（只解包，不落盘）。
pub(crate) fn extract_package(bytes: &[u8]) -> Result<ExtractedPackage, PackageError> {
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(PackageError::bad_request(
            "package_too_large",
            format!("压缩包超过 {} MiB", MAX_ARCHIVE_BYTES / 1024 / 1024),
        ));
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| PackageError::bad_request("invalid_archive", format!("ZIP 解析失败: {e}")))?;
    if archive.len() > MAX_ENTRIES {
        return Err(PackageError::bad_request(
            "package_too_large",
            format!("条目数 {} 超过 {MAX_ENTRIES}", archive.len()),
        ));
    }
    let mut files = Vec::new();
    let mut seen = BTreeSet::new();
    let mut total: u64 = 0;
    let mut has_main = false;
    let mut manifest_bytes = None;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|e| {
            PackageError::bad_request("invalid_archive", format!("读取条目失败: {e}"))
        })?;
        // zip 9：`name()` 返回 `Result<Cow<str>, ZipError>`（非 UTF-8 文件名的错误
        // 由此暴露），此前 2.x 直接返回 `&str`。非 UTF-8 = 非法包。
        let raw_name = entry
            .name()
            .map_err(|e| PackageError::bad_request("invalid_archive", format!("条目名非法: {e}")))?
            .into_owned();
        let is_dir = entry.is_dir();
        check_path(&raw_name, is_dir)?;
        if is_dir {
            continue;
        }
        if entry.encrypted() {
            return Err(PackageError::bad_request(
                "invalid_archive",
                format!("拒绝加密条目: {raw_name}"),
            ));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if file_type != 0 && file_type != 0o100000 {
                return Err(PackageError::bad_request(
                    "invalid_archive",
                    format!("拒绝非普通文件条目（mode={mode:o}）: {raw_name}"),
                ));
            }
        }
        let name = raw_name.as_str();
        if !allowed_file(name) {
            return Err(PackageError::bad_request(
                "forbidden_file",
                format!("文件类型不允许: {name}"),
            ));
        }
        let lower = name.to_ascii_lowercase();
        if !seen.insert(lower) {
            return Err(PackageError::bad_request(
                "invalid_archive",
                format!("归档内路径重复（大小写归一）: {name}"),
            ));
        }
        let declared = entry.size();
        if declared > MAX_FILE_BYTES {
            return Err(PackageError::bad_request(
                "package_too_large",
                format!("单文件超过 2 MiB: {name}"),
            ));
        }
        let mut content = Vec::new();
        entry
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut content)
            .map_err(|e| {
                PackageError::bad_request("invalid_archive", format!("解压 {name} 失败: {e}"))
            })?;
        if content.len() as u64 > MAX_FILE_BYTES {
            return Err(PackageError::bad_request(
                "package_too_large",
                format!("单文件解压后超过 2 MiB: {name}"),
            ));
        }
        total = total.saturating_add(content.len() as u64);
        if total > MAX_UNPACKED_BYTES {
            return Err(PackageError::bad_request(
                "package_too_large",
                format!("解压后超过 {} MiB", MAX_UNPACKED_BYTES / 1024 / 1024),
            ));
        }
        if name == "main.lua" {
            has_main = true;
        }
        if name == "manifest.json" {
            if content.len() as u64 > MAX_MANIFEST_BYTES {
                return Err(PackageError::bad_request(
                    "manifest_invalid",
                    "manifest.json 超过 64 KiB",
                ));
            }
            manifest_bytes = Some(content.clone());
        }
        files.push((name.to_string(), content));
    }
    if !has_main {
        return Err(PackageError::bad_request(
            "entrypoint_missing",
            "缺少根 main.lua",
        ));
    }
    let manifest_bytes = manifest_bytes
        .ok_or_else(|| PackageError::bad_request("entrypoint_missing", "缺少根 manifest.json"))?;
    Ok(ExtractedPackage {
        files,
        manifest_bytes,
    })
}

/// 安装前校验 artifact 内身份与目录/缓存声明一致（防索引条目与内容错配）。
pub(crate) fn verify_identity(
    bytes: &[u8],
    expected_id: &str,
    expected_version: &str,
    expected_manifest_sha256: &str,
) -> Result<(), PackageError> {
    let extracted = extract_package(bytes)?;
    let (manifest, raw) = super::manifest::parse(&extracted.manifest_bytes)?;
    if manifest.id != expected_id || manifest.version != expected_version {
        return Err(PackageError::bad_request(
            "manifest_mismatch",
            format!(
                "artifact 内 manifest 为 {}@{}，期望 {}@{}",
                manifest.id, manifest.version, expected_id, expected_version
            ),
        ));
    }
    let actual = super::manifest::sha256_canonical(&raw);
    if actual != expected_manifest_sha256 {
        return Err(PackageError::bad_request(
            "hash_mismatch",
            format!("manifest sha256 不符：期望 {expected_manifest_sha256}，实际 {actual}"),
        ));
    }
    Ok(())
}

/// 读取并做结构校验的离线 `.luabundle`（验签由调用方完成）。
pub(crate) fn extract_bundle(bytes: &[u8]) -> Result<ExtractedBundle, PackageError> {
    if bytes.len() > MAX_BUNDLE_BYTES {
        return Err(PackageError::bad_request(
            "package_too_large",
            format!("bundle 超过 {} MiB", MAX_BUNDLE_BYTES / 1024 / 1024),
        ));
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| {
        PackageError::bad_request("bundle_invalid", format!("bundle ZIP 解析失败: {e}"))
    })?;
    if archive.len() > MAX_ENTRIES * 2 {
        return Err(PackageError::bad_request(
            "package_too_large",
            format!("bundle 条目数 {} 过多", archive.len()),
        ));
    }
    let mut total = 0u64;
    let mut seen = BTreeSet::new();
    let mut index_bytes = None;
    let mut sig_bytes = None;
    let mut artifacts = BTreeMap::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|e| {
            PackageError::bad_request("bundle_invalid", format!("读取条目失败: {e}"))
        })?;
        let raw_name = entry
            .name()
            .map_err(|e| PackageError::bad_request("bundle_invalid", format!("条目名非法: {e}")))?
            .into_owned();
        let is_dir = entry.is_dir();
        check_path(&raw_name, is_dir)?;
        if is_dir {
            continue;
        }
        if entry.encrypted() {
            return Err(PackageError::bad_request(
                "bundle_invalid",
                format!("拒绝加密条目: {raw_name}"),
            ));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if file_type != 0 && file_type != 0o100000 {
                return Err(PackageError::bad_request(
                    "bundle_invalid",
                    format!("拒绝非普通文件条目（mode={mode:o}）: {raw_name}"),
                ));
            }
        }
        let lower = raw_name.to_ascii_lowercase();
        if !seen.insert(lower) {
            return Err(PackageError::bad_request(
                "bundle_invalid",
                format!("bundle 内路径重复: {raw_name}"),
            ));
        }
        let limit = match raw_name.as_str() {
            "index.json" => MAX_INDEX_BYTES,
            "index.json.sig" => 128,
            name if bundle_artifact_name(name).is_some() => MAX_ARCHIVE_BYTES,
            _ => {
                return Err(PackageError::bad_request(
                    "bundle_invalid",
                    format!("bundle 含非法条目: {raw_name}"),
                ))
            }
        };
        if entry.size() > limit {
            return Err(PackageError::bad_request(
                "package_too_large",
                format!("bundle 条目过大: {raw_name}"),
            ));
        }
        let mut content = Vec::new();
        entry
            .take(limit + 1)
            .read_to_end(&mut content)
            .map_err(|e| {
                PackageError::bad_request("bundle_invalid", format!("解压 {raw_name} 失败: {e}"))
            })?;
        if content.len() as u64 > limit {
            return Err(PackageError::bad_request(
                "package_too_large",
                format!("bundle 条目解压后过大: {raw_name}"),
            ));
        }
        total = total.saturating_add(content.len() as u64);
        if total > MAX_BUNDLE_UNPACKED {
            return Err(PackageError::bad_request(
                "package_too_large",
                "bundle 解压后过大",
            ));
        }
        match raw_name.as_str() {
            "index.json" => index_bytes = Some(content),
            "index.json.sig" => sig_bytes = Some(content),
            name => {
                let sha = bundle_artifact_name(name).expect("matched above");
                artifacts.insert(sha.to_string(), content);
            }
        }
    }
    Ok(ExtractedBundle {
        index_bytes: index_bytes
            .ok_or_else(|| PackageError::bad_request("bundle_invalid", "bundle 缺少 index.json"))?,
        sig_bytes: sig_bytes.ok_or_else(|| {
            PackageError::bad_request("bundle_invalid", "bundle 缺少 index.json.sig")
        })?,
        artifacts,
    })
}

fn bundle_artifact_name(name: &str) -> Option<&str> {
    let sha = name.strip_prefix("artifacts/")?.strip_suffix(".luapkg")?;
    is_sha256_hex(sha).then_some(sha)
}

fn allowed_file(name: &str) -> bool {
    if name == "LICENSE" {
        // 容忍规范中建议的裸 LICENSE（Hub 上传器当前只接受带扩展名，消费端放宽）。
        return true;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    ALLOWED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
}

fn check_path(raw: &str, is_dir: bool) -> Result<(), PackageError> {
    let name = if is_dir {
        raw.trim_end_matches('/')
    } else {
        raw
    };
    if name.is_empty() {
        return Err(PackageError::bad_request("path_traversal", "空路径"));
    }
    if name.starts_with('/') {
        return Err(PackageError::bad_request(
            "path_traversal",
            format!("绝对路径: {raw}"),
        ));
    }
    if name.contains('\\') || name.contains(':') || name.contains('\0') {
        return Err(PackageError::bad_request(
            "path_traversal",
            format!("路径含非法字符: {raw}"),
        ));
    }
    for segment in name.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(PackageError::bad_request(
                "path_traversal",
                format!("路径含非法段: {raw}"),
            ));
        }
        let stem = segment
            .split('.')
            .next()
            .unwrap_or(segment)
            .to_ascii_uppercase();
        if matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        ) {
            return Err(PackageError::bad_request(
                "path_traversal",
                format!("Windows 保留设备名: {raw}"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn zip_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            for (name, content) in entries {
                writer
                    .start_file(*name, SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(content).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn manifest() -> Vec<u8> {
        br#"{"schema":1}"#.to_vec()
    }

    #[test]
    fn extracts_valid_package() {
        let bytes = zip_with(&[
            ("manifest.json", &manifest()),
            ("main.lua", b"function collect() end"),
            ("lib/util.lua", b"return {}"),
            ("LICENSE", b"MIT"),
        ]);
        let pkg = extract_package(&bytes).unwrap();
        assert_eq!(pkg.manifest_bytes, manifest());
        assert_eq!(pkg.file("main.lua").unwrap(), b"function collect() end");
    }

    #[test]
    fn rejects_traversal_and_bad_extensions_and_missing_entrypoint() {
        let bad_path = zip_with(&[
            ("manifest.json", &manifest()),
            ("main.lua", b"x"),
            ("../evil.lua", b"x"),
        ]);
        assert_eq!(
            extract_package(&bad_path).unwrap_err().code,
            "path_traversal"
        );

        let bad_ext = zip_with(&[
            ("manifest.json", &manifest()),
            ("main.lua", b"x"),
            ("run.sh", b"#!/bin/sh"),
        ]);
        assert_eq!(
            extract_package(&bad_ext).unwrap_err().code,
            "forbidden_file"
        );

        let missing = zip_with(&[("manifest.json", &manifest()), ("lib/x.lua", b"x")]);
        assert_eq!(
            extract_package(&missing).unwrap_err().code,
            "entrypoint_missing"
        );
    }

    #[test]
    fn rejects_duplicate_case_insensitive_names() {
        let bytes = zip_with(&[
            ("manifest.json", &manifest()),
            ("main.lua", b"x"),
            ("Lib/a.lua", b"x"),
            ("lib/A.lua", b"x"),
        ]);
        assert_eq!(extract_package(&bytes).unwrap_err().code, "invalid_archive");
    }

    #[test]
    fn bundle_extracts_index_signature_and_artifacts() {
        let sha = "a".repeat(64);
        let artifact = format!("artifacts/{sha}.luapkg");
        let bytes = zip_with(&[
            ("index.json", b"{}"),
            ("index.json.sig", &[0u8; 64]),
            (artifact.as_str(), b"pkg"),
        ]);
        let bundle = extract_bundle(&bytes).unwrap();
        assert_eq!(bundle.index_bytes, b"{}");
        assert_eq!(bundle.artifacts.get(&sha).unwrap(), b"pkg");
    }

    #[test]
    fn bundle_rejects_unknown_entries() {
        let bytes = zip_with(&[
            ("index.json", b"{}"),
            ("index.json.sig", &[0u8; 64]),
            ("README.md", b"x"),
        ]);
        assert_eq!(extract_bundle(&bytes).unwrap_err().code, "bundle_invalid");
    }
}
