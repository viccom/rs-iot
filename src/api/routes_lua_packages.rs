//! Lua 托管包 REST 端点（P2）：能力探测、已安装查询、sync/import/rollback/detach/remove。

use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::api::{error_json, AppState};
use crate::plugin::lua_core::manage;
use crate::types::InstConfig;

fn root(st: &AppState) -> PathBuf {
    PathBuf::from(&st.config().lua_scripts_root)
}

fn map_error(error: manage::PackageError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    error_json(status, error.code, error.message, error.extra)
}

async fn instances(st: &AppState) -> Vec<InstConfig> {
    let Ok(pairs) = crate::db::instances::list_raw(&st.lux).await else {
        return Vec::new();
    };
    pairs
        .into_iter()
        .filter_map(|(_, raw)| serde_json::from_str::<InstConfig>(&raw).ok())
        .collect()
}

/// `GET /api/v1/lua/capabilities`
pub async fn capabilities(State(st): State<AppState>) -> Response {
    Json(manage::capabilities(&root(&st))).into_response()
}

/// `GET /api/v1/lua/packages`
pub async fn list(State(st): State<AppState>) -> Response {
    let instances = instances(&st).await;
    Json(manage::package_list(&root(&st), &instances)).into_response()
}

/// `GET /api/v1/lua/packages/{install_name}`
pub async fn detail(State(st): State<AppState>, Path(install_name): Path<String>) -> Response {
    let instances = instances(&st).await;
    match manage::package_detail(&root(&st), &install_name, &instances) {
        Ok(detail) => Json(detail).into_response(),
        Err(error) => map_error(error),
    }
}

#[derive(Deserialize)]
pub struct RollbackBody {
    pub version: String,
}

/// `POST /api/v1/lua/packages/{install_name}/rollback`
pub async fn rollback(
    State(st): State<AppState>,
    Path(install_name): Path<String>,
    Json(body): Json<RollbackBody>,
) -> Response {
    let root = root(&st);
    let outcome = match manage::rollback(
        &root,
        &install_name,
        &body.version,
        st.config().lua_package_cache_versions,
    ) {
        Ok(outcome) => outcome,
        Err(error) => return map_error(error),
    };
    let reloaded = manage::reload_instances_referencing(
        &st.lux,
        &st.mgr,
        &root,
        std::slice::from_ref(&install_name),
    )
    .await;
    Json(serde_json::json!({
        "status": "ok",
        "install_name": install_name,
        "version": outcome.package.version,
        "reloaded": reloaded,
        "warnings": outcome.warnings,
    }))
    .into_response()
}

/// `POST /api/v1/lua/packages/{install_name}/detach`
pub async fn detach(State(st): State<AppState>, Path(install_name): Path<String>) -> Response {
    match manage::detach(&root(&st), &install_name) {
        Ok(()) => Json(serde_json::json!({
            "status": "ok",
            "install_name": install_name,
            "kind": "local",
        }))
        .into_response(),
        Err(error) => map_error(error),
    }
}

/// `POST /api/v1/lua/packages/{install_name}/clone` body（V2B-3）。
#[derive(Deserialize)]
pub struct CloneBody {
    /// 新本地脚本目录名（`[A-Za-z0-9_-]`；不得与已有目录冲突）。
    pub new_name: String,
}

/// `POST /api/v1/lua/packages/{install_name}/clone`：复制整包并去掉 `.package.json`，
/// 生成可编辑的本地脚本副本；原托管包保留。
pub async fn clone_package(
    State(st): State<AppState>,
    Path(install_name): Path<String>,
    Json(body): Json<CloneBody>,
) -> Response {
    match manage::clone_local(&root(&st), &install_name, &body.new_name) {
        Ok(()) => Json(serde_json::json!({
            "status": "ok",
            "source_install_name": install_name,
            "install_name": body.new_name,
            "kind": "local",
        }))
        .into_response(),
        Err(error) => map_error(error),
    }
}

#[derive(Deserialize, Default)]
pub struct RemoveBody {
    #[serde(default)]
    pub purge_cache: bool,
}

