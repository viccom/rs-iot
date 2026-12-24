//! 托管 Lua 包（`.luapkg`）消费端。
//!
//! 设计权威源：`../iot-script-hub/docs/designs/2026-12-24-luapkg-manifest-v1.md`
//! 与 `2026-12-24-script-hub-api-draft.md` §4–§6。本模块只负责**宿主侧**：
//! 验签目录、兼容预检、解包安全、安装/缓存/回滚/detach/remove 与 sidecar。
//!
//! 目录约定（相对 `scripts_root`）：
//! - `scripts/<install_name>/`：当前安装的托管包，权威元数据 `.package.json`
//! - `scripts/_packages/<publisher>/<name>/<version>.luapkg` + `<version>.json`
//! - `scripts/_packages.tmp/<install_name>/`：解包与原子替换临时区
//!
//! 保留目录 `_lib` / `_stdlib` / `_packages` / `_packages.tmp` 不参与脚本名扫描。

pub(crate) mod archive;
pub(crate) mod bundle;
pub(crate) mod index;
pub(crate) mod install;
pub(crate) mod manifest;
pub(crate) mod ops;
pub(crate) mod params;
pub(crate) mod query;
pub(crate) mod sidecar;
pub(crate) mod signature;
#[cfg(feature = "lua-http")]
pub(crate) mod sync;

use serde::{Deserialize, Serialize};

/// 脚本根下的保留目录（脚本列表/名称解析必须拒绝）。
pub(crate) const RESERVED_SCRIPT_DIRS: &[&str] = &["_lib", "_stdlib", "_packages", "_packages.tmp"];

/// 托管包 sidecar 文件名。
pub(crate) const SIDECAR_FILE: &str = ".package.json";

/// 本宿主支持的角色（V1，与 manifest v1 §4.4.1 对齐）。
pub(crate) const HOST_ROLES: &[&str] = &["collector", "mqtt-north", "transform"];

/// manifest v1 封闭权限集（仅展示/审计，不据此提权）。
pub(crate) const HOST_PERMISSIONS: &[&str] = &[
    "link", "http", "data", "state", "secrets", "events", "commands", "logs",
];

/// 归档压缩后上限（manifest v1 §2.1；API 单包请求体上限 6 MiB）。
pub(crate) const MAX_ARCHIVE_BYTES: u64 = 5 * 1024 * 1024;
/// 解压后总大小上限。
pub(crate) const MAX_UNPACKED_BYTES: u64 = 20 * 1024 * 1024;
/// 单文件解压后上限。
pub(crate) const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// 归档条目数上限。
pub(crate) const MAX_ENTRIES: usize = 256;
/// `manifest.json` 大小上限。
pub(crate) const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// 离线 bundle 大小上限。
pub(crate) const MAX_BUNDLE_BYTES: usize = 20 * 1024 * 1024;

/// 内置官方目录验签公钥（与 stdlib `VERIFY_KEYS` 相互独立）。
///
/// 目前尚无正式官方 Hub 公钥；自建 Hub 通过配置 `lua_package_verify_keys`
/// 注入信任锚。正式发布后在此追加，轮换走多钥并存。
pub(crate) const OFFICIAL_VERIFY_KEYS: &[[u8; 32]] = &[];

/// 包来源（sidecar 权威字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PackageSource {
    /// 在线目录同步。
    Hub,
    /// 离线签名 bundle。
    Bundle,
    /// 单包离线导入。
    Import,
}

/// 信任级别（sidecar 权威字段，仅展示/审计）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PackageTrust {
    /// 在线签名目录。
    SignedCatalog,
    /// 离线签名 bundle。
    SignedBundle,
    /// 单包导入（未验签）。
    UnsignedImport,
}

impl PackageTrust {
    #[cfg(test)]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::SignedCatalog => "signed_catalog",
            Self::SignedBundle => "signed_bundle",
            Self::UnsignedImport => "unsigned_import",
        }
    }
}

/// 安装来源元数据。
#[derive(Debug, Clone)]
pub(crate) struct InstallMeta {
    pub(crate) source: PackageSource,
    pub(crate) trust: PackageTrust,
    pub(crate) channel: Option<String>,
}

/// 面向 API 的包错误：携带契约错误码 + HTTP 状态 + 可选附加字段。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct PackageError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    #[serde(skip)]
    pub(crate) status: u16,
    #[serde(skip_serializing_if = "serde_json::Value::is_null")]
    pub(crate) extra: serde_json::Value,
}

