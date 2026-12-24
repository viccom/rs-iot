//! `manifest.json` v1 消费端解析与兼容预检。
//!
//! 消费端策略：**忽略未知字段**，只对已定义字段的非法取值拒绝（manifest v1 §4.9）。
//! Hub 侧严格、边缘侧宽容——未来加字段不锁死旧宿主。

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

use super::{valid_id_segment, PackageError, HOST_PERMISSIONS, HOST_ROLES, MAX_MANIFEST_BYTES};
use crate::plugin::lua_core::capability::{CUR_API_VER, MIN_API_VER};

/// 宿主能力快照（compiled features + 角色 + 本地 stdlib 版本）。
#[derive(Debug, Clone)]
pub(crate) struct HostCaps {
    pub(crate) features: Vec<&'static str>,
    pub(crate) roles: &'static [&'static str],
    pub(crate) stdlib_version: Option<String>,
}

impl HostCaps {
    /// 当前宿主编译面 + 本地 `_stdlib/.index.json` 版本。
    pub(crate) fn current(scripts_root: &Path) -> Self {
        let mut features = vec!["lua"];
        if cfg!(feature = "lua-http") {
            features.push("lua-http");
        }
        Self {
            features,
            roles: HOST_ROLES,
            stdlib_version: crate::plugin::lua_core::stdlib_sync::read_index(scripts_root)
                .map(|index| index.version),
        }
    }
}

/// `runtime` 兼容声明。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Runtime {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) rs_iot: Option<String>,
    pub(crate) api_ver: u32,
    #[serde(default)]
    pub(crate) api_ver_max: Option<u32>,
    #[serde(default)]
    pub(crate) stdlib: Option<String>,
    #[serde(default)]
    pub(crate) features: Vec<String>,
    #[serde(default)]
    pub(crate) roles: Vec<String>,
}

/// manifest v1 的已定义字段（未知字段由 serde 默认忽略）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PackageManifest {
    pub(crate) schema: u32,
    pub(crate) kind: String,
    pub(crate) id: String,
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) license: String,
    #[serde(default)]
    pub(crate) entrypoint: String,
    pub(crate) runtime: Runtime,
    #[serde(default)]
    pub(crate) permissions: Vec<String>,
    #[serde(default)]
    pub(crate) dependencies: Vec<serde_json::Value>,
    #[serde(default)]
    pub(crate) tags: Vec<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) params: Vec<serde_json::Value>,
    #[serde(default)]
    pub(crate) applicability: Vec<serde_json::Value>,
}

/// 解析 manifest（保留原始 JSON 值，sidecar 原样存未知字段）。
pub(crate) fn parse(bytes: &[u8]) -> Result<(PackageManifest, serde_json::Value), PackageError> {
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(PackageError::bad_request(
            "manifest_invalid",
            format!("manifest.json 超过 {} KiB", MAX_MANIFEST_BYTES / 1024),
        ));
    }
    let raw: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| {
        PackageError::bad_request("manifest_invalid", format!("manifest JSON 非法: {e}"))
    })?;
    if !raw.is_object() {
        return Err(PackageError::bad_request(
            "manifest_invalid",
            "manifest.json 顶层必须是对象",
        ));
    }
    let parsed: PackageManifest = serde_json::from_value(raw.clone()).map_err(|e| {
        PackageError::bad_request("manifest_invalid", format!("manifest 字段非法: {e}"))
    })?;
    Ok((parsed, raw))
}

/// `manifest_sha256`：Hub 口径 = `sha256(canonical_json(manifest))`，不是原始文件字节哈希。
/// canonical 规则与 `model::sync::canonical_json` / Hub `domain::canonical` 一致：
/// 对象键字典序、数组保序、无多余空白。
pub(crate) fn sha256_canonical(raw: &serde_json::Value) -> String {
    super::sha256_hex(crate::model::sync::canonical_json(raw).as_bytes())
}

