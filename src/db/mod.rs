//! lux 存储层。
//!
//! 目录内实际混居三类职责（2026-11-01 分层耦合审查记录；拆目录要动 100+ 调用点，
//! 暂不实施——新增模块请按此归类，别再扩大混居面）：
//!
//! - **基础设施**：`build_lux_config` / `shutdown_lux`（配置 lux 生命周期）、
//!   `build_rtdata_lux_config` / `shutdown_rtdata_lux`（rtdata 内存 lux 生命周期）、`identity`（引导）；
//! - **存储原语**（纯读写，无外部副作用）：`rtdata` / `luakv` / `stat` / `secrets` /
//!   `users` / `groups`；
//! - **领域服务**（跨表级联或发 EventBus）：`alarms`（fire/clear + SSE 事件）、
//!   `ext_token`（签发/校验/删除）、`dev_registry`（dev2inst 归属治理）。
//!
//! 判据：新增函数若发 EventBus 或做跨表级联，属领域服务——理想位置是顶层域模块，
//! 退而求其次也要与纯存储原语在文档/命名上可区分（`alarms.rs` 头注即此先例）。

pub mod alarms;
pub mod dev_registry;
pub mod ext_token;
pub mod groups;
pub mod identity;
pub mod instances;
pub mod luakv;
pub mod rtdata;
pub mod secrets;
pub mod stat;
pub mod users;

use crate::config::AppConfig;
use lux::{ServerConfig, StorageConfig, StorageMode};
use std::path::Path;
use std::time::Duration;

/// 单元测试用的 lux client 包装。
///
/// lux `3f75c17`（shutdown durability barrier）起，丢弃 `ServerHandle` 会让
/// `shutdown_rx` 的 Sender 全部释放 → server 判定关闭 → `accepting_work=false`，
/// 之后所有命令返回 `SERVER shutting down; new work is not accepted`。官方
/// embedded 用法（README）要求把 handle 持有到显式 `shutdown_and_wait()`。
///
/// 旧测试辅助函数只返回 `handle.client()` 并把 handle 当场丢弃；部分辅助函数
/// （`lua_host_ctx` 等）只把 clone 出的 client 塞进 `HostContext`，包装本体同样
/// 活不过函数返回。故 `new` 把 handle 注册到进程级表中持有到测试进程结束——
/// 为 lux 启动准备 state 目录：预建根目录并收紧到 owner-only。
///
/// lux 自 `827d1dd` 起在 `ensure_dir` 中校验 state 路径，`mode & 0o022 != 0` 即拒
/// （`unsafe state path: directory is writable by another user`）。本地 lux 补丁
/// （`src/file_security.rs::create_dir_all_private`）已改为用 `DirBuilder::mode(0o700)`
/// 创建缺失目录（含 `shard_*/journal/storage` 子目录），不再受进程 umask 影响。
///
/// 本函数保留为**调用侧防御**：预建根目录并显式 chmod 0o700，使旧版 lux
/// （无补丁）在根目录一层也能通过，同时避免在进程级改 umask（旧实现曾
/// `umask(0o077)`，会影响本进程后续所有文件创建，副作用过大）。
pub fn prepare_lux_data_dir(path: impl AsRef<Path>) -> std::io::Result<()> {
    let path = path.as_ref();
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// D-LUX-1：非 loopback 绑定强制认证的启动校验（纯函数便于单测）。
///
/// - loopback 白名单（`127.0.0.1` / `::1` / `localhost`，大小写不敏感）→ 放行
///   （无密码单机信任模型，维持现状）
/// - 非 loopback 且 password 空 → 拒绝，错误信息含两条出路：
///   设 `[lux] password` 或改回 loopback 绑定
/// - 非 loopback 且 password 非空 → 放行（RESP 强制 AUTH）
pub fn validate_lux_bind(bind_host: &str, password: &str) -> Result<(), String> {
    let loopback = matches!(
        bind_host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "::1" | "localhost"
    );
    if loopback || !password.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "lux RESP binds non-loopback ({bind_host}) without a password; \
             set [lux] password in config, or bind back to loopback \
             (127.0.0.1 / ::1 / localhost)"
        ))
    }
}

