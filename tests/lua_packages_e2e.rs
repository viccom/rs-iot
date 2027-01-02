//! Lua 托管包 P2 REST 集成测试：真实 lux + axum router + 临时 scripts 根。

#![cfg(feature = "lua")]

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
#[cfg(feature = "lua-http")]
use axum::routing::get;
use axum::Router;
#[cfg(feature = "lua-http")]
use ed25519_dalek::Signer;
use rs_iot::api::{build_router, AppState};
use rs_iot::config::AppConfig;
use rs_iot::host::{CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::types::Hwid;
#[cfg(feature = "lua-http")]
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zip::write::SimpleFileOptions;

struct TestApp {
    app: Router,
    handle: lux::ServerHandle,
    client: lux::EmbeddedClient,
    scripts: PathBuf,
    token: String,
}

async fn test_app(verify_keys: Vec<String>) -> TestApp {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let data_dir = common::test_data_dir(&format!("lua-packages-{}-{nanos}", std::process::id()));
    let (handle, client) = common::start_lux(data_dir.to_str().expect("utf8")).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");

    let scripts = std::env::temp_dir().join(format!(
        "rsiot-lua-packages-scripts-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&scripts);
    std::fs::create_dir_all(&scripts).unwrap();

    let shutdown = CancellationToken::new();
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown,
        ctl_registry: CtlRegistry::new(std::sync::Arc::new(
            rs_iot::process_metrics::ProcessMetrics::new(),
        )),
        bridge_registry: rs_iot::host::BridgeRegistry::new(),
        metrics: std::sync::Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let (hub_tx, _hub_rx) = tokio::sync::mpsc::channel(64);
    let mgr = Arc::new(InstanceManager::new(ctx, hub_tx));
    let config = AppConfig {
        lua_scripts_root: scripts.to_string_lossy().to_string(),
        lua_package_verify_keys: verify_keys,
        ..Default::default()
    };
    let state = AppState {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        mgr,
        hwid: Hwid::new("it-hwid"),
        jwt_secret: "test-secret-0123456789abcdef".into(),
        version: "itest",
        metrics: std::sync::Arc::new(rs_iot::process_metrics::ProcessMetrics::new()),
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        log_ringbuffer: std::sync::Arc::new(rs_iot::log_ringbuffer::LogRingBuffer::new(2000)),
        event_bus: rs_iot::event_bus::EventBus::dummy(),
        config: rs_iot::config::shared(config),
        config_path: None,
        history_stats: None,
        history_engine_state: std::sync::Arc::from("disabled"),
        history_reader: None,
        history_telemetry: None,
        rtdata_watch: std::sync::Arc::new(rs_iot::rtdata_watch::RtdataWatchService::new()),
    };
    let app = build_router(state);
    let token = login(&app).await;
    TestApp {
        app,
        handle,
        client,
        scripts,
        token,
    }
}

async fn login(app: &Router) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/user/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"user_id":"admin","pass":"admin"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    json["token"].as_str().unwrap().to_string()
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 16 << 20)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).expect("json body")
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    token: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> axum::response::Response {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    app.clone()
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

fn package(id: &str, version: &str, marker: &str) -> Vec<u8> {
    let manifest = format!(
        r#"{{"schema":1,"kind":"script","id":"{id}","version":"{version}","name":"Demo","description":"demo","license":"MIT","entrypoint":"main.lua","runtime":{{"kind":"rs-iot-lua","api_ver":1,"features":[],"roles":["collector"]}},"dependencies":[]}}"#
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

#[cfg(feature = "lua-http")]
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(feature = "lua-http")]
fn manifest_sha(package: &[u8]) -> String {
    let mut archive = zip::ZipArchive::new(Cursor::new(package)).unwrap();
    let mut entry = archive.by_name("manifest.json").unwrap();
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    sha256_hex(rs_iot::model::sync::canonical_json(&value).as_bytes())
}

#[cfg(feature = "lua-http")]
fn hex_key(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn import_query_readonly_rollback_detach_remove() {
    let t = test_app(Vec::new()).await;
    let v1 = package("viccom/demo", "1.0.0", "function collect() end");
    let v2 = package("viccom/demo", "1.1.0", "function collect() end -- v2");

    // dry_run: 校验通过但不落盘（发布前冒烟门禁）。
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/import?dry_run=true",
        &t.token,
        Some("application/vnd.iot.luapkg"),
        v1.clone(),
    )
    .await;
    let status = resp.status();
    let dry = body_json(resp).await;
    assert_eq!(status, StatusCode::OK, "{dry:?}");
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["would_install"]["install_name"], "viccom__demo");
    assert_eq!(dry["would_install"]["version"], "1.0.0");
    let resp = call(
        &t.app,
        "GET",
        "/api/v1/lua/packages",
        &t.token,
        None,
        Vec::new(),
    )
    .await;
    let list = body_json(resp).await;
    assert_eq!(
        list["packages"].as_array().map(|items| items.len()),
        Some(0),
        "dry-run 不得落盘"
    );

    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/import",
        &t.token,
        Some("application/vnd.iot.luapkg"),
        v1.clone(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "{:?}", body_json(resp).await);

    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/import",
        &t.token,
        Some("application/vnd.iot.luapkg"),
        v2,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = call(
        &t.app,
        "GET",
        "/api/v1/lua/packages",
        &t.token,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let list = body_json(resp).await;
    assert_eq!(list["packages"][0]["install_name"], "viccom__demo");
    assert_eq!(list["packages"][0]["version"], "1.1.0");
    assert_eq!(list["packages"][0]["trust"], "unsigned_import");

    let resp = call(
        &t.app,
        "GET",
        "/api/v1/lua/packages/viccom__demo",
        &t.token,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let detail = body_json(resp).await;
    assert_eq!(detail["manifest"]["id"], "viccom/demo");
    assert_eq!(detail["modified"], false);

    // 只读闸：托管包不能被脚本编辑器覆盖。
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/script/save",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({"name":"viccom__demo","content":"x"})).unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let err = body_json(resp).await;
    assert_eq!(err["error"]["code"], "package_managed");

    // 回滚到缓存中的 1.0.0。
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/viccom__demo/rollback",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({"version":"1.0.0"})).unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["version"], "1.0.0");

    // 插入引用实例 → remove 被引用守卫拒绝。
    let inst = serde_json::json!({
        "inst_id": "inst_demo",
        "inst_name": "demo",
        "app_code": "luaClient",
        "app_type": "south",
        "auto_start": false,
        "app_config": {"script": "viccom__demo", "scripts_root": t.scripts.to_string_lossy()},
        "devices": []
    });
    rs_iot::db::instances::set_raw(&t.client, "inst_demo", &inst.to_string())
        .await
        .unwrap();
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/viccom__demo/remove",
        &t.token,
        Some("application/json"),
        b"{}".to_vec(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let err = body_json(resp).await;
    assert_eq!(err["error"]["code"], "referenced");
    assert_eq!(err["error"]["referenced_by"][0], "inst_demo");

    // detach 后转为本地脚本，save 放行。
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/viccom__demo/detach",
        &t.token,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/script/save",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(
            &serde_json::json!({"name":"viccom__demo","content":"function collect() end -- local"}),
        )
        .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(&t.scripts);
    common::stop_lux(t.handle).await;
}

/// V2B-3：托管包复刻为本地——整包目录复制、移除 sidecar、原托管包保留。
#[tokio::test]
async fn clone_managed_package_to_local_keeps_source_and_files() {
    let t = test_app(Vec::new()).await;
    let pkg = package("viccom/demo", "1.0.0", "function collect() end");
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/import",
        &t.token,
        Some("application/vnd.iot.luapkg"),
        pkg,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let source = t.scripts.join("viccom__demo");
    std::fs::write(source.join("README.md"), "package docs").unwrap();
    std::fs::create_dir_all(source.join("lib")).unwrap();
    std::fs::write(source.join("lib/helper.lua"), "return {}").unwrap();

    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/viccom__demo/clone",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({"new_name": "demo-local"})).unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["install_name"], "demo-local");
    assert_eq!(body["source_install_name"], "viccom__demo");
    assert_eq!(body["kind"], "local");

    let cloned = t.scripts.join("demo-local");
    assert!(cloned.join("main.lua").is_file());
    assert!(cloned.join("manifest.json").is_file());
    assert!(cloned.join("README.md").is_file());
    assert!(cloned.join("lib/helper.lua").is_file());
    assert!(!cloned.join(".package.json").exists(), "副本必须去 sidecar");
    assert!(
        source.join(".package.json").is_file(),
        "原托管包保留 sidecar"
    );

    // 副本是普通本地脚本：编辑器 save 放行。
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/script/save",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(
            &serde_json::json!({"name":"demo-local","content":"function collect() end -- local"}),
        )
        .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // 目标冲突 / 非法名 / 源不存在。
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/viccom__demo/clone",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({"new_name": "demo-local"})).unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(resp).await["error"]["code"], "local_collision");

    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/viccom__demo/clone",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({"new_name": "../escape"})).unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(resp).await["error"]["code"], "invalid_id");

    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/missing__pkg/clone",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({"new_name": "other-local"})).unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(resp).await["error"]["code"], "not_found");

    // detach 后原目录不再托管 → clone 拒绝。
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/viccom__demo/detach",
        &t.token,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/viccom__demo/clone",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({"new_name": "other-local"})).unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        body_json(resp).await["error"]["code"],
        "not_package_managed"
    );

    let _ = std::fs::remove_dir_all(&t.scripts);
    common::stop_lux(t.handle).await;
}

#[cfg(feature = "lua-http")]
#[tokio::test]
async fn sync_from_signed_catalog_and_capabilities() {
    let sk = ed25519_dalek::SigningKey::from_bytes(&[11u8; 32]);
    let vk = sk.verifying_key().to_bytes();
    let t = test_app(vec![hex_key(&vk)]).await;

    let v1 = package("viccom/demo", "1.0.0", "function collect() end");
    let v2 = package("viccom/demo", "1.1.0", "function collect() end -- v2");
    let sha1 = sha256_hex(&v1);
    let sha2 = sha256_hex(&v2);
    let index = serde_json::json!({
        "schema": 1,
        "channel": "stable",
        "packages": [
            {"id":"viccom/demo","kind":"script","version":"1.0.0","channel":"stable","manifest_sha256":manifest_sha(&v1),"artifact_sha256":sha1,"size":v1.len(),"roles":["collector"],"api_ver":1,"features":[]},
            {"id":"viccom/demo","kind":"script","version":"1.1.0","channel":"stable","manifest_sha256":manifest_sha(&v2),"artifact_sha256":sha2,"size":v2.len(),"roles":["collector"],"api_ver":1,"features":[]}
        ]
    });
    let index_bytes = serde_json::to_vec(&index).unwrap();
    let sig = sk.sign(&index_bytes).to_bytes().to_vec();
    let mut artifacts = BTreeMap::new();
    artifacts.insert(sha1, v1);
    artifacts.insert(sha2, v2);
    let catalog_url = start_catalog(index_bytes, sig, artifacts).await;

    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/sync",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({
            "catalog_url": catalog_url,
            "channel": "stable",
            "packages": ["viccom/demo@1.0.0"],
            "mode": "pin"
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["applied"][0]["to"], "1.0.0");

    let resp = call(
        &t.app,
        "POST",
        "/api/v1/lua/packages/sync",
        &t.token,
        Some("application/json"),
        serde_json::to_vec(&serde_json::json!({
            "catalog_url": catalog_url,
            "channel": "stable",
            "mode": "latest"
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["applied"][0]["to"], "1.1.0");

    let resp = call(
        &t.app,
        "GET",
        "/api/v1/lua/capabilities",
        &t.token,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let caps = body_json(resp).await;
    assert_eq!(caps["api_ver"]["cur"], 1);
    assert!(caps["roles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r == "collector"));
    assert_eq!(caps["builtin_modules"][0], "json");

    let _ = std::fs::remove_dir_all(&t.scripts);
    common::stop_lux(t.handle).await;
}

#[cfg(feature = "lua-http")]
async fn start_catalog(
    index: Vec<u8>,
    sig: Vec<u8>,
    artifacts: BTreeMap<String, Vec<u8>>,
) -> String {
    let index_route = {
        let bytes = index.clone();
        move || {
            let bytes = bytes.clone();
            async move { bytes }
        }
    };
    let sig_route = {
        let bytes = sig.clone();
        move || {
            let bytes = bytes.clone();
            async move { bytes }
        }
    };
    let artifact_route = move |axum::extract::Path(sha): axum::extract::Path<String>| {
        let artifacts = artifacts.clone();
        async move {
            let sha = sha.trim_end_matches(".luapkg").to_string();
            artifacts
                .get(&sha)
                .cloned()
                .map(|bytes| (StatusCode::OK, bytes))
                .unwrap_or_else(|| (StatusCode::NOT_FOUND, Vec::new()))
        }
    };
    let app = Router::new()
        .route("/catalog/index.json", get(index_route))
        .route("/catalog/index.json.sig", get(sig_route))
        .route("/catalog/artifacts/{sha}", get(artifact_route));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind catalog");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/catalog")
}

// ---------- V2B-15：本地 .luapkg 打包（pack 回环校验） ----------

/// `POST /api/v1/lua/packages/pack`：本地脚本目录 → .luapkg 字节流（ZIP 含
/// manifest.json + main.lua + lib/ 递归），产物过 manifest v1 全量校验；
/// 非法请求（保留目录/缺脚本/坏 id/坏 manifest 值）拒绝且零产物。
#[tokio::test]
async fn pack_local_script_produces_validated_luapkg() {
    let TestApp {
        app,
        handle,
        scripts,
        token,
        ..
    } = test_app(Vec::new()).await;

    // 造本地脚本：main.lua + lib/util.lua + 根 README.md + lib/icon.png。
    let dir = scripts.join("mypkg");
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(
        dir.join("main.lua"),
        "-- @role collector\nfunction collect() end\n",
    )
    .unwrap();
    std::fs::write(dir.join("lib").join("util.lua"), "return {}\n").unwrap();
    std::fs::write(dir.join("README.md"), "# mypkg\n").unwrap();
    std::fs::write(dir.join("lib").join("icon.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    #[cfg(unix)]
    {
        // 符号链接不得打入包（lib/ 内的链接文件）。
        let outside = scripts.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("leak.md"), "leak\n").unwrap();
        std::os::unix::fs::symlink(outside.join("leak.md"), dir.join("lib").join("escape.md"))
            .unwrap();
    }

    let body = |id: &str, version: &str| {
        serde_json::json!({
            "name": "mypkg", "id": id, "version": version,
            "name_label": "My Package", "description": "本地打包验证",
            "license": "MIT", "roles": ["collector"]
        })
        .to_string()
        .into_bytes()
    };
    async fn call_pack(app: &Router, token: &str, body: Vec<u8>) -> axum::response::Response {
        call(
            app,
            "POST",
            "/api/v1/lua/packages/pack",
            token,
            Some("application/json"),
            body,
        )
        .await
    }

    // 合法打包：200 + luapkg 内容类型；产物可被 import dry-run 解析。
    let resp = call_pack(&app, &token, body("local/mypkg", "1.0.0")).await;
    assert_eq!(resp.status(), StatusCode::OK, "pack 应成功");
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/vnd.iot.luapkg")
    );
    let bytes = axum::body::to_bytes(resp.into_body(), 8 << 20)
        .await
        .unwrap();
    // 产物必须带顶层 README.md 与 lib/icon.png（此前只打 lib/ 会静默丢根文件，
    // png 也不在白名单）。
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes.clone())).unwrap();
    let names: Vec<String> = (0..archive.len())
        .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
        .collect();
    for want in [
        "manifest.json",
        "main.lua",
        "README.md",
        "lib/util.lua",
        "lib/icon.png",
    ] {
        assert!(names.iter().any(|n| n == want), "缺少 {want}：{names:?}");
    }
    assert!(
        !names.iter().any(|n| n == "lib/escape.md"),
        "lib/ 内符号链接不得打入包：{names:?}"
    );
    #[cfg(unix)]
    {
        // lib 本身是符号链接：整目录跳过（不跟随到脚本目录外）。
        let dir2 = scripts.join("sympkg");
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(
            dir2.join("main.lua"),
            "-- @role collector\nfunction collect() end\n",
        )
        .unwrap();
        let outside2 = scripts.join("outside2");
        std::fs::create_dir_all(&outside2).unwrap();
        std::fs::write(outside2.join("leak.md"), "leak\n").unwrap();
        std::os::unix::fs::symlink(&outside2, dir2.join("lib")).unwrap();
        let body2 = serde_json::json!({
            "name": "sympkg", "id": "local/sympkg", "version": "1.0.0",
            "name_label": "Symlink Package", "description": "符号链接防护",
            "license": "MIT", "roles": ["collector"]
        })
        .to_string()
        .into_bytes();
        let resp = call_pack(&app, &token, body2).await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "lib 链接脚本应可打包但跳过 lib"
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 8 << 20)
            .await
            .unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert!(
            !names.iter().any(|n| n.starts_with("lib/")),
            "lib 为符号链接时不得跟随打包：{names:?}"
        );
    }
    // 回环：产物过 import dry-run。
    let resp2 = call(
        &app,
        "POST",
        "/api/v1/lua/packages/import?dry_run=true",
        &token,
        Some("application/vnd.iot.luapkg"),
        bytes.to_vec(),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK, "产物须过 dry-run 校验");
    let v = body_json(resp2).await;
    assert_eq!(v["would_install"]["id"], "local/mypkg", "{v}");

    // 非法：引用不存在脚本 → 404。
    let mut bad = body("local/x", "1.0.0");
    let mut req_body = serde_json::from_slice::<serde_json::Value>(&bad).unwrap();
    req_body["name"] = serde_json::json!("no_such");
    bad = req_body.to_string().into_bytes();
    let resp = call_pack(&app, &token, bad).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 非法：保留目录名 → 400。
    let mut req_body =
        serde_json::from_slice::<serde_json::Value>(&body("local/x", "1.0.0")).unwrap();
    req_body["name"] = serde_json::json!("_lib");
    let resp = call_pack(&app, &token, req_body.to_string().into_bytes()).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 非法：id 无 publisher 段 → 400。
    let resp = call_pack(&app, &token, body("nopath", "1.0.0")).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 非法：version 非 SemVer → 400（回环校验拦截）。
    let resp = call_pack(&app, &token, body("local/mypkg", "not-semver")).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let _ = std::fs::remove_dir_all(&scripts);
    common::stop_lux(handle).await;
}