/// 形状 + 兼容预检（返回值仅承载可继续的 warning）。
pub(crate) fn validate(m: &PackageManifest, caps: &HostCaps) -> Result<Vec<String>, PackageError> {
    if m.schema != 1 {
        return Err(PackageError::bad_request(
            "unsupported_schema",
            format!("manifest schema={}，宿主只支持 1", m.schema),
        ));
    }
    if m.kind != "script" {
        return Err(PackageError::bad_request(
            "kind_unsupported",
            format!("kind={}，V1 只支持 script", m.kind),
        ));
    }
    let Some((publisher, name)) = m.id.split_once('/') else {
        return Err(PackageError::bad_request(
            "invalid_id",
            format!("id={:?} 不是 publisher/name", m.id),
        ));
    };
    if !valid_id_segment(publisher) || !valid_id_segment(name) || name.contains('/') {
        return Err(PackageError::bad_request(
            "invalid_id",
            format!("id={:?} 段名不合法", m.id),
        ));
    }
    if semver::Version::parse(&m.version).is_err() {
        return Err(PackageError::bad_request(
            "invalid_version",
            format!("version={:?} 不是严格 SemVer", m.version),
        ));
    }
    if m.name.trim().is_empty() || m.name.chars().count() > 80 {
        return Err(PackageError::bad_request(
            "manifest_invalid",
            "name 必须为 1–80 字符",
        ));
    }
    if m.description.trim().is_empty() || m.description.chars().count() > 500 {
        return Err(PackageError::bad_request(
            "manifest_invalid",
            "description 必须为 1–500 字符",
        ));
    }
    if m.license.trim().is_empty() {
        return Err(PackageError::bad_request(
            "license_missing",
            "license 必填（SPDX 或 SEE LICENSE IN <file>）",
        ));
    }
    if m.entrypoint != "main.lua" {
        return Err(PackageError::bad_request(
            "entrypoint_missing",
            format!("V1 entrypoint 必须为 main.lua（实际 {:?}）", m.entrypoint),
        ));
    }
    if m.runtime.kind != "rs-iot-lua" {
        return Err(PackageError::bad_request(
            "incompatible_runtime",
            format!("runtime.kind={:?}，宿主只支持 rs-iot-lua", m.runtime.kind),
        ));
    }
    let api_max = m.runtime.api_ver_max.unwrap_or(m.runtime.api_ver);
    if m.runtime.api_ver < 1 || api_max < m.runtime.api_ver {
        return Err(PackageError::bad_request(
            "manifest_invalid",
            "runtime.api_ver 必须 ≥1 且 api_ver_max ≥ api_ver",
        ));
    }
    if m.runtime.api_ver > CUR_API_VER || api_max < MIN_API_VER {
        return Err(PackageError::bad_request(
            "host_incompatible",
            format!(
                "包 API 区间 [{}, {}] 与宿主 [{}, {}] 无交集",
                m.runtime.api_ver, api_max, MIN_API_VER, CUR_API_VER
            ),
        ));
    }
    let mut seen_features = BTreeSet::new();
    for feature in &m.runtime.features {
        if !seen_features.insert(feature.as_str()) {
            return Err(PackageError::bad_request(
                "manifest_invalid",
                format!("runtime.features 重复: {feature}"),
            ));
        }
        if !caps.features.contains(&feature.as_str()) {
            return Err(PackageError::bad_request(
                "unsupported_feature",
                format!("包需要 feature {feature}，宿主编译面为 {:?}", caps.features),
            ));
        }
    }
    if m.runtime.roles.is_empty() {
        return Err(PackageError::bad_request(
            "unsupported_role",
            "runtime.roles 至少需要 1 项",
        ));
    }
    let mut seen_roles = BTreeSet::new();
    for role in &m.runtime.roles {
        if !seen_roles.insert(role.as_str()) {
            return Err(PackageError::bad_request(
                "manifest_invalid",
                format!("runtime.roles 重复: {role}"),
            ));
        }
        if !caps.roles.contains(&role.as_str()) {
            return Err(PackageError::bad_request(
                "unsupported_role",
                format!("包角色 {role} 宿主不支持（支持 {:?}）", caps.roles),
            ));
        }
    }
    let mut seen_permissions = BTreeSet::new();
    for permission in &m.permissions {
        if !seen_permissions.insert(permission.as_str()) {
            return Err(PackageError::bad_request(
                "manifest_invalid",
                format!("permissions 重复: {permission}"),
            ));
        }
        if !HOST_PERMISSIONS.contains(&permission.as_str()) {
            return Err(PackageError::bad_request(
                "manifest_invalid",
                format!("permissions 含未知值: {permission}"),
            ));
        }
    }
    if m.permissions.iter().any(|p| p == "http")
        && !m.runtime.features.iter().any(|f| f == "lua-http")
    {
        return Err(PackageError::bad_request(
            "manifest_invalid",
            "permissions 声明 http 时 runtime.features 必须包含 lua-http",
        ));
    }
    if !m.dependencies.is_empty() {
        return Err(PackageError::bad_request(
            "dependencies_not_supported",
            "V1 dependencies 必须为空",
        ));
    }
    if let Some(icon) = &m.icon {
        if !icon.ends_with(".png") || unsafe_rel_path(icon) {
            return Err(PackageError::bad_request(
                "manifest_invalid",
                format!("icon 必须是包内相对 .png 路径: {icon:?}"),
            ));
        }
    }

    let mut warnings = Vec::new();
    if let Some(req) = &m.runtime.stdlib {
        let range = parse_range(req)?;
        match &caps.stdlib_version {
            Some(version) => {
                let version = semver::Version::parse(version)
                    .map_err(|e| PackageError::internal(format!("本地 stdlib 版本非法: {e}")))?;
                if !range.matches(&version) {
                    return Err(PackageError::bad_request(
                        "stdlib_incompatible",
                        format!("包要求 stdlib {req}，本地为 {version}"),
                    ));
                }
            }
            None => warnings.push(format!(
                "本地无 stdlib index，跳过 stdlib 范围校验（{req}）"
            )),
        }
    }
    if let Some(req) = &m.runtime.rs_iot {
        let range = parse_range(req)?;
        let host = semver::Version::parse(env!("CARGO_PKG_VERSION"))
            .map_err(|e| PackageError::internal(format!("宿主版本非法: {e}")))?;
        if !range.matches(&host) {
            return Err(PackageError::bad_request(
                "host_incompatible",
                format!("包要求 rs-iot {req}，宿主为 {host}"),
            ));
        }
    }
    Ok(warnings)
}

