//! MCP 工具族：Lua 脚本版本与托管包（脚本回读/版本/回滚/校验、包目录/
//! 导入/打包/同步/回滚/解绑/克隆/移除、stdlib 清单/同步）。
//!
//! 托管包 = 可执行代码供应链，安装/同步/回滚一律 CriticalWrite；
//! 只读清单与语法校验为 ReadOnly。用户/密钥面刻意不暴露。

use rmcp::{
    handler::server::wrapper::Parameters, model::CallToolResult, schemars, tool, tool_router,
};
use serde::Deserialize;

use super::server::{
    backend_to_result, encode_query_value, get_with_query, NoParams, RsiotMcpServer,
};

/// `rsiot_get_lua_script` / `rsiot_list_lua_script_versions` 共用参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetLuaScriptRequest {
    #[schemars(description = "Script directory name (e.g. \"devA\") or lib name")]
    name: String,
    #[schemars(description = "\"script\" (default) or \"lib\"")]
    kind: Option<String>,
}

/// `rsiot_rollback_lua_script`：回滚到历史版本。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RollbackLuaScriptRequest {
    #[schemars(description = "Script directory name")]
    name: String,
    #[schemars(description = "Version timestamp (ts) to restore")]
    ts: u64,
    #[schemars(description = "\"script\" (default) or \"lib\"")]
    kind: Option<String>,
}

/// `rsiot_validate_lua_script`：编译期语法/能力校验（不落盘）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ValidateLuaScriptRequest {
    #[schemars(description = "Inline source to validate (or use name)")]
    content: Option<String>,
    #[schemars(description = "Script name when validating a stored script")]
    name: Option<String>,
    #[schemars(description = "\"script\" or \"lib\"")]
    kind: Option<String>,
}

/// `rsiot_get_lua_package` / detach 等按安装名操作。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetLuaPackageRequest {
    #[schemars(description = "Installed package name (e.g. \"publisher__name\")")]
    install_name: String,
}

/// 包名（detach 用）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PackageNameRequest {
    #[schemars(description = "Installed package name")]
    install_name: String,
}

/// `rsiot_list_lua_packages_catalog`：Hub 目录。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CatalogRequest {
    #[schemars(description = "Catalog base URL override")]
    catalog_url: Option<String>,
    #[schemars(description = "Catalog bearer token override")]
    catalog_token: Option<String>,
    #[schemars(description = "Channel, e.g. \"stable\"")]
    channel: Option<String>,
}

/// `rsiot_import_lua_packages`：导入本地 .luapkg / .luabundle（字节上传）。
///
/// REST 端点按 Content-Type 门控（`application/vnd.iot.luapkg` 单包 /
/// `application/vnd.iot.luabundle` 签名 bundle），body 为包字节而非 JSON——
/// 工具侧以 base64 承载字节（MCP stdio 行上限 16 MiB，base64 后单包建议 ≤12 MiB）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ImportPackagesRequest {
    #[schemars(description = "Comma-separated package paths/names (bundle only)")]
    packages: Option<String>,
    #[schemars(description = "Import all packages in the bundle")]
    all: Option<bool>,
    #[schemars(description = "Overwrite locally modified packages")]
    overwrite_modified: bool,
    #[schemars(description = "Dry run: validate only, do not install")]
    dry_run: bool,
    #[schemars(description = "Package (.luapkg) or bundle (.luabundle) bytes, standard base64")]
    package_base64: String,
    #[schemars(description = "true = signed .luabundle; false (default) = single .luapkg")]
    bundle: Option<bool>,
}

/// `rsiot_pack_lua_package`：把本地脚本打包为 .luapkg。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PackPackageRequest {
    #[schemars(description = "Package name (slug)")]
    name: String,
    #[schemars(description = "Fully-qualified id, e.g. \"pub.demo\"")]
    id: String,
    #[schemars(description = "SemVer version")]
    version: String,
    #[schemars(description = "Human-readable name")]
    name_label: String,
    #[schemars(description = "Description")]
    description: String,
    #[schemars(description = "License SPDX id")]
    license: String,
    #[schemars(description = "Roles: south|north|transform|lib")]
    roles: Vec<String>,
}

