//! 已安装包查询、能力探测与实例引用检测。

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use super::manifest::HostCaps;
use super::sidecar::{self, Sidecar};
use super::{PackageError, PackageSource, PackageTrust, RESERVED_SCRIPT_DIRS};
use crate::plugin::lua_core::capability::{BUILTIN_MODULES, CUR_API_VER, MIN_API_VER};
use crate::types::InstConfig;

/// 宿主编译面 Lua 相关 feature。
pub(crate) fn host_features() -> Vec<&'static str> {
    let mut features = vec!["lua"];
    if cfg!(feature = "lua-http") {
        features.push("lua-http");
    }
    features
}

/// `GET /api/v1/lua/capabilities` 响应。
#[derive(Debug, Serialize)]
pub(crate) struct Capabilities {
    pub(crate) rs_iot_version: &'static str,
    pub(crate) api_ver: ApiVersion,
    pub(crate) stdlib_version: Option<String>,
    pub(crate) features: Vec<&'static str>,
    pub(crate) roles: Vec<&'static str>,
    pub(crate) permissions: Vec<&'static str>,
    pub(crate) builtin_modules: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ApiVersion {
    pub(crate) min: u32,
    pub(crate) cur: u32,
}

pub(crate) fn capabilities(scripts_root: &Path) -> Capabilities {
    let caps = HostCaps::current(scripts_root);
    Capabilities {
        rs_iot_version: env!("CARGO_PKG_VERSION"),
        api_ver: ApiVersion {
            min: MIN_API_VER,
            cur: CUR_API_VER,
        },
        stdlib_version: caps.stdlib_version,
        features: host_features(),
        roles: caps.roles.to_vec(),
        permissions: super::HOST_PERMISSIONS.to_vec(),
        builtin_modules: BUILTIN_MODULES.to_vec(),
    }
}

/// 列表项。
#[derive(Debug, Serialize)]
pub(crate) struct PackageListItem {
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
    pub(crate) modified: bool,
    pub(crate) referenced_by: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct PackageList {
    pub(crate) packages: Vec<PackageListItem>,
}

/// 详情项。
#[derive(Debug, Serialize)]
pub(crate) struct PackageDetail {
    pub(crate) install_name: String,
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) channel: Option<String>,
    pub(crate) kind: String,
    pub(crate) roles: Vec<String>,
    pub(crate) source: PackageSource,
    pub(crate) trust: PackageTrust,
    pub(crate) artifact_sha256: String,
    pub(crate) manifest_sha256: String,
    pub(crate) installed_at: u64,
    pub(crate) modified: bool,
    pub(crate) referenced_by: Vec<String>,
    pub(crate) manifest: serde_json::Value,
    pub(crate) files: BTreeMap<String, String>,
}

impl PackageListItem {
    fn from_sidecar(sidecar: &Sidecar, modified: bool, referenced_by: Vec<String>) -> Self {
        let summary = sidecar.summary();
        Self {
            install_name: summary.install_name,
            id: summary.id,
            version: summary.version,
            channel: summary.channel,
            kind: summary.kind,
            roles: summary.roles,
            source: summary.source,
            trust: summary.trust,
            artifact_sha256: summary.artifact_sha256,
            installed_at: summary.installed_at,
            modified,
            referenced_by,
        }
    }
}

/// 扫描 scripts_root 下所有托管包。
pub(crate) fn list(scripts_root: &Path, instances: &[InstConfig]) -> PackageList {
    let mut packages = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(scripts_root) else {
        return PackageList { packages };
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if RESERVED_SCRIPT_DIRS.contains(&name) {
            continue;
        }
        let sidecar = match sidecar::read(&path) {
            Ok(Some(sidecar)) => sidecar,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    "[lua][packages] 跳过损坏 sidecar {}: {error}",
                    path.display()
                );
                continue;
            }
        };
        let referenced_by = references(instances, scripts_root, name);
        packages.push(PackageListItem::from_sidecar(
            &sidecar,
            sidecar::modified(&path, &sidecar),
            referenced_by,
        ));
    }
    packages.sort_by(|a, b| a.install_name.cmp(&b.install_name));
    PackageList { packages }
}