/// 构造 lux `ServerConfig`：
///
/// - RESP 监听 `bind_host:port`（默认 127.0.0.1:6390）；非 loopback 绑定须带
///   `[lux] password`（D-LUX-1：`validate_lux_bind` 拒绝无密码配置，主启动路径
///   `run_app` 以 Err 前置拦截，此处 panic 兜住绕过 run_app 的调用方；lux 自身
///   对非 loopback 无认证另有 `allow_insecure_no_auth` 拒绝兜底，双保险）
/// - 禁用 lux 自带 HTTP（`http_port = 0`），管理面用我们自己的 axum :8790
/// - `storage.mode = Tiered`：每写刷 WAL，真正持久化
/// - `save_interval` 保留周期快照（截断 WAL，避免无限增长）
/// - `auth.enabled = false`：JWT 由 rs-iot 自管，不用 lux 的 /auth/v1/*
///
/// `ServerConfig` 字段众多且常增减，按字段逐一赋值比维护完整字面量更稳，
/// 故以 `expect` 放行 field_reassign（若 lux 提供 Builder，可移除）。
#[expect(clippy::field_reassign_with_default)]
pub fn build_lux_config(cfg: &AppConfig) -> ServerConfig {
    if let Err(msg) = validate_lux_bind(&cfg.lux.bind_host, &cfg.lux.password) {
        panic!("lux RESP bind rejected: {msg}");
    }
    // lux 827d1dd 起校验 state 目录必须 owner-only（详见 prepare_lux_data_dir）。
    // run_app 生产路径已 create_dir_all，此处补齐权限收紧；测试辅助函数直接调
    // 本函数时亦一并满足前置条件。
    prepare_lux_data_dir(&cfg.lux.data_dir).unwrap_or_else(|e| {
        panic!("prepare lux data_dir {}: {e}", cfg.lux.data_dir);
    });
    let non_loopback = !cfg.lux.password.is_empty();
    let mut sc = ServerConfig::default();
    sc.bind_host = cfg.lux.bind_host.clone();
    sc.port = cfg.lux.port;
    sc.http_port = 0;
    sc.enable_resp = true;
    // D-LUX-1：非 loopback（配置了 password）强制 AUTH；loopback 维持无密码单机信任
    sc.require_auth = non_loopback;
    sc.password = cfg.lux.password.clone();
    sc.auth = lux::AuthConfig::default();
    sc.data_dir = cfg.lux.data_dir.clone();
    // lux 0.37.1（上游 0f78b22）把 DurabilityConfig::default() 从历史默认
    // EverySecond 改成了 AlwaysSync：每条 mutation 都在全局 journal 锁内 fsync。
    // rtdata 现已拆到独立内存 runtime（build_rtdata_lux_config）；配置库仍显式
    // 选 EverySecond，避免依赖库默认值（否则管理面/模型/发现队列的逐写 fsync
    // 同样会被放大；历史 rtdata 单库实测 1000 设备×100 点可掉到 ~5 万点/秒）。
    // 这里显式恢复历史默认 EverySecond：
    // WAL append 先于内存 apply，后台周期 fsync；进程 kill -9 仍可由 OS 页缓存
    // 中的 WAL 回放，仅整机断电最多丢一个同步窗口。
    //
    // sync_interval 选 250ms（lux 允许 1..=1000ms）：隔离实测 100×10k 写入
    // 吞吐与 1s 档持平（~1.4–1.5M 点/秒、~90–97MB/s WAL），但最大单轮耗时从
    // 1322ms 降到 700ms（1s 档额外叠加约 600ms 的周期 fsync 阻塞）。显式赋值
    // 同时防止库默认值再次静默改变写入吞吐（回归锁：
    // build_lux_config_uses_every_second_durability）。
    sc.durability = lux::DurabilityConfig {
        policy: lux::DurabilityPolicy::EverySecond,
        sync_interval: Duration::from_millis(250),
    };
    sc.storage = StorageConfig {
        mode: StorageMode::Tiered,
        dir: cfg.lux.data_dir.clone(),
    };
    // Tiered 下 save_interval 不能为 0（否则 WAL 不被截断、无限增长）
    sc.save_interval = Duration::from_secs(cfg.lux.save_interval_secs.max(1));
    sc
}

