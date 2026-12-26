//! Lua 托管包 REST 端点（P2）：能力探测、已安装查询、sync/import/rollback/detach/remove。

use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::api::{error_json, AppState};
use crate::plugin::lua_core::manage;
use crate::types::InstConfig;

fn root(st: &AppState) -> PathBuf {
    PathBuf::from(&st.config.lua_scripts_root)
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
        st.config.lua_package_cache_versions,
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
                st.config.lua_package_cache_versions,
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
            let keys = match manage::package_verify_keys(&st.config.lua_package_verify_keys) {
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
                st.config.lua_package_cache_versions,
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
        .or_else(|| st.config.lua_package_catalog_url.clone());
    let Some(catalog_url) = catalog_url else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            "缺少 catalog_url（body 或配置 lua_package_catalog_url）",
            serde_json::json!({}),
        );
    };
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
        &st.config.lua_package_catalog_trust,
        &st.config.lua_package_verify_keys,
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
    let token = body
        .catalog_token
        .clone()
        .or_else(|| st.config.lua_package_catalog_token.clone());
    let root = root(&st);
    let mut outcome = match manage::sync_packages(
        &root,
        request,
        &keys,
        st.config.lua_package_cache_versions,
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
        .or_else(|| st.config.lua_package_catalog_url.clone());
    let Some(catalog_url) = catalog_url else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            "缺少 catalog_url（query 或配置 lua_package_catalog_url）",
            serde_json::json!({}),
        );
    };
    let trust = match manage::catalog_verify_keys(
        &catalog_url,
        &st.config.lua_package_catalog_trust,
        &st.config.lua_package_verify_keys,
    ) {
        Ok(trust) => trust,
        Err(error) => return map_error(error),
    };
    let request = manage::CatalogRequest {
        catalog_url,
        channel: q.channel.clone().unwrap_or_else(|| "stable".into()),
        allowed_publishers: trust.allowed_publishers,
    };
    let token = q
        .catalog_token
        .clone()
        .or_else(|| st.config.lua_package_catalog_token.clone());
    match manage::fetch_catalog(&root(&st), request, &trust.keys, token).await {
        Ok(listing) => Json(listing).into_response(),
        Err(error) => map_error(error),
    }
}