/// 单包详情。
pub(crate) fn detail(
    scripts_root: &Path,
    install_name: &str,
    instances: &[InstConfig],
) -> Result<PackageDetail, PackageError> {
    let (_, _) = super::parse_install_name(install_name).ok_or_else(|| {
        PackageError::bad_request("invalid_id", format!("install_name={install_name:?} 非法"))
    })?;
    let dir = scripts_root.join(install_name);
    let sidecar = sidecar::read(&dir)?.ok_or_else(|| {
        PackageError::not_found("not_found", format!("托管包 {install_name} 不存在"))
    })?;
    if sidecar.install_name != install_name {
        return Err(PackageError::internal("sidecar 安装名与目录不符"));
    }
    let summary = sidecar.summary();
    Ok(PackageDetail {
        install_name: summary.install_name,
        id: summary.id,
        version: summary.version,
        channel: summary.channel,
        kind: summary.kind,
        roles: summary.roles,
        source: summary.source,
        trust: summary.trust,
        artifact_sha256: summary.artifact_sha256,
        manifest_sha256: sidecar.manifest_sha256.clone(),
        installed_at: summary.installed_at,
        modified: sidecar::modified(&dir, &sidecar),
        referenced_by: references(instances, scripts_root, install_name),
        manifest: sidecar.manifest.clone(),
        files: sidecar.files.clone(),
    })
}

/// 引用某安装名的实例 id 列表（仅 lua 三插件 + 相同 scripts_root）。
pub(crate) fn references(
    instances: &[InstConfig],
    scripts_root: &Path,
    install_name: &str,
) -> Vec<String> {
    let mut out: Vec<String> = instances
        .iter()
        .filter(|cfg| inst_references(cfg, scripts_root, install_name))
        .map(|cfg| cfg.inst_id.as_ref().to_string())
        .collect();
    out.sort();
    out
}

/// 单个实例是否引用该包。
pub(crate) fn inst_references(cfg: &InstConfig, scripts_root: &Path, install_name: &str) -> bool {
    if !matches!(
        cfg.app_code.as_ref(),
        "luaClient" | "luaNorth" | "luaTransform"
    ) {
        return false;
    }
    if cfg.app_config.get("script").and_then(|v| v.as_str()) != Some(install_name) {
        return false;
    }
    let root = cfg
        .app_config
        .get("scripts_root")
        .and_then(|v| v.as_str())
        .unwrap_or("scripts");
    same_root(scripts_root, root)
}

fn same_root(a: &Path, b: &str) -> bool {
    let b = Path::new(b);
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => normalize(a) == normalize(b),
    }
}

fn normalize(path: &Path) -> String {
    path.to_string_lossy()
        .trim_end_matches(['/', '\\'])
        .replace('\\', "/")
}

/// 读取全部有效 sidecar（sync 目标解析用）。
#[cfg(feature = "lua-http")]
pub(crate) fn installed_sidecars(scripts_root: &Path) -> Vec<Sidecar> {
    let mut out = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(scripts_root) else {
        return out;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if RESERVED_SCRIPT_DIRS.contains(&name) {
            continue;
        }
        if let Ok(Some(sidecar)) = sidecar::read(&path) {
            out.push(sidecar);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::lua_core::packages::install::{install_bytes, InstallOutcome};
    use crate::plugin::lua_core::packages::now_unix;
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

    fn inst(id: &str, app_code: &str, script: &str, scripts_root: &str) -> InstConfig {
        InstConfig {
            inst_id: id.into(),
            inst_name: id.into(),
            app_code: app_code.into(),
            app_type: crate::types::AppType::South,
            auto_start: false,
            app_config: serde_json::json!({"script": script, "scripts_root": scripts_root}),
            devices: Vec::new(),
            host_kind: crate::types::HostKind::Builtin,
        }
    }

    #[test]
    fn list_detail_and_references() {
        let root =
            std::env::temp_dir().join(format!("rsiot-query-{}-{}", std::process::id(), now_unix()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let InstallOutcome { package, .. } = install_bytes(
            &root,
            &pkg("1.0.0"),
            &InstallMeta {
                source: PackageSource::Import,
                trust: PackageTrust::UnsignedImport,
                channel: None,
            },
            false,
            3,
        )
        .unwrap();
        let instances = vec![
            inst("i1", "luaClient", "viccom__demo", root.to_str().unwrap()),
            inst("i2", "luaNorth", "viccom__demo", root.to_str().unwrap()),
            inst("i3", "modbusClient", "viccom__demo", root.to_str().unwrap()),
        ];
        let list = list(&root, &instances);
        assert_eq!(list.packages.len(), 1);
        assert_eq!(list.packages[0].install_name, package.install_name);
        assert_eq!(list.packages[0].referenced_by, vec!["i1", "i2"]);
        let detail_entry = detail(&root, "viccom__demo", &instances).unwrap();
        assert_eq!(detail_entry.version, "1.0.0");
        assert!(!detail_entry.modified);
        assert!(detail(&root, "viccom__missing", &instances).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn capabilities_payload() {
        let root =
            std::env::temp_dir().join(format!("rsiot-caps-{}-{}", std::process::id(), now_unix()));
        let caps = capabilities(&root);
        assert_eq!(caps.rs_iot_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(caps.api_ver.cur, CUR_API_VER);
        assert!(caps.features.contains(&"lua"));
        assert_eq!(caps.builtin_modules, vec!["json"]);
    }
}