/// `POST /api/v1/lua/packages/{install_name}/remove`
pub async fn remove(
    State(st): State<AppState>,
    Path(install_name): Path<String>,
    body: Option<Json<RemoveBody>>,
) -> Response {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let root = root(&st);
    let instances = instances(&st).await;
    let referenced = manage::package_references(&instances, &root, &install_name);
    match manage::remove(&root, &install_name, body.purge_cache, &referenced) {
        Ok(()) => Json(serde_json::json!({
            "status": "ok",
            "install_name": install_name,
        }))
        .into_response(),
        Err(error) => map_error(error),
    }
}

#[derive(Deserialize, Default)]
pub struct ImportQuery {
    /// bundle 选择：逗号分隔的 `publisher/name` 或 `publisher/name@version`。
    pub packages: Option<String>,
    /// bundle 全部安装（默认即全部；显式 `all=true` 同义）。
    pub all: Option<bool>,
    #[serde(default)]
    pub overwrite_modified: bool,
    /// 只做归档/清单/能力校验，不落盘（发布前冒烟门禁）。
    #[serde(default)]
    pub dry_run: bool,
}

/// `POST /api/v1/lua/packages/import`
pub async fn import(
    State(st): State<AppState>,
    Query(query): Query<ImportQuery>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let root = root(&st);
    match content_type.as_str() {
        "application/vnd.iot.luapkg" => {
            if query.dry_run {
                return match manage::validate_bytes(&root, &bytes) {
                    Ok((manifest, warnings, install_name)) => Json(serde_json::json!({
                        "dry_run": true,
                        "would_install": {
                            "id": manifest.id,
                            "version": manifest.version,
                            "install_name": install_name,
                        },
                        "warnings": warnings,
                    }))
                    .into_response(),
                    Err(error) => map_error(error),
                };
            }
            let meta = manage::InstallMeta {
                source: manage::PackageSource::Import,
                trust: manage::PackageTrust::UnsignedImport,
                channel: None,
            };
            match manage::install_bytes(
                &root,
                &bytes,
                &meta,
                query.overwrite_modified,
                st.config().lua_package_cache_versions,
            ) {
                Ok(outcome) => {
                    let reloaded = manage::reload_instances_referencing(
                        &st.lux,
                        &st.mgr,
                        &root,
                        std::slice::from_ref(&outcome.package.install_name),
                    )
                    .await;
                    Json(serde_json::json!({
                        "trust": "unsigned_import",
                        "installed": [outcome.package],
                        "warnings": outcome.warnings,
                        "reloaded": reloaded,
                    }))
                    .into_response()
                }
                Err(error) => map_error(error),
            }
        }
        "application/vnd.iot.luabundle" => {
            let keys = match manage::package_verify_keys(&st.config().lua_package_verify_keys) {
                Ok(keys) => keys,
                Err(error) => return map_error(error),
            };
            let selection = query.packages.as_deref().map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            });
            let selection = selection.filter(|items| !items.is_empty());
            let _ = query.all; // 默认即全部；all=true 与省略等价
            match manage::import_bundle(
                &root,
                &bytes,
                &keys,
                selection.as_deref(),
                query.overwrite_modified,
                st.config().lua_package_cache_versions,
            ) {
                Ok(outcome) => {
                    let names: Vec<String> = outcome
                        .installed
                        .iter()
                        .map(|package| package.install_name.clone())
                        .collect();
                    let reloaded =
                        manage::reload_instances_referencing(&st.lux, &st.mgr, &root, &names).await;
                    Json(serde_json::json!({
                        "trust": "signed_bundle",
                        "installed": outcome.installed,
                        "failed": outcome.failed,
                        "warnings": outcome.warnings,
                        "reloaded": reloaded,
                    }))
                    .into_response()
                }
                Err(error) => map_error(error),
            }
        }
        _ => error_json(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "Content-Type 必须是 application/vnd.iot.luapkg 或 application/vnd.iot.luabundle",
            serde_json::json!({}),
        ),
    }
}

#[cfg(feature = "lua-http")]
#[derive(Deserialize, Default)]
pub struct SyncBody {
    pub catalog_url: Option<String>,
    pub catalog_token: Option<String>,
    pub channel: Option<String>,
    #[serde(default)]
    pub packages: Vec<String>,
    pub mode: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub overwrite_modified: bool,
}