/// `main.lua` 头部与 manifest 的关键声明一致性（只查显式声明，避免误伤存量写法）。
pub(crate) fn check_main_header(
    manifest: &PackageManifest,
    main_source: &str,
) -> Result<(), PackageError> {
    let header = crate::plugin::lua_core::manifest::parse(main_source).map_err(|e| {
        PackageError::bad_request(
            "manifest_mismatch",
            format!("main.lua manifest 头非法: {e}"),
        )
    })?;
    let explicit_api = main_source
        .lines()
        .any(|line| line.trim_start().starts_with("-- @api_ver"));
    if explicit_api && header.api_ver != manifest.runtime.api_ver {
        return Err(PackageError::bad_request(
            "manifest_mismatch",
            format!(
                "main.lua @api_ver={} 与 manifest runtime.api_ver={} 不一致",
                header.api_ver, manifest.runtime.api_ver
            ),
        ));
    }
    if let Some(role) = header.role {
        if !manifest.runtime.roles.iter().any(|r| r == &role) {
            return Err(PackageError::bad_request(
                "manifest_mismatch",
                format!("main.lua @role={role} 不在 manifest runtime.roles 中"),
            ));
        }
    }
    Ok(())
}

/// 目录索引条目的前置兼容检查（无需下载 artifact）。
pub(crate) fn precheck_index_entry(
    kind: &str,
    api_ver: u32,
    api_ver_max: Option<u32>,
    features: &[String],
    roles: &[String],
    stdlib: Option<&str>,
    caps: &HostCaps,
) -> Result<Vec<String>, PackageError> {
    if kind != "script" {
        return Err(PackageError::bad_request(
            "kind_unsupported",
            format!("目录条目 kind={kind}，V1 只支持 script"),
        ));
    }
    let api_max = api_ver_max.unwrap_or(api_ver);
    if api_ver > CUR_API_VER || api_max < MIN_API_VER {
        return Err(PackageError::bad_request(
            "host_incompatible",
            format!(
                "目录声明 API 区间 [{api_ver}, {api_max}] 与宿主 [{MIN_API_VER}, {CUR_API_VER}] 无交集"
            ),
        ));
    }
    for feature in features {
        if !caps.features.contains(&feature.as_str()) {
            return Err(PackageError::bad_request(
                "unsupported_feature",
                format!("目录条目需要 feature {feature}"),
            ));
        }
    }
    if roles.is_empty() {
        return Err(PackageError::bad_request(
            "unsupported_role",
            "目录条目 roles 为空",
        ));
    }
    for role in roles {
        if !caps.roles.contains(&role.as_str()) {
            return Err(PackageError::bad_request(
                "unsupported_role",
                format!("目录条目角色 {role} 宿主不支持"),
            ));
        }
    }
    let mut warnings = Vec::new();
    if let Some(req) = stdlib {
        let range = parse_range(req)?;
        match &caps.stdlib_version {
            Some(version) => {
                let version = semver::Version::parse(version)
                    .map_err(|e| PackageError::internal(format!("本地 stdlib 版本非法: {e}")))?;
                if !range.matches(&version) {
                    return Err(PackageError::bad_request(
                        "stdlib_incompatible",
                        format!("目录要求 stdlib {req}，本地为 {version}"),
                    ));
                }
            }
            None => warnings.push(format!(
                "本地无 stdlib index，跳过 stdlib 范围校验（{req}）"
            )),
        }
    }
    Ok(warnings)
}