/// 构造 rtdata 专用内存 lux `ServerConfig`（`Memory` + `Ephemeral`，不落盘）。
///
/// 背景：rtdata 与持久配置共用一个 lux runtime 时受 Tiered WAL 带宽上限约束
/// （实测 66.67 字节/点、磁盘 ~90–97 MB/s，对应 ~1.4–1.5M 点/秒）。rtdata 是
/// 最新值缓存而非持久配置，独立 runtime 用 `Memory + Ephemeral` 可完全去掉
/// WAL/快照（隔离实测 ~5.47M 点/秒）。
///
/// 关键约束：
/// - `enable_resp=false` + `http_port=0`：仅供进程内 `EmbeddedClient` 使用；
/// - `save_interval=Duration::ZERO` + `encryption.state_path/seal_path=Some("")`：
///   杜绝任何落盘路径；
/// - `data_dir` 使用独立占位路径：Ephemeral 不创建目录、不持持久化锁，仅避免与
///   配置库的 pending-restore/快照路径混用；
/// - **不得**对该 handle 调用 [`shutdown_lux`]：lux 的 `SAVE` 没有 Ephemeral 防呆，
///   会写出 `lux.dat`；关闭请用 [`shutdown_rtdata_lux`]。
pub fn build_rtdata_lux_config(cfg: &AppConfig) -> ServerConfig {
    let base = cfg.lux.data_dir.trim();
    let data_dir = if base.is_empty() {
        ".rtdata-memory".to_string()
    } else {
        format!("{base}/.rtdata-memory")
    };
    // P1-1：rtdata 是最新值缓存，必须有显式内存上限；超限时 lux 按
    // NoEviction 拒绝写入（保留已有最新值，不静默淘汰设备数据）。
    // 加载期 validate 会拒绝 0/超大值；这里 max(1) 兜住绕过加载入口的直接构造。
    let max_memory_mb = cfg.rtdata.max_memory_mb.max(1);
    ServerConfig {
        bind_host: "127.0.0.1".to_string(),
        port: 0,
        http_port: 0,
        enable_resp: false,
        require_auth: false,
        password: String::new(),
        auth: lux::AuthConfig::default(),
        data_dir,
        storage: StorageConfig {
            mode: StorageMode::Memory,
            dir: String::new(),
        },
        durability: lux::DurabilityConfig {
            policy: lux::DurabilityPolicy::Ephemeral,
            sync_interval: Duration::from_secs(1),
        },
        save_interval: Duration::ZERO,
        encryption: lux::EncryptionConfig {
            state_path: Some(String::new()),
            seal_path: Some(String::new()),
            auto_init: false,
            ..lux::EncryptionConfig::default()
        },
        eviction: lux::EvictionConfig {
            max_memory: max_memory_mb.saturating_mul(1024 * 1024),
            policy: lux::EvictionPolicy::NoEviction,
            sample_size: 5,
        },
        ..ServerConfig::default()
    }
}