impl PackageError {
    pub(crate) fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            status,
            extra: serde_json::Value::Null,
        }
    }

    pub(crate) fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(400, code, message)
    }

    pub(crate) fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(404, code, message)
    }

    pub(crate) fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(409, code, message)
    }

    pub(crate) fn bad_gateway(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(502, code, message)
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(500, "internal_error", message)
    }

    pub(crate) fn with_extra(mut self, extra: serde_json::Value) -> Self {
        self.extra = extra;
        self
    }
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for PackageError {}

/// 已安装包摘要（列表/详情共用）。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct InstalledPackage {
    pub(crate) install_name: String,
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) channel: Option<String>,
    pub(crate) kind: String,
    pub(crate) roles: Vec<String>,
    pub(crate) source: PackageSource,
    pub(crate) trust: PackageTrust,
    pub(crate) artifact_sha256: String,
    pub(crate) installed_at: u64,
}

/// SHA-256 → 小写 hex。
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 当前 unix 秒。
pub(crate) fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `publisher/name` 段规则（manifest v1 §4.1）。
pub(crate) fn valid_id_segment(seg: &str) -> bool {
    let mut chars = seg.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && (2..=63).contains(&seg.len())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// 校验 `publisher/name` 并切开。
pub(crate) fn split_package_id(id: &str) -> Option<(&str, &str)> {
    let (publisher, name) = id.split_once('/')?;
    if publisher.contains('/') || name.contains('/') {
        return None;
    }
    (valid_id_segment(publisher) && valid_id_segment(name)).then_some((publisher, name))
}

/// `install_name = <publisher>__<name>`（双下划线；段内无下划线，映射无碰撞）。
pub(crate) fn install_name_for(id: &str) -> Option<String> {
    let (publisher, name) = split_package_id(id)?;
    Some(format!("{publisher}__{name}"))
}

/// 解析并校验安装名。
pub(crate) fn parse_install_name(install_name: &str) -> Option<(&str, &str)> {
    let (publisher, name) = install_name.split_once("__")?;
    if publisher.contains("__") || name.contains("__") {
        return None;
    }
    (valid_id_segment(publisher) && valid_id_segment(name)).then_some((publisher, name))
}

/// 安装名 → 包 id（不校验，仅格式已知时使用）。
#[cfg(test)]
pub(crate) fn package_id_for(install_name: &str) -> Option<String> {
    let (publisher, name) = parse_install_name(install_name)?;
    Some(format!("{publisher}/{name}"))
}

/// 解码 32 字节 ed25519 公钥 hex（接受 64 位小写/大写 hex）。
pub(crate) fn decode_key_hex(value: &str) -> Result<[u8; 32], PackageError> {
    let value = value.trim();
    if value.len() != 64 {
        return Err(PackageError::bad_request(
            "manifest_invalid",
            format!("验签公钥必须是 64 位 hex（实际 {} 位）", value.len()),
        ));
    }
    let mut out = [0u8; 32];
    for (i, chunk) in value.as_bytes().chunks(2).enumerate() {
        let hi = hex_nibble(chunk[0]).ok_or_else(|| {
            PackageError::bad_request("manifest_invalid", "验签公钥含非 hex 字符")
        })?;
        let lo = hex_nibble(chunk[1]).ok_or_else(|| {
            PackageError::bad_request("manifest_invalid", "验签公钥含非 hex 字符")
        })?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 小写 hex 字符串是否恰好 64 位。
pub(crate) fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_and_install_name_roundtrip() {
        assert_eq!(
            split_package_id("viccom/modbus-meter").unwrap(),
            ("viccom", "modbus-meter")
        );
        assert_eq!(
            install_name_for("viccom/modbus-meter").as_deref(),
            Some("viccom__modbus-meter")
        );
        assert_eq!(
            parse_install_name("viccom__modbus-meter").unwrap(),
            ("viccom", "modbus-meter")
        );
        assert_eq!(
            package_id_for("viccom__modbus-meter").as_deref(),
            Some("viccom/modbus-meter")
        );
    }

    #[test]
    fn id_rules_reject_bad_segments() {
        for bad in [
            "Viccom/x",
            "v/x",
            "viccom/x_y",
            "viccom/x/y",
            "viccom/",
            "/x",
            "a/b",
        ] {
            assert!(split_package_id(bad).is_none(), "应拒绝 {bad}");
        }
        assert!(parse_install_name("viccom_modbus").is_none());
        assert!(parse_install_name("Viccom__x").is_none());
    }

    #[test]
    fn key_hex_decoding() {
        let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let bytes = decode_key_hex(key).unwrap();
        assert_eq!(bytes[0], 0x01);
        assert_eq!(bytes[31], 0xef);
        assert!(decode_key_hex("zz").is_err());
    }
}