/// 解析空格/逗号组合的范围表达式（`>=1.0 <2` → `>=1.0,<2`）。
pub(crate) fn parse_range(value: &str) -> Result<semver::VersionReq, PackageError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(semver::VersionReq::STAR);
    }
    let tokens: Vec<&str> = value
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|token| !token.is_empty())
        .collect();
    let mut comparators = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        if matches!(token, ">=" | "<=" | ">" | "<" | "=" | "~" | "^") {
            let Some(version) = tokens.get(i + 1) else {
                return Err(PackageError::bad_request(
                    "manifest_invalid",
                    format!("版本范围 {value:?} 运算符缺少版本号"),
                ));
            };
            comparators.push(format!("{token}{version}"));
            i += 2;
            continue;
        }
        if token.starts_with(">=")
            || token.starts_with("<=")
            || token.starts_with('>')
            || token.starts_with('<')
            || token.starts_with('=')
            || token.starts_with('~')
            || token.starts_with('^')
        {
            comparators.push(token.to_string());
        } else {
            // 裸版本按精确版本处理（避免 semver 的 caret 默认语义造成意外放宽）。
            comparators.push(format!("={token}"));
        }
        i += 1;
    }
    semver::VersionReq::parse(&comparators.join(",")).map_err(|e| {
        PackageError::bad_request("manifest_invalid", format!("版本范围 {value:?} 非法: {e}"))
    })
}

fn unsafe_rel_path(path: &str) -> bool {
    path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.contains('\0')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

/// 参数声明（消费端解析；与 Hub `ParsedParam` / manifest v1 §4.6 对齐）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParamSpec {
    pub(crate) name: String,
    /// `number` / `string` / `boolean`。
    pub(crate) ty: String,
    pub(crate) required: bool,
    pub(crate) default: Option<serde_json::Value>,
    pub(crate) description: Option<String>,
    pub(crate) enum_values: Option<Vec<String>>,
    pub(crate) min: Option<f64>,
    pub(crate) max: Option<f64>,
}

fn is_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn invalid_manifest(message: impl Into<String>) -> PackageError {
    PackageError::bad_request("manifest_invalid", message)
}