/// 优雅关闭 lux：先 `SAVE` 刷盘，再 `shutdown_and_wait`。
///
/// 关键陷阱：lux 的 `shutdown_and_wait()` 默认**不落盘**——
/// Memory 模式会丢自上次快照以来的写入，Tiered 模式 WAL 不截断。
/// 因此关闭前必须显式 `SAVE`。
pub async fn shutdown_lux(handle: lux::ServerHandle) -> Result<(), crate::error::RsIotError> {
    let client = handle.client();
    match execute_write(&client, "SAVE", &[]).await {
        Ok(()) => tracing::info!("lux SAVE ok (snapshot flushed)"),
        Err(e) => tracing::warn!("lux SAVE failed during shutdown: {e}"),
    }
    drop(client);
    handle.shutdown_and_wait().await?;
    Ok(())
}

/// 关闭 rtdata 内存 lux runtime（**不 SAVE**）。
///
/// rtdata runtime 是 `Memory + Ephemeral`：无 WAL、无快照。lux 的 `SAVE` 命令
/// 在 Ephemeral 策略下仍会写 `lux.dat`，因此这里只做 `shutdown_and_wait()`。
pub async fn shutdown_rtdata_lux(
    handle: lux::ServerHandle,
) -> Result<(), crate::error::RsIotError> {
    handle.shutdown_and_wait().await?;
    tracing::info!("rtdata lux shutdown ok (ephemeral, no SAVE)");
    Ok(())
}

/// 两库键总数（配置库 + rtdata 内存库），保持 `/sysstatus.dbsize` 与 selfMonitor
/// `dbsize` 的“总键数”原口径。
pub async fn dbsize_total(lux: &lux::EmbeddedClient, rtdata_lux: &lux::EmbeddedClient) -> i64 {
    fn int_value(v: Result<lux::EmbeddedValue, lux::LuxError>) -> i64 {
        match v {
            Ok(lux::EmbeddedValue::Int(n)) => n,
            _ => 0,
        }
    }
    let config = int_value(lux.execute_value("DBSIZE", &[]).await);
    let rtdata = int_value(rtdata_lux.execute_value("DBSIZE", &[]).await);
    config + rtdata
}

/// 从原始 RESP 响应中提取命令级错误（`-ERR ...` / `-OOM ...` → `Some(消息)`）。
///
/// lux `EmbeddedClient::execute` 返回**原始 RESP 字节**：命令级失败（参数错误、
/// OOM 拒绝、WRONGTYPE 等）仍是 `Ok(Bytes)`，只是首字节为 `-`。仅判 `Result`
/// 会把失败误记为成功——rtdata 写路径已实证（NoEviction `-OOM` 被当成功写入）。
pub(crate) fn resp_error(resp: &[u8]) -> Option<String> {
    if resp.first() == Some(&b'-') {
        Some(String::from_utf8_lossy(&resp[1..]).trim().to_string())
    } else {
        None
    }
}

/// 执行**写命令**并把 RESP 命令级错误转成 `Err`。
///
/// 所有 HSET/HDEL/DEL/SET/SETEX/SAVE 等**不取返回值**的写路径统一走本函数；
/// 需要返回值的读/写用 `execute_value`（它会把 `EmbeddedValue::Error` 转成
/// `Err`）。错误类型沿用 `RsIotError::Lux(LuxError::Command(_))`，与既有
/// `?` 传播路径的 REST 错误映射保持一致。
pub async fn execute_write(
    c: &lux::EmbeddedClient,
    cmd: &str,
    args: &[&str],
) -> Result<(), crate::error::RsIotError> {
    let resp = c.execute(cmd, args).await?;
    match resp_error(&resp) {
        Some(msg) => Err(crate::error::RsIotError::Lux(lux::LuxError::Command(msg))),
        None => Ok(()),
    }
}

// ---------- lux Hash 读写 helper（审计 B4 自 api/mod.rs 下沉） ----------
// 原定义于 api 层导致 model::migrate / lua_north::compat 反向 use crate::api
//（全仓仅有的 2 个循环依赖环根因）——db 是 lux 值转换的应许之家。