/// `POST /api/v1/lua/packages/sync`（需 `lua-http`）
#[cfg(feature = "lua-http")]
pub async fn sync(State(st): State<AppState>, body: Option<Json<SyncBody>>) -> Response {
    let Json(body) = body.unwrap_or_default();
    let catalog_url = body
        .catalog_url
        .clone()
        .or_else(|| st.config().lua_package_catalog_url.clone());
    let Some(catalog_url) = catalog_url else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            "缺少 catalog_url（body 或配置 lua_package_catalog_url）",
            serde_json::json!({}),
        );
    };
    if let Err(message) = crate::api::catalog_policy::validate_catalog_url(&catalog_url) {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            message,
            serde_json::json!({}),
        );
    }
    let mode = match body.mode.as_deref().unwrap_or("pin") {
        "pin" => manage::SyncMode::Pin,
        "latest" => manage::SyncMode::Latest,
        other => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "catalog_invalid",
                format!("mode={other:?} 只支持 pin/latest"),
                serde_json::json!({}),
            )
        }
    };
    let trust = match manage::catalog_verify_keys(
        &catalog_url,
        &st.config().lua_package_catalog_trust,
        &st.config().lua_package_verify_keys,
    ) {
        Ok(trust) => trust,
        Err(error) => return map_error(error),
    };
    let keys = trust.keys.clone();
    let trust_bound = trust.trust_bound;
    let request = manage::SyncRequest {
        catalog_url,
        channel: body.channel.clone().unwrap_or_else(|| "stable".into()),
        packages: body.packages.clone(),
        mode,
        dry_run: body.dry_run,
        overwrite_modified: body.overwrite_modified,
        allowed_publishers: trust.allowed_publishers,
    };
    // H2：URL 覆盖时不得回退配置 token（避免配置 token 被发往任意 URL）。
    let token = match crate::api::catalog_policy::resolve_catalog_token(
        body.catalog_url.as_deref(),
        st.config().lua_package_catalog_url.as_deref(),
        body.catalog_token.as_deref(),
        st.config().lua_package_catalog_token.as_deref(),
    ) {
        Ok(token) => token,
        Err(message) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "catalog_invalid",
                message,
                serde_json::json!({}),
            );
        }
    };
    let root = root(&st);
    let mut outcome = match manage::sync_packages(
        &root,
        request,
        &keys,
        st.config().lua_package_cache_versions,
        token,
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(error) => return map_error(error),
    };
    if !trust_bound {
        outcome.warnings.push(
            "catalog 未在 lua_package_catalog_trust 绑定专用公钥，本次使用全局/官方信任集".into(),
        );
    }
    let names: Vec<String> = outcome
        .applied
        .iter()
        .map(|change| change.install_name.clone())
        .collect();
    let reloaded = if body.dry_run {
        0
    } else {
        manage::reload_instances_referencing(&st.lux, &st.mgr, &root, &names).await
    };
    let mut payload = serde_json::json!({
        "dry_run": body.dry_run,
        "skipped": outcome.skipped,
        "warnings": outcome.warnings,
        "reloaded": reloaded,
    });
    let object = payload.as_object_mut().expect("object");
    if body.dry_run {
        object.insert("would_apply".into(), serde_json::json!(outcome.applied));
        object.insert("would_fail".into(), serde_json::json!(outcome.failed));
    } else {
        object.insert("applied".into(), serde_json::json!(outcome.applied));
        object.insert("failed".into(), serde_json::json!(outcome.failed));
    }
    Json(payload).into_response()
}

/// `GET /api/v1/lua/packages/catalog` query（V2G-G6）。
#[cfg(feature = "lua-http")]
#[derive(Deserialize, Default)]
pub struct CatalogQuery {
    /// 目录 URL（body 无 → 用配置 `lua_package_catalog_url`）。
    pub catalog_url: Option<String>,
    /// 目录 Bearer token（无 → 用配置 `lua_package_catalog_token`）。
    pub catalog_token: Option<String>,
    /// 渠道（stable/beta；缺省 stable）。
    pub channel: Option<String>,
}