/// `rsiot_sync_lua_packages`：从 Hub 同步/安装。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SyncPackagesRequest {
    #[schemars(description = "Catalog base URL override")]
    catalog_url: Option<String>,
    #[schemars(description = "Catalog bearer token override")]
    catalog_token: Option<String>,
    #[schemars(description = "Channel")]
    channel: Option<String>,
    #[schemars(description = "Package ids to sync (empty = all in channel)")]
    packages: Vec<String>,
    #[schemars(description = "Mode (provider-defined, e.g. install/update)")]
    mode: Option<String>,
    #[schemars(description = "Dry run")]
    dry_run: bool,
    #[schemars(description = "Overwrite locally modified packages")]
    overwrite_modified: bool,
}

/// `rsiot_rollback_lua_package`：回滚包版本。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RollbackPackageRequest {
    #[schemars(description = "Installed package name")]
    install_name: String,
    #[schemars(description = "Target version")]
    version: String,
}

/// `rsiot_clone_lua_package`：把托管包克隆为本地脚本。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ClonePackageRequest {
    #[schemars(description = "Installed package name")]
    install_name: String,
    #[schemars(description = "New local script name")]
    new_name: String,
}

/// `rsiot_remove_lua_package`：移除托管包。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RemovePackageRequest {
    #[schemars(description = "Installed package name")]
    install_name: String,
    #[schemars(description = "Also purge cached .luapkg versions")]
    purge_cache: bool,
}

/// `rsiot_sync_lua_stdlib`：同步官方 stdlib 索引。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SyncStdlibRequest {
    #[schemars(description = "Upstream index URL override")]
    upstream: Option<String>,
    #[schemars(description = "Pin a specific index version")]
    pin: Option<String>,
}