/// RESP 单值 → String（Bulk/Simple/Int 直映，其余空串）。
pub fn str_from_value(v: &lux::EmbeddedValue) -> String {
    match v {
        lux::EmbeddedValue::Bulk(b) => String::from_utf8_lossy(b).to_string(),
        lux::EmbeddedValue::Simple(s) => s.clone(),
        lux::EmbeddedValue::Int(i) => i.to_string(),
        _ => String::new(),
    }
}

/// lux `EmbeddedValue` → 字符串（Bulk/Simple；空串保留，其余变体 → `None`）。
pub fn embedded_to_string_allow_empty(v: lux::EmbeddedValue) -> Option<String> {
    match v {
        lux::EmbeddedValue::Bulk(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        lux::EmbeddedValue::Simple(s) => Some(s),
        _ => None,
    }
}

/// lux `EmbeddedValue` → 非空字符串（Bulk/Simple；空串与其余变体 → `None`）。
pub fn embedded_to_string(v: lux::EmbeddedValue) -> Option<String> {
    embedded_to_string_allow_empty(v).filter(|s| !s.is_empty())
}

/// `HGETALL key` → JSON 对象（每个 value 尝试解析为 JSON，失败保留原始字符串）。
pub async fn hgetall(lux: &lux::EmbeddedClient, key: &str) -> serde_json::Value {
    match lux.execute_value("HGETALL", &[key]).await {
        Ok(lux::EmbeddedValue::Array(arr)) => {
            // 奇数长度 = field/value 对不完整（lux HGETALL 正常恒偶数）——尾部
            // 元素将被丢弃，静默吞不如留痕（审查 Phase2-L4）。
            if arr.len() % 2 != 0 {
                tracing::warn!(
                    "[db] HGETALL {key} 返回奇数长度 {}，尾部元素丢弃",
                    arr.len()
                );
            }
            let mut map = serde_json::Map::new();
            let mut i = 0;
            while i + 1 < arr.len() {
                let k = str_from_value(&arr[i]);
                let raw = str_from_value(&arr[i + 1]);
                let parsed = serde_json::from_str(&raw).unwrap_or(serde_json::Value::String(raw));
                map.insert(k, parsed);
                i += 2;
            }
            serde_json::Value::Object(map)
        }
        _ => serde_json::Value::Object(serde_json::Map::new()),
    }
}

/// `HGET key field` → Option<String>（Nil → None）。
pub async fn hget(lux: &lux::EmbeddedClient, key: &str, field: &str) -> Option<String> {
    match lux.execute_value("HGET", &[key, field]).await {
        Ok(v) if !matches!(v, lux::EmbeddedValue::Nil) => Some(str_from_value(&v)),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 共享 lux 值转换：两个 helper 仅空串处理不同，锁住各自语义防漂移。
    #[test]
    fn embedded_to_string_variants_preserve_empty_semantics() {
        let bulk = |b: &'static [u8]| lux::EmbeddedValue::Bulk(bytes::Bytes::from_static(b));
        let simple = |s: &str| lux::EmbeddedValue::Simple(s.to_string());

        assert_eq!(embedded_to_string(bulk(b"abc")).as_deref(), Some("abc"));
        assert_eq!(embedded_to_string(simple("x")).as_deref(), Some("x"));
        assert_eq!(embedded_to_string(bulk(b"")), None);
        assert_eq!(embedded_to_string(simple("")), None);
        assert_eq!(embedded_to_string(lux::EmbeddedValue::Nil), None);
        assert_eq!(embedded_to_string(lux::EmbeddedValue::Int(7)), None);

        assert_eq!(
            embedded_to_string_allow_empty(bulk(b"abc")).as_deref(),
            Some("abc")
        );
        assert_eq!(
            embedded_to_string_allow_empty(simple("x")).as_deref(),
            Some("x")
        );
        assert_eq!(
            embedded_to_string_allow_empty(bulk(b"")).as_deref(),
            Some("")
        );
        assert_eq!(
            embedded_to_string_allow_empty(simple("")).as_deref(),
            Some("")
        );
        assert_eq!(
            embedded_to_string_allow_empty(lux::EmbeddedValue::Nil),
            None
        );
        assert_eq!(
            embedded_to_string_allow_empty(lux::EmbeddedValue::Int(7)),
            None
        );
    }

    /// lux 827d1dd 起要求 state 目录 owner-only；helper 必须建出 0o700 根目录。
    /// 子目录（`shard_*/journal/storage`）由 lux 本地补丁
    /// `create_dir_all_private` 以 0o700 创建（见 Cargo.toml 注释），本测不重复断言。
    #[test]
    fn prepare_lux_data_dir_is_owner_only() {
        let dir =
            std::env::temp_dir().join(format!("rsiot-prepare-lux-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        prepare_lux_data_dir(&dir).expect("prepare");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o022,
                0,
                "state dir must not be group/other writable"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 照 routes_sys.rs 测试惯例：用 toml 构造配置（避免 field_reassign_with_default lint）。
    fn cfg_with(lux_toml: &str) -> crate::config::AppConfig {
        toml::from_str(lux_toml).expect("parse")
    }

    /// D-LUX-1：loopback 三形态（大小写不敏感）无密码放行。
    #[test]
    fn validate_lux_bind_loopback_forms_ok_without_password() {
        for host in ["127.0.0.1", "::1", "localhost", "LOCALHOST", "LocalHost"] {
            assert!(
                validate_lux_bind(host, "").is_ok(),
                "loopback 形态 {host} 无密码应放行"
            );
        }
    }

    /// D-LUX-1：非 loopback 无密码 → 拒绝，错误信息含两条出路（设密码/回 loopback）。
    #[test]
    fn validate_lux_bind_non_loopback_without_password_rejected() {
        for host in ["0.0.0.0", "192.168.1.10"] {
            let err = validate_lux_bind(host, "").unwrap_err();
            let msg = err.to_lowercase();
            assert!(msg.contains("password"), "错误信息须指引设置密码：{err}");
            assert!(
                msg.contains("loopback"),
                "错误信息须指引改回 loopback：{err}"
            );
        }
    }

    /// D-LUX-1：非 loopback 带密码 → 放行；loopback 带密码（显式加固）同样放行。
    #[test]
    fn validate_lux_bind_with_password_ok() {
        assert!(validate_lux_bind("0.0.0.0", "s3cret").is_ok());
        assert!(validate_lux_bind("127.0.0.1", "s3cret").is_ok());
    }

    /// D-LUX-1：非 loopback + password → 产出 ServerConfig 强制认证且密码传入。
    #[test]
    fn build_lux_config_non_loopback_requires_auth() {
        let cfg = cfg_with(
            r#"[lux]
bind_host = "0.0.0.0"
password = "s3cret""#,
        );
        let sc = build_lux_config(&cfg);
        assert!(sc.require_auth, "非 loopback 绑定必须强制认证");
        assert_eq!(sc.password, "s3cret");
    }

    /// loopback 维持现状：require_auth=false、无密码（单机信任模型）。
    #[test]
    fn build_lux_config_loopback_keeps_no_auth() {
        let sc = build_lux_config(&cfg_with(""));
        assert!(!sc.require_auth);
        assert_eq!(sc.password, "");
    }

    /// lux 0.37.1 起 `DurabilityConfig::default()` 变为 AlwaysSync（上游 0f78b22）：
    /// 每次 mutation 都要在全局 journal 锁内 fsync。配置库必须显式选 EverySecond
    /// （WAL 先写 + 250ms 后台 fsync），不能依赖 lux 的库默认值；250ms 在吞吐
    /// 不变下降低周期 fsync 的尾延迟（rtdata 已拆到独立 Memory+Ephemeral runtime）。
    #[test]
    fn build_lux_config_uses_every_second_durability() {
        let sc = build_lux_config(&cfg_with(""));
        assert_eq!(sc.durability.policy, lux::DurabilityPolicy::EverySecond);
        assert_eq!(sc.durability.sync_interval, Duration::from_millis(250));
    }

    /// rtdata 独立 runtime 必须是 Memory + Ephemeral 且零监听/零落盘面。
    #[test]
    fn build_rtdata_lux_config_is_ephemeral_memory_without_listeners() {
        let cfg = cfg_with("");
        let sc = build_rtdata_lux_config(&cfg);
        assert_eq!(sc.storage.mode, StorageMode::Memory);
        assert_eq!(sc.durability.policy, lux::DurabilityPolicy::Ephemeral);
        assert!(!sc.enable_resp, "rtdata runtime 不得暴露 RESP");
        assert_eq!(sc.http_port, 0, "rtdata runtime 不得暴露 HTTP");
        assert!(sc.save_interval.is_zero(), "不得启用周期快照");
        assert!(!sc.auth.enabled, "进程内 rtdata runtime 不启用 lux auth");
        assert_eq!(sc.encryption.state_path.as_deref(), Some(""));
        assert_eq!(sc.encryption.seal_path.as_deref(), Some(""));
        assert!(!sc.encryption.auto_init, "不得自动写加密状态文件");
        assert!(
            sc.data_dir.ends_with("/.rtdata-memory"),
            "rtdata 使用独立占位目录: {}",
            sc.data_dir
        );
    }

    /// P1-1：rtdata 内存 runtime 必须有显式内存上限，且超限时拒绝写入而非 OOM。
    #[test]
    fn build_rtdata_lux_config_sets_memory_budget() {
        let sc = build_rtdata_lux_config(&cfg_with(""));
        assert_eq!(
            sc.eviction.max_memory,
            crate::config::DEFAULT_RTDATA_MAX_MEMORY_MB * 1024 * 1024,
            "默认预算应为 512 MiB"
        );
        assert!(
            sc.eviction.max_memory > 0,
            "rtdata runtime 必须配置 max_memory，实际为 0（无上限）"
        );
        assert_eq!(
            sc.eviction.policy,
            lux::EvictionPolicy::NoEviction,
            "最新值缓存超限必须拒绝写入，不能静默淘汰设备值"
        );
    }

    /// P1-1：显式配置的 MiB 预算必须正确换算为 lux max_memory 字节。
    #[test]
    fn build_rtdata_lux_config_uses_configured_memory_budget() {
        let sc = build_rtdata_lux_config(&cfg_with("[rtdata]\nmax_memory_mb = 64\n"));
        assert_eq!(sc.eviction.max_memory, 64 * 1024 * 1024);
        assert_eq!(sc.eviction.policy, lux::EvictionPolicy::NoEviction);
    }

    /// RESP 命令级错误提取：`-ERR`/`-OOM` → Some(消息)，`+OK`/`:N` → None。
    #[test]
    fn resp_error_extracts_command_level_errors() {
        assert_eq!(
            resp_error(b"-ERR wrong number of arguments\r\n").as_deref(),
            Some("ERR wrong number of arguments")
        );
        assert_eq!(
            resp_error(b"-OOM command not allowed when used memory > '1048576'\r\n").as_deref(),
            Some("OOM command not allowed when used memory > '1048576'")
        );
        assert_eq!(resp_error(b"+OK\r\n"), None);
        assert_eq!(resp_error(b":3\r\n"), None);
        assert_eq!(resp_error(b""), None);
    }

    /// 非 loopback 无密码直接走 build_lux_config → panic（启动期兜底；
    /// 主启动路径 run_app 以 Err 提前拦截，此处兜住绕过 run_app 的调用方）。
    #[test]
    #[should_panic(expected = "lux RESP bind")]
    fn build_lux_config_non_loopback_without_password_panics() {
        let cfg = cfg_with(
            r#"[lux]
bind_host = "0.0.0.0""#,
        );
        let _ = build_lux_config(&cfg);
    }
}