/// `GET /api/v1/lua/packages/catalog`：代理 Hub 目录的**只读投影**（V2G-G6）。
///
/// 拉 `index.json` + 验签（与 sync 同信任口径），**不下载 artifact**；每 id 取渠道内
/// 最高版本，标 `installed`/`installed_version`/`allowed`（publisher 白名单判定）。
/// 安装仍走 `POST /lua/packages/sync`。
///
/// 失败语义：Hub 不可达 → 502 `catalog_unreachable`；缺 URL → 400 `catalog_invalid`。
#[cfg(feature = "lua-http")]
pub async fn catalog(State(st): State<AppState>, Query(q): Query<CatalogQuery>) -> Response {
    let catalog_url = q
        .catalog_url
        .clone()
        .or_else(|| st.config().lua_package_catalog_url.clone());
    let Some(catalog_url) = catalog_url else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            "缺少 catalog_url（query 或配置 lua_package_catalog_url）",
            serde_json::json!({}),
        );
    };
    if let Err(message) = crate::api::catalog_policy::validate_catalog_url(&catalog_url) {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            message,
            serde_json::json!({}),
        );
    }
    let trust = match manage::catalog_verify_keys(
        &catalog_url,
        &st.config().lua_package_catalog_trust,
        &st.config().lua_package_verify_keys,
    ) {
        Ok(trust) => trust,
        Err(error) => return map_error(error),
    };
    let request = manage::CatalogRequest {
        catalog_url,
        channel: q.channel.clone().unwrap_or_else(|| "stable".into()),
        allowed_publishers: trust.allowed_publishers,
    };
    // H2：URL 覆盖时不得回退配置 token（避免配置 token 被发往任意 URL）。
    let token = match crate::api::catalog_policy::resolve_catalog_token(
        q.catalog_url.as_deref(),
        st.config().lua_package_catalog_url.as_deref(),
        q.catalog_token.as_deref(),
        st.config().lua_package_catalog_token.as_deref(),
    ) {
        Ok(token) => token,
        Err(message) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "catalog_invalid",
                message,
                serde_json::json!({}),
            );
        }
    };
    match manage::fetch_catalog(&root(&st), request, &trust.keys, token).await {
        Ok(listing) => Json(listing).into_response(),
        Err(error) => map_error(error),
    }
}

// ---------- V2B-15：本地 .luapkg 打包（Hub/DMP 云端发布流另行排期） ----------

/// `POST /api/v1/lua/packages/pack` body。
#[derive(Deserialize)]
pub struct PackReq {
    /// 本地脚本目录名（`scripts/<name>/main.lua`；保留目录与越界拒绝）。
    pub name: String,
    /// manifest v1 身份：`<publisher>/<name2>`（Hub §4.1；发布者段为本地打包占位
    /// `local`（保留发布者不可用）——**本地打包不落 Hub**，id 由调用方给定并进
    /// manifest，Hub 端发布时按其规则重校验）。
    pub id: String,
    /// 严格 SemVer（manifest v1 §4.2）。
    pub version: String,
    /// 展示名（1–80 字符）。
    pub name_label: String,
    /// 一句话说明（1–500 字符）。
    pub description: String,
    /// SPDX 许可证（必填，manifest v1 §4.3）。
    pub license: String,
    /// 脚本可扮演角色（≥1 项，宿主 roles 子集；缺省 `["collector"]`）。
    #[serde(default)]
    pub roles: Vec<String>,
}