#[tool_router(router = tool_router_lua, vis = "pub(crate)")]
impl RsiotMcpServer {
    /// 回读脚本正文。映射 `GET /api/v1/lua/script`。
    #[tool(
        description = "Read a stored lua script body. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_lua_script(
        &self,
        Parameters(req): Parameters<GetLuaScriptRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/lua/script",
            &[("name", Some(req.name)), ("kind", req.kind)],
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_lua_script")
    }

    /// 列脚本历史版本。映射 `GET /api/v1/lua/script/versions`。
    #[tool(
        description = "List historical versions of a lua script. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_lua_script_versions(
        &self,
        Parameters(req): Parameters<GetLuaScriptRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/lua/script/versions",
            &[("name", Some(req.name)), ("kind", req.kind)],
        );
        backend_to_result(
            self.backend.get(&path).await,
            "rsiot_list_lua_script_versions",
        )
    }

    /// 回滚脚本到历史版本。映射 `POST /api/v1/lua/script/rollback`。
    #[tool(description = "Roll a lua script back to a historical version. Requires approval.")]
    async fn rsiot_rollback_lua_script(
        &self,
        Parameters(req): Parameters<RollbackLuaScriptRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut body = serde_json::json!({ "name": req.name, "ts": req.ts });
        if let Some(kind) = req.kind {
            body["kind"] = serde_json::json!(kind);
        }
        backend_to_result(
            self.backend
                .post("/api/v1/lua/script/rollback", &body)
                .await,
            "rsiot_rollback_lua_script",
        )
    }

    /// 校验脚本（语法/能力，不落盘）。映射 `POST /api/v1/lua/script/validate`。
    #[tool(
        description = "Validate lua source (syntax/capability check, no write). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_validate_lua_script(
        &self,
        Parameters(req): Parameters<ValidateLuaScriptRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut body = serde_json::json!({});
        if let Some(v) = req.content {
            body["content"] = serde_json::json!(v);
        }
        if let Some(v) = req.name {
            body["name"] = serde_json::json!(v);
        }
        if let Some(v) = req.kind {
            body["kind"] = serde_json::json!(v);
        }
        backend_to_result(
            self.backend
                .post("/api/v1/lua/script/validate", &body)
                .await,
            "rsiot_validate_lua_script",
        )
    }

    /// 列脚本能力位。映射 `GET /api/v1/lua/capabilities`。
    #[tool(
        description = "List lua capability flags. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_lua_capabilities(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/lua/capabilities").await,
            "rsiot_get_lua_capabilities",
        )
    }

    /// 列已安装托管包。映射 `GET /api/v1/lua/packages`。
    #[tool(
        description = "List installed lua packages. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_lua_packages(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/lua/packages").await,
            "rsiot_list_lua_packages",
        )
    }

    /// 单包详情。映射 `GET /api/v1/lua/packages/{install_name}`。
    #[tool(
        description = "Get one installed lua package. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_get_lua_package(
        &self,
        Parameters(req): Parameters<GetLuaPackageRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/lua/packages/{}",
            encode_query_value(&req.install_name)
        );
        backend_to_result(self.backend.get(&path).await, "rsiot_get_lua_package")
    }

    /// Hub 目录。映射 `GET /api/v1/lua/packages/catalog`。
    #[tool(
        description = "List the lua package hub catalog. Overriding catalog_url requires an explicit catalog_token (the server never sends its configured token to a different URL). Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_lua_packages_catalog(
        &self,
        Parameters(req): Parameters<CatalogRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = get_with_query(
            "/api/v1/lua/packages/catalog",
            &[
                ("catalog_url", req.catalog_url),
                ("catalog_token", req.catalog_token),
                ("channel", req.channel),
            ],
        );
        backend_to_result(
            self.backend.get(&path).await,
            "rsiot_list_lua_packages_catalog",
        )
    }

    /// 官方 stdlib 清单。映射 `GET /api/v1/lua/stdlib`。
    #[tool(
        description = "List the official lua stdlib index. Read-only.",
        annotations(read_only_hint = true)
    )]
    async fn rsiot_list_lua_stdlib(
        &self,
        Parameters(_): Parameters<NoParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        backend_to_result(
            self.backend.get("/api/v1/lua/stdlib").await,
            "rsiot_list_lua_stdlib",
        )
    }

    /// 导入本地 .luapkg / .luabundle（字节上传）。映射 `POST /api/v1/lua/packages/import`。
    #[tool(
        description = "Import a lua package by uploading its bytes (base64): a single .luapkg or a signed .luabundle (bundle=true; packages selects a subset). dry_run validates only. Base64 size is capped by the MCP stdio line limit (~16 MiB), so keep single packages <= ~12 MiB. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_import_lua_packages(
        &self,
        Parameters(req): Parameters<ImportPackagesRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(req.package_base64.trim())
            .map_err(|e| {
                rmcp::ErrorData::invalid_params(
                    format!("package_base64 is not valid standard base64: {e}"),
                    None,
                )
            })?;
        if bytes.is_empty() {
            return Err(rmcp::ErrorData::invalid_params(
                "package_base64 decodes to empty bytes",
                None,
            ));
        }
        let content_type = if req.bundle.unwrap_or(false) {
            "application/vnd.iot.luabundle"
        } else {
            "application/vnd.iot.luapkg"
        };
        let path = get_with_query(
            "/api/v1/lua/packages/import",
            &[
                ("packages", req.packages),
                ("all", req.all.map(|v| v.to_string())),
                (
                    "overwrite_modified",
                    Some(req.overwrite_modified.to_string()),
                ),
                ("dry_run", Some(req.dry_run.to_string())),
            ],
        );
        backend_to_result(
            self.backend.post_bytes(&path, content_type, bytes).await,
            "rsiot_import_lua_packages",
        )
    }

    /// 打包本地脚本为 .luapkg。映射 `POST /api/v1/lua/packages/pack`。
    #[tool(description = "Pack local scripts into a .luapkg (no install). Requires approval.")]
    async fn rsiot_pack_lua_package(
        &self,
        Parameters(req): Parameters<PackPackageRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let body = serde_json::json!({
            "name": req.name,
            "id": req.id,
            "version": req.version,
            "name_label": req.name_label,
            "description": req.description,
            "license": req.license,
            "roles": req.roles,
        });
        backend_to_result(
            self.backend.post("/api/v1/lua/packages/pack", &body).await,
            "rsiot_pack_lua_package",
        )
    }

    /// 从 Hub 同步/安装包。映射 `POST /api/v1/lua/packages/sync`。
    #[tool(
        description = "Sync/install lua packages from the hub (dry_run supported). Overriding catalog_url requires an explicit catalog_token. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_sync_lua_packages(
        &self,
        Parameters(req): Parameters<SyncPackagesRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut body = serde_json::json!({
            "packages": req.packages,
            "dry_run": req.dry_run,
            "overwrite_modified": req.overwrite_modified,
        });
        if let Some(v) = req.catalog_url {
            body["catalog_url"] = serde_json::json!(v);
        }
        if let Some(v) = req.catalog_token {
            body["catalog_token"] = serde_json::json!(v);
        }
        if let Some(v) = req.channel {
            body["channel"] = serde_json::json!(v);
        }
        if let Some(v) = req.mode {
            body["mode"] = serde_json::json!(v);
        }
        backend_to_result(
            self.backend.post("/api/v1/lua/packages/sync", &body).await,
            "rsiot_sync_lua_packages",
        )
    }

    /// 回滚包版本。映射 `POST /api/v1/lua/packages/{name}/rollback`。
    #[tool(
        description = "Roll an installed package back to a cached version. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_rollback_lua_package(
        &self,
        Parameters(req): Parameters<RollbackPackageRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/lua/packages/{}/rollback",
            encode_query_value(&req.install_name)
        );
        let body = serde_json::json!({ "version": req.version });
        backend_to_result(
            self.backend.post(&path, &body).await,
            "rsiot_rollback_lua_package",
        )
    }

    /// 解绑托管包（转为本地脚本）。映射 `POST .../detach`。
    #[tool(
        description = "Detach a managed package into a local script. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_detach_lua_package(
        &self,
        Parameters(req): Parameters<PackageNameRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/lua/packages/{}/detach",
            encode_query_value(&req.install_name)
        );
        backend_to_result(
            self.backend.post(&path, &serde_json::Value::Null).await,
            "rsiot_detach_lua_package",
        )
    }

    /// 克隆托管包为本地脚本。映射 `POST .../clone`。
    #[tool(
        description = "Clone a managed package to a new local script name. HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_clone_lua_package(
        &self,
        Parameters(req): Parameters<ClonePackageRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/lua/packages/{}/clone",
            encode_query_value(&req.install_name)
        );
        let body = serde_json::json!({ "new_name": req.new_name });
        backend_to_result(
            self.backend.post(&path, &body).await,
            "rsiot_clone_lua_package",
        )
    }

    /// 移除托管包。映射 `POST .../remove`。
    #[tool(
        description = "Remove a managed package (409 if referenced). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_remove_lua_package(
        &self,
        Parameters(req): Parameters<RemovePackageRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let path = format!(
            "/api/v1/lua/packages/{}/remove",
            encode_query_value(&req.install_name)
        );
        let body = serde_json::json!({ "purge_cache": req.purge_cache });
        backend_to_result(
            self.backend.post(&path, &body).await,
            "rsiot_remove_lua_package",
        )
    }

    /// 同步官方 stdlib 索引。映射 `POST /api/v1/lua/stdlib/sync`。
    #[tool(
        description = "Sync the official lua stdlib index (supply-chain write). HIGH RISK: CRITICAL WRITE — approval-gated.",
        annotations(destructive_hint = true)
    )]
    async fn rsiot_sync_lua_stdlib(
        &self,
        Parameters(req): Parameters<SyncStdlibRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut body = serde_json::json!({});
        if let Some(v) = req.upstream {
            body["upstream"] = serde_json::json!(v);
        }
        if let Some(v) = req.pin {
            body["pin"] = serde_json::json!(v);
        }
        backend_to_result(
            self.backend.post("/api/v1/lua/stdlib/sync", &body).await,
            "rsiot_sync_lua_stdlib",
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rmcp::handler::server::wrapper::Parameters;
    use serde_json::json;

    use super::*;
    use crate::mcp::server::RiskPolicy;
    use crate::mcp::test_support::FakeBackend;

    fn server() -> (Arc<FakeBackend>, RsiotMcpServer) {
        let backend = Arc::new(FakeBackend::new(json!({"ok": true})));
        let s = RsiotMcpServer::new(backend.clone(), RiskPolicy::default());
        (backend, s)
    }

    #[tokio::test]
    async fn script_tools_paths() {
        let (b, s) = server();
        s.rsiot_get_lua_script(Parameters(GetLuaScriptRequest {
            name: "devA".into(),
            kind: Some("script".into()),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/lua/script?name=devA&kind=script"
        );

        s.rsiot_list_lua_script_versions(Parameters(GetLuaScriptRequest {
            name: "devA".into(),
            kind: None,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/lua/script/versions?name=devA"
        );

        s.rsiot_rollback_lua_script(Parameters(RollbackLuaScriptRequest {
            name: "devA".into(),
            ts: 123,
            kind: None,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/script/rollback"
        );
        assert_eq!(
            b.recorded_posts().last().unwrap().1,
            json!({"name": "devA", "ts": 123})
        );

        s.rsiot_validate_lua_script(Parameters(ValidateLuaScriptRequest {
            content: Some("return 1".into()),
            name: None,
            kind: None,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/script/validate"
        );
        assert_eq!(
            b.recorded_posts().last().unwrap().1,
            json!({"content": "return 1"})
        );
    }

    #[tokio::test]
    async fn package_read_tools_paths() {
        let (b, s) = server();
        for _ in 0..6 {
            b.recorded_paths();
        }
        s.rsiot_get_lua_capabilities(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/lua/capabilities"
        );

        s.rsiot_list_lua_packages(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/lua/packages"
        );

        s.rsiot_get_lua_package(Parameters(GetLuaPackageRequest {
            install_name: "pub__demo".into(),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/lua/packages/pub__demo"
        );

        s.rsiot_list_lua_packages_catalog(Parameters(CatalogRequest {
            catalog_url: Some("https://hub".into()),
            catalog_token: None,
            channel: Some("stable".into()),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/lua/packages/catalog?catalog_url=https%3A%2F%2Fhub&channel=stable"
        );

        s.rsiot_list_lua_stdlib(Parameters(NoParams {}))
            .await
            .unwrap();
        assert_eq!(
            b.recorded_paths().last().unwrap().as_str(),
            "/api/v1/lua/stdlib"
        );
    }

    #[tokio::test]
    async fn package_write_tools_paths() {
        let (b, s) = server();
        // H1 回归：import 端点是**字节上传**（Content-Type 门控），不是 JSON null。
        // 包体经 base64 传入，服务端按 luapkg/luabundle 二进制解析。
        let pkg: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&pkg);
        s.rsiot_import_lua_packages(Parameters(ImportPackagesRequest {
            packages: Some("a,b".into()),
            all: Some(false),
            overwrite_modified: false,
            dry_run: true,
            package_base64: encoded,
            bundle: Some(false),
        }))
        .await
        .unwrap();
        let raw = b.recorded_raw_posts();
        assert_eq!(raw.len(), 1, "import must post raw bytes, not JSON");
        assert_eq!(
            raw[0].0,
            "/api/v1/lua/packages/import?packages=a%2Cb&all=false&overwrite_modified=false&dry_run=true"
        );
        assert_eq!(raw[0].1, "application/vnd.iot.luapkg");
        assert_eq!(raw[0].2, pkg, "bytes must be base64-decoded verbatim");

        s.rsiot_pack_lua_package(Parameters(PackPackageRequest {
            name: "demo".into(),
            id: "pub.demo".into(),
            version: "1.0.0".into(),
            name_label: "Demo".into(),
            description: "d".into(),
            license: "MIT".into(),
            roles: vec!["south".into()],
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/packages/pack"
        );

        s.rsiot_sync_lua_packages(Parameters(SyncPackagesRequest {
            catalog_url: None,
            catalog_token: None,
            channel: None,
            packages: vec!["pub.demo".into()],
            mode: Some("install".into()),
            dry_run: false,
            overwrite_modified: false,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/packages/sync"
        );
        assert_eq!(
            b.recorded_posts().last().unwrap().1,
            json!({"packages": ["pub.demo"], "mode": "install", "dry_run": false, "overwrite_modified": false})
        );

        s.rsiot_rollback_lua_package(Parameters(RollbackPackageRequest {
            install_name: "pub__demo".into(),
            version: "0.9.0".into(),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/packages/pub__demo/rollback"
        );

        s.rsiot_detach_lua_package(Parameters(PackageNameRequest {
            install_name: "pub__demo".into(),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/packages/pub__demo/detach"
        );

        s.rsiot_clone_lua_package(Parameters(ClonePackageRequest {
            install_name: "pub__demo".into(),
            new_name: "local_copy".into(),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/packages/pub__demo/clone"
        );

        s.rsiot_remove_lua_package(Parameters(RemovePackageRequest {
            install_name: "pub__demo".into(),
            purge_cache: true,
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/packages/pub__demo/remove"
        );

        s.rsiot_sync_lua_stdlib(Parameters(SyncStdlibRequest {
            upstream: None,
            pin: Some("v1".into()),
        }))
        .await
        .unwrap();
        assert_eq!(
            b.recorded_posts().last().unwrap().0,
            "/api/v1/lua/stdlib/sync"
        );
        assert_eq!(b.recorded_posts().last().unwrap().1, json!({"pin": "v1"}));
    }
}