fn value_matches_type(ty: &str, value: &serde_json::Value) -> bool {
    match ty {
        "number" => value.is_number(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        _ => false,
    }
}

impl PackageManifest {
    /// 解析 `params` 声明（v1：name/type/required/default/description/enum/min/max）。
    pub(crate) fn param_specs(&self) -> Result<Vec<ParamSpec>, PackageError> {
        let mut specs: Vec<ParamSpec> = Vec::new();
        if self.params.len() > 64 {
            return Err(invalid_manifest("params 最多 64 项"));
        }
        for item in &self.params {
            let map = item
                .as_object()
                .ok_or_else(|| invalid_manifest("params 元素必须是对象"))?;
            let name = map
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            if name.is_empty() || name.chars().count() > 64 || !is_param_name(&name) {
                return Err(invalid_manifest(format!("参数名非法：{name:?}")));
            }
            if specs.iter().any(|spec| spec.name == name) {
                return Err(invalid_manifest(format!("参数名重复：{name}")));
            }
            let ty = map
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !matches!(ty.as_str(), "number" | "string" | "boolean") {
                return Err(invalid_manifest(format!("参数 {name} 类型非法：{ty:?}")));
            }
            let required = map
                .get("required")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            let default = map.get("default").filter(|value| !value.is_null()).cloned();
            if let Some(default) = &default {
                if !value_matches_type(&ty, default) {
                    return Err(invalid_manifest(format!(
                        "参数 {name} default 类型与 {ty} 不符"
                    )));
                }
            }
            let description = match map.get("description") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(text)) if text.chars().count() <= 200 => {
                    Some(text.clone())
                }
                Some(_) => return Err(invalid_manifest(format!("参数 {name} description 非法"))),
            };
            let enum_values = match map.get("enum") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::Array(items)) => {
                    let mut values = Vec::new();
                    for item in items {
                        let text = item.as_str().ok_or_else(|| {
                            invalid_manifest(format!("参数 {name} enum 必须是字符串数组"))
                        })?;
                        values.push(text.to_string());
                    }
                    Some(values)
                }
                Some(_) => return Err(invalid_manifest(format!("参数 {name} enum 非法"))),
            };
            let min = optional_f64(map, "min", &name)?;
            let max = optional_f64(map, "max", &name)?;
            if let (Some(min), Some(max)) = (min, max) {
                if min > max {
                    return Err(invalid_manifest(format!("参数 {name} min > max")));
                }
            }
            if (min.is_some() || max.is_some()) && ty != "number" {
                return Err(invalid_manifest(format!(
                    "参数 {name} 的 min/max 仅适用于 number"
                )));
            }
            specs.push(ParamSpec {
                name,
                ty,
                required,
                default,
                description,
                enum_values,
                min,
                max,
            });
        }
        Ok(specs)
    }
}