/// `POST /api/v1/lua/packages/pack`（V2B-15 本机部分）：把本地脚本目录打成
/// `.luapkg`（ZIP：`manifest.json` + `main.lua` + `lib/` 递归 + 顶层允许扩展名），
/// **产物先过消费端 manifest v1 全量校验**（`validate_bytes` dry-run 语义）——
/// 校验失败的包就地拒绝（返回错误而非坏包）。
///
/// 云端发布流（Hub/DMP 账户、签名）缺凭据/接口，保留占位不实现（blocked 记录
/// 在 V2B 设计文档）。响应 `application/vnd.iot.luapkg` 字节流（可存盘/上传）。
#[cfg(feature = "lua")]
pub async fn pack(State(st): State<AppState>, Json(req): Json<PackReq>) -> Response {
    let scripts_root = root(&st);
    // 名单校验：与 save_script 同规则（保留目录拒绝防混入 _lib/_stdlib）。
    if req.name.is_empty()
        || !req
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        || matches!(
            req.name.as_str(),
            "_lib" | "_stdlib" | "_packages" | "_packages.tmp"
        )
    {
        return error_json(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "name 非法（仅 [A-Za-z0-9_-]，保留目录拒绝）",
            json!({"field": "name"}),
        );
    }
    let script_dir = scripts_root.join(&req.name);
    let main = script_dir.join("main.lua");
    let main_source = match std::fs::read(&main) {
        Ok(b) => b,
        Err(e) => {
            return error_json(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("脚本 {} 不存在或不可读：{e}", main.display()),
                json!({"name": req.name}),
            )
        }
    };

    // 组 manifest v1（权威字段集见 iot-script-hub luapkg-manifest-v1.md §3）。
    // entrypoint 固定 main.lua；runtime 由消费端按宿主能力回填校验（api_ver 取
    // 当前宿主 CUR_API_VER）。
    let (publisher, pkg_name) = match req.id.split_once('/') {
        Some(pair) if !pair.0.is_empty() && !pair.1.is_empty() => pair,
        _ => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "id 须为 publisher/name（恰好一个 /）",
                json!({"field": "id"}),
            )
        }
    };
    let manifest = serde_json::json!({
        "schema": 1,
        "kind": "script",
        "id": req.id,
        "version": req.version,
        "name": req.name_label,
        "description": req.description,
        "license": req.license,
        "entrypoint": "main.lua",
        "runtime": {
            "kind": "rs-iot-lua",
            "api_ver": manage::CUR_API_VER,
            "roles": if req.roles.is_empty() { vec!["collector".to_string()] } else { req.roles },
            "features": if cfg!(feature = "lua-http") { vec!["lua-http".to_string()] } else { vec![] },
        },
    });

    // 打 ZIP：manifest.json + main.lua + lib/ 递归（仅白名单扩展名文件）。
    let artifact = match build_luapkg(&manifest, &main_source, &script_dir) {
        Ok(bytes) => bytes,
        Err(message) => {
            return error_json(StatusCode::BAD_REQUEST, "pack_failed", message, json!({}))
        }
    };

    // 回环校验：产物必须能过消费端 manifest v1 全量校验（dry-run 语义，不落盘）。
    if let Err(error) = manage::validate_bytes(&scripts_root, &artifact) {
        return error_json(
            StatusCode::BAD_REQUEST,
            error.code,
            format!("打包产物未通过 manifest v1 校验：{}", error.message),
            error.extra,
        );
    }
    let file_name = format!(
        "{}__{}-{}.luapkg",
        publisher,
        pkg_name,
        req.version.replace(['+', ':'], "-")
    );
    let mut resp = (StatusCode::OK, artifact).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/vnd.iot.luapkg"),
    );
    if let Ok(value) =
        header::HeaderValue::from_str(&format!("attachment; filename=\"{file_name}\""))
    {
        resp.headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    resp
}

/// 组 `.luapkg` ZIP（manifest.json + main.lua + 顶层白名单文件 + lib/ 递归）。
///
/// 顶层文件（README.md / icon.png 等）与 lib/ 递归一并打包（此前只打 lib/，
/// 会静默丢掉根 README.md）；跳过 `manifest.json`（重新生成）、`.package.json`
/// （托管 sidecar）与符号链接（防目录环/越界）；`versions/` 等非 lib 子目录不打包。
/// 子文件超 2 MiB / 文件数超 256 直接拒绝（对齐 manifest v1 §2.1）。
#[cfg(feature = "lua")]
fn build_luapkg(
    manifest: &serde_json::Value,
    main_source: &[u8],
    script_dir: &std::path::Path,
) -> Result<Vec<u8>, String> {
    use std::io::Write as _;
    const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
    const MAX_FILES: usize = 256;
    const MAX_DEPTH: usize = 16;
    // 与解包端 `packages/archive.rs::ALLOWED_EXTENSIONS` 同集（含 png）。
    const ALLOWED_EXT: [&str; 7] = ["lua", "md", "txt", "json", "yaml", "yml", "png"];
    let manifest_bytes =
        serde_json::to_vec_pretty(manifest).map_err(|e| format!("manifest 序列化失败：{e}"))?;
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default();
    let mut count = 0usize;
    let mut put = |writer: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>,
                   name: &str,
                   bytes: &[u8]|
     -> Result<(), String> {
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(format!("文件 {name} 超 2 MiB 上限"));
        }
        writer
            .start_file(name, options)
            .map_err(|e| format!("写入 {name} 失败：{e}"))?;
        writer
            .write_all(bytes)
            .map_err(|e| format!("写入 {name} 失败：{e}"))?;
        count += 1;
        if count > MAX_FILES {
            return Err("文件数超 256 上限".into());
        }
        Ok(())
    };
    put(&mut writer, "manifest.json", &manifest_bytes)?;
    put(&mut writer, "main.lua", main_source)?;
    // 顶层白名单文件（README.md / icon.png 等；main/manifest/.package.json 已处理/跳过）。
    let top_entries = std::fs::read_dir(script_dir)
        .map_err(|e| format!("读 {} 失败：{e}", script_dir.display()))?;
    for entry in top_entries {
        let entry = entry.map_err(|e| format!("读 {} 失败：{e}", script_dir.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("读 {} 失败：{e}", entry.path().display()))?;
        if file_type.is_symlink() || file_type.is_dir() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().to_string();
        if matches!(
            file_name.as_str(),
            "main.lua" | "manifest.json" | ".package.json"
        ) {
            continue;
        }
        let ext = entry
            .path()
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !ALLOWED_EXT.contains(&ext.as_str()) {
            continue; // 顶层非白名单文件（编辑器临时文件等）忽略
        }
        let bytes = std::fs::read(entry.path())
            .map_err(|e| format!("读 {} 失败：{e}", entry.path().display()))?;
        put(&mut writer, &file_name, &bytes)?;
    }
    // lib/ 递归（私有库：require 单段名或 lib. 前缀 → scripts/<name>/lib/）。
    let lib_dir = script_dir.join("lib");
    // `lib` 本身也可能是符号链接：symlink_metadata 不跟随，是链接就整目录跳过
    // （否则 `is_dir()` 会跟随到脚本目录外，绕过下面的逐项 symlink 检查）。
    let lib_is_symlink = std::fs::symlink_metadata(&lib_dir)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false);
    if !lib_is_symlink && lib_dir.is_dir() {
        let mut stack = vec![(lib_dir.clone(), String::from("lib"), 0usize)];
        while let Some((dir, rel, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                return Err(format!("{rel} 目录层级超过 {MAX_DEPTH} 上限"));
            }
            let entries =
                std::fs::read_dir(&dir).map_err(|e| format!("读 {} 失败：{e}", dir.display()))?;
            for entry in entries {
                let entry = entry.map_err(|e| format!("读 {} 失败：{e}", dir.display()))?;
                let path = entry.path();
                let file_name = entry.file_name().to_string_lossy().to_string();
                let child_rel = format!("{rel}/{file_name}");
                let file_type = entry
                    .file_type()
                    .map_err(|e| format!("读 {} 失败：{e}", path.display()))?;
                if file_type.is_symlink() {
                    continue; // 不跟随符号链接（防目录环/越界）
                }
                if file_type.is_dir() {
                    stack.push((path, child_rel, depth + 1));
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if !ALLOWED_EXT.contains(&ext.as_str()) {
                    return Err(format!(
                        "文件 {child_rel} 扩展名不在白名单（{ALLOWED_EXT:?}）"
                    ));
                }
                let bytes =
                    std::fs::read(&path).map_err(|e| format!("读 {} 失败：{e}", path.display()))?;
                put(&mut writer, &child_rel, &bytes)?;
            }
        }
    }
    let cursor = writer.finish().map_err(|e| format!("收尾 ZIP 失败：{e}"))?;
    Ok(cursor.into_inner())
}