fn optional_f64(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    name: &str,
) -> Result<Option<f64>, PackageError> {
    match map.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| invalid_manifest(format!("参数 {name} 的 {key} 必须是数字"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps() -> HostCaps {
        HostCaps {
            features: vec!["lua", "lua-http"],
            roles: HOST_ROLES,
            stdlib_version: Some("1.2.0".into()),
        }
    }

    fn manifest_json(extra: &str) -> String {
        format!(
            r#"{{
  "schema": 1,
  "kind": "script",
  "id": "viccom/modbus-meter",
  "version": "1.2.0",
  "name": "Modbus 电表采集",
  "description": "采集电表点位",
  "license": "MIT",
  "entrypoint": "main.lua",
  "runtime": {{ "kind": "rs-iot-lua", "api_ver": 1, "stdlib": ">=1.0 <2", "features": [], "roles": ["collector"] }},
  "dependencies": []{extra}
}}"#
        )
    }

    #[test]
    fn parses_and_validates_minimal_manifest() {
        let (m, raw) = parse(manifest_json("").as_bytes()).unwrap();
        let warnings = validate(&m, &caps()).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(raw["id"], "viccom/modbus-meter");
    }

    #[test]
    fn unknown_top_level_fields_are_ignored() {
        let (m, _) = parse(manifest_json(r#", "future_field": {"x": 1}"#).as_bytes()).unwrap();
        validate(&m, &caps()).unwrap();
    }

    #[test]
    fn rejects_bad_schema_kind_and_version() {
        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.schema = 2;
        assert_eq!(
            validate(&m, &caps()).unwrap_err().code,
            "unsupported_schema"
        );
        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.kind = "flow".into();
        assert_eq!(validate(&m, &caps()).unwrap_err().code, "kind_unsupported");
        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.version = "v1.0".into();
        assert_eq!(validate(&m, &caps()).unwrap_err().code, "invalid_version");
    }

    #[test]
    fn checks_api_features_roles_permissions_and_dependencies() {
        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.runtime.api_ver = 2;
        m.runtime.api_ver_max = Some(2);
        assert_eq!(validate(&m, &caps()).unwrap_err().code, "host_incompatible");

        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.runtime.features = vec!["wasm".into()];
        assert_eq!(
            validate(&m, &caps()).unwrap_err().code,
            "unsupported_feature"
        );

        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.runtime.roles = vec!["dashboard".into()];
        assert_eq!(validate(&m, &caps()).unwrap_err().code, "unsupported_role");

        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.permissions = vec!["native".into()];
        assert_eq!(validate(&m, &caps()).unwrap_err().code, "manifest_invalid");

        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.dependencies = vec![serde_json::json!({"id": "x/y"})];
        assert_eq!(
            validate(&m, &caps()).unwrap_err().code,
            "dependencies_not_supported"
        );
    }

    #[test]
    fn http_permission_requires_lua_http_feature() {
        let (mut m, _) = parse(manifest_json("").as_bytes()).unwrap();
        m.permissions = vec!["http".into()];
        assert_eq!(validate(&m, &caps()).unwrap_err().code, "manifest_invalid");
        m.runtime.features = vec!["lua-http".into()];
        validate(&m, &caps()).unwrap();
    }

    #[test]
    fn stdlib_range_and_missing_index_warning() {
        let (m, _) = parse(manifest_json("").as_bytes()).unwrap();
        validate(&m, &caps()).unwrap();
        let mut no_index = caps();
        no_index.stdlib_version = None;
        let warnings = validate(&m, &no_index).unwrap();
        assert_eq!(warnings.len(), 1);
        let mut too_new = caps();
        too_new.stdlib_version = Some("2.0.0".into());
        assert_eq!(
            validate(&m, &too_new).unwrap_err().code,
            "stdlib_incompatible"
        );
    }

    #[test]
    fn range_parser_handles_space_combined_comparators() {
        let req = parse_range(">=1.0 <2").unwrap();
        assert!(req.matches(&semver::Version::parse("1.2.0").unwrap()));
        assert!(!req.matches(&semver::Version::parse("2.0.0").unwrap()));
        let exact = parse_range("1.2.0").unwrap();
        assert!(exact.matches(&semver::Version::parse("1.2.0").unwrap()));
        assert!(!exact.matches(&semver::Version::parse("1.2.1").unwrap()));
    }

    #[test]
    fn main_header_mismatch_is_rejected() {
        let (m, _) = parse(manifest_json("").as_bytes()).unwrap();
        check_main_header(
            &m,
            "-- @role collector\n-- @api_ver 1\nfunction collect() end",
        )
        .unwrap();
        assert_eq!(
            check_main_header(&m, "-- @role mqtt-north\nfunction up() end")
                .unwrap_err()
                .code,
            "manifest_mismatch"
        );
        assert_eq!(
            check_main_header(&m, "-- @api_ver 2\nfunction collect() end")
                .unwrap_err()
                .code,
            "manifest_mismatch"
        );
    }

    #[test]
    fn param_specs_parse_and_validate() {
        let value = serde_json::json!({
            "schema":1,"kind":"script","id":"viccom/demo","version":"1.0.0",
            "name":"Demo","description":"demo","license":"MIT","entrypoint":"main.lua",
            "runtime":{"kind":"rs-iot-lua","api_ver":1,"features":[],"roles":["transform"]},
            "dependencies":[],
            "params":[
                {"name":"period","type":"number","required":false,"default":5,"min":1,"max":60},
                {"name":"mode","type":"string","default":"fast","enum":["fast","slow"]}
            ]
        });
        let (manifest, _) = parse(serde_json::to_vec(&value).unwrap().as_slice()).unwrap();
        let specs = manifest.param_specs().unwrap();
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].default, Some(serde_json::json!(5)));
        assert_eq!(
            specs[1].enum_values.as_deref(),
            Some(&["fast".to_string(), "slow".to_string()][..])
        );

        let mut bad = value.clone();
        bad["params"][1]["default"] = serde_json::json!(7);
        let (manifest, _) = parse(serde_json::to_vec(&bad).unwrap().as_slice()).unwrap();
        assert_eq!(manifest.param_specs().unwrap_err().code, "manifest_invalid");

        let mut bad = value.clone();
        bad["params"][0]["min"] = serde_json::json!(100);
        let (manifest, _) = parse(serde_json::to_vec(&bad).unwrap().as_slice()).unwrap();
        assert_eq!(manifest.param_specs().unwrap_err().code, "manifest_invalid");
    }

    #[test]
    fn canonical_manifest_hash_matches_hub_vector() {
        let value = serde_json::json!({"b": 1, "a": [2, 1]});
        let expected = super::super::sha256_hex(br#"{"a":[2,1],"b":1}"#);
        assert_eq!(sha256_canonical(&value), expected);
    }
}
