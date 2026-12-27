//! `lua-http` 构建下的受管 mole client 子进程实现（由 `managed.rs` 门控引入）。

use super::super::{config, effective_client_id, subdomain, LOG_TARGET};
use crate::config::NetworkingConfig;
use crate::db::secrets;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// 子进程单行日志上限（字节，字符边界向下取整）。
const MAX_LOG_LINE: usize = 4096;

/// 受管进程状态（序列化给集成探测/面板；绝不含凭据）。
#[derive(Debug, Clone, serde::Serialize, Default)]
pub struct ManagedStatus {
    /// 监督任务是否在运行（含崩溃后的退避期）。
    pub supervising: bool,
    /// 子进程当前是否存活。
    pub running: bool,
    /// 当前子进程 PID。
    pub pid: Option<u32>,
    /// 本次监督周期内的重启次数。
    pub restarts: u32,
    /// 上一次退出原因（exit code / signal / wait error）。
    pub last_exit: Option<String>,
    /// 最近一次启动/运行错误（不含凭据）。
    pub last_error: Option<String>,
    /// 当前子进程启动时间（Unix 毫秒）。
    pub started_at_ms: Option<u64>,
    /// 受管节点 ID。
    pub node_id: Option<String>,
    /// 受管可执行文件。
    pub binary: Option<String>,
}

/// 受管进程错误：配置/前置拒绝 vs 本机 I/O 失败。
#[derive(Debug)]
pub(crate) enum ManagedError {
    /// 缺配置 / 缺令牌 / 找不到二进制等可行动错误。
    Rejected(String),
    /// 文件、进程或任务级失败。
    Internal(String),
}

impl std::fmt::Display for ManagedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(message) | Self::Internal(message) => f.write_str(message),
        }
    }
}

#[derive(Default)]
struct ManagerState {
    active: Option<ActiveSupervision>,
    last: Option<ManagedStatus>,
}

struct ActiveSupervision {
    fingerprint: String,
    config_path: PathBuf,
    cancel: CancellationToken,
    handle: JoinHandle<()>,
    snapshot: Arc<StdMutex<ManagedStatus>>,
}

/// 进程级监督单例（登记见 `docs/architecture.md` §四；测试以 `shutdown_all` 复位运行态）。
static MANAGER: OnceLock<Mutex<ManagerState>> = OnceLock::new();

fn manager() -> &'static Mutex<ManagerState> {
    MANAGER.get_or_init(|| Mutex::new(ManagerState::default()))
}

/// 串行化 ensure/restart/stop 的操作锁：`manager()` 只保护状态读写、**绝不跨 await
/// 持有**（此前 `stop_active` 最长 5s 的等待就在 manager 锁内，期间 status 轮询全被
/// 阻塞）；耗时操作在 op 锁内、manager 锁外完成。
static OP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn op_lock() -> &'static Mutex<()> {
    OP_LOCK.get_or_init(|| Mutex::new(()))
}

struct PreparedClient {
    config_path: PathBuf,
    config_json: Vec<u8>,
    fingerprint: String,
    binary: String,
    node_id: String,
    node_token: String,
}

/// 当前受管进程状态（未启动过返回 None）。
pub(crate) async fn status() -> Option<ManagedStatus> {
    status_for(true).await
}

/// 受管进程状态快照：有监督任务在跑时总是返回实时状态；`include_last` 为真时，
/// 任务已停止也返回最近一次状态（供 managed 模式展示退出原因 / 退避错误）；
/// 否则返回 None（delegated / disabled 不展示陈旧状态）。
pub(crate) async fn status_for(include_last: bool) -> Option<ManagedStatus> {
    let mgr = manager().lock().await;
    match &mgr.active {
        Some(active) => {
            let mut status = snapshot_clone(&active.snapshot);
            if active.handle.is_finished() {
                status.supervising = false;
                status.running = false;
                status.pid = None;
            }
            Some(status)
        }
        None if include_last => mgr.last.clone(),
        None => None,
    }
}

/// 是否有 rs-iot 自己的监督任务在跑。
pub(crate) async fn is_supervising() -> bool {
    manager()
        .lock()
        .await
        .active
        .as_ref()
        .is_some_and(|active| !active.handle.is_finished())
}

/// 确保受管 client 运行：配置未变且监督中则复用；配置变化则重启；未启动则拉起。
pub(crate) async fn ensure_running(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    data_dir: &Path,
    hwid: &str,
) -> Result<ManagedStatus, ManagedError> {
    let _operation = op_lock().lock().await;
    ensure_running_inner(cfg, lux, data_dir, hwid).await
}

/// [`ensure_running`] 的实现（调用方须已持 op 锁）。manager 锁只在同步段持有。
async fn ensure_running_inner(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    data_dir: &Path,
    hwid: &str,
) -> Result<ManagedStatus, ManagedError> {
    let prepared = prepare(cfg, lux, data_dir, hwid).await?;
    // 快路径：同指纹且监督任务存活 → 复用（锁内只读）。
    let reusable = {
        let mgr = manager().lock().await;
        mgr.active.as_ref().is_some_and(|active| {
            !active.handle.is_finished() && active.fingerprint == prepared.fingerprint
        })
    };
    if reusable {
        let mgr = manager().lock().await;
        if let Some(active) = &mgr.active {
            return Ok(snapshot_clone(&active.snapshot));
        }
    }
    // 取出旧监督（锁内 take），锁外停止——不阻塞 status 轮询。
    let previous = { manager().lock().await.active.take() };
    if let Some(active) = previous {
        let status = if active.handle.is_finished() {
            // 监督任务已异常结束（如 panic）：不阻塞等待，按已停止收尾后重新拉起。
            let mut status = snapshot_clone(&active.snapshot);
            status.supervising = false;
            status.running = false;
            status.pid = None;
            let _ = std::fs::remove_file(&active.config_path);
            status
        } else {
            stop_active(active).await
        };
        manager().lock().await.last = Some(status);
    }
    write_private_file(&prepared.config_path, &prepared.config_json)
        .map_err(ManagedError::Internal)?;
    let (child, logs) = match spawn_child(
        &prepared.binary,
        &prepared.config_path,
        &prepared.node_token,
    ) {
        Ok(v) => v,
        Err(error) => {
            let _ = std::fs::remove_file(&prepared.config_path);
            return Err(error);
        }
    };
    let snapshot = Arc::new(StdMutex::new(ManagedStatus {
        supervising: true,
        running: true,
        pid: child.id(),
        restarts: 0,
        last_exit: None,
        last_error: None,
        started_at_ms: now_ms(),
        node_id: Some(prepared.node_id.clone()),
        binary: Some(prepared.binary.clone()),
    }));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(supervise(
        child,
        logs,
        prepared.binary.clone(),
        prepared.config_path.clone(),
        prepared.node_token.clone(),
        snapshot.clone(),
        cancel.clone(),
    ));
    let status = snapshot_clone(&snapshot);
    {
        let mut mgr = manager().lock().await;
        mgr.active = Some(ActiveSupervision {
            fingerprint: prepared.fingerprint,
            config_path: prepared.config_path.clone(),
            cancel,
            handle,
            snapshot: snapshot.clone(),
        });
        mgr.last = Some(status.clone());
    }
    Ok(status)
}

/// 重启受管 client（仅接受 rs-iot 自己监督的进程；外部 client 由调用方先行拒绝）。
pub(crate) async fn restart(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    data_dir: &Path,
    hwid: &str,
) -> Result<ManagedStatus, ManagedError> {
    let _operation = op_lock().lock().await;
    let _ = stop_if_owned_locked().await;
    ensure_running_inner(cfg, lux, data_dir, hwid).await
}

/// 停止 rs-iot 自己监督的子进程；返回是否确有受管进程被停止。
pub(crate) async fn stop_if_owned() -> bool {
    let _operation = op_lock().lock().await;
    stop_if_owned_locked().await
}

/// [`stop_if_owned`] 的实现（调用方须已持 op 锁）。
async fn stop_if_owned_locked() -> bool {
    let active = { manager().lock().await.active.take() };
    let Some(active) = active else {
        return false;
    };
    let status = stop_active(active).await;
    manager().lock().await.last = Some(status);
    true
}

/// 进程退出收尾（幂等）。
pub(crate) async fn shutdown_all() {
    let _ = stop_if_owned().await;
}

async fn stop_active(active: ActiveSupervision) -> ManagedStatus {
    let ActiveSupervision {
        cancel,
        config_path,
        mut handle,
        snapshot,
        ..
    } = active;
    cancel.cancel();
    if tokio::time::timeout(Duration::from_secs(5), &mut handle)
        .await
        .is_err()
    {
        handle.abort();
        let _ = handle.await;
    }
    // 正常路径由 supervise 收尾时删除；超时 abort / 异常退出路径在这里兜底清除
    // （配置文件含节点令牌，权限 0600，但不应在停止后继续留在磁盘上）。
    let _ = std::fs::remove_file(&config_path);
    update_snapshot(&snapshot, |s| {
        s.supervising = false;
        s.running = false;
        s.pid = None;
    });
    snapshot_clone(&snapshot)
}

async fn prepare(
    cfg: &NetworkingConfig,
    lux: &lux::EmbeddedClient,
    data_dir: &Path,
    hwid: &str,
) -> Result<PreparedClient, ManagedError> {
    let node_id = effective_client_id(cfg, hwid).ok_or_else(|| {
        ManagedError::Rejected(
            "managed 模式需要合法 client_id（mole 节点 ID：8 位小写字母数字且首字符字母）".into(),
        )
    })?;
    let node_id = subdomain::node_id(&node_id).map_err(ManagedError::Rejected)?;
    let node_token = secrets::resolve_ref(cfg.node_token.as_deref(), lux)
        .await
        .map_err(ManagedError::Rejected)?
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| {
            ManagedError::Rejected(
                "managed 模式缺少 node_token（mole client 节点接入令牌，经 PUT config 写入 secrets）"
                    .into(),
            )
        })?;
    let endpoint = config::client_endpoint(cfg).map_err(ManagedError::Rejected)?;
    let http_port = config::builtin_http_addr(&cfg.client_rest).map_err(ManagedError::Rejected)?;
    let binary = cfg
        .client_binary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(default_binary);
    let client_cfg = serde_json::json!({
        "server_addr": endpoint.addr,
        "token": node_token,
        "node_id": node_id,
        "node_name": format!("rs-iot-{node_id}"),
        "transport": endpoint.transport,
        "tls": endpoint.tls,
        "enc": "on",
        "http_port": http_port,
        "tunnels": [],
    });
    let config_json = serde_json::to_vec(&client_cfg)
        .map_err(|e| ManagedError::Internal(format!("序列化 mole client 配置失败：{e}")))?;
    let fingerprint = client_fingerprint(&binary, &config_json);
    Ok(PreparedClient {
        config_path: data_dir.join("netop").join("moleagent-client.json"),
        config_json,
        fingerprint,
        binary,
        node_id,
        node_token,
    })
}

fn default_binary() -> String {
    if cfg!(windows) {
        "moleagent-client.exe".into()
    } else {
        "moleagent-client".into()
    }
}

fn spawn_child(
    binary: &str,
    config_path: &Path,
    token: &str,
) -> Result<(Child, Vec<JoinHandle<()>>), ManagedError> {
    let mut cmd = Command::new(binary);
    cmd.arg("-config")
        .arg(config_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // 独立进程组：client_binary 可能是会再派生子进程的包装脚本，只杀直接子进程会
    // 留下孤儿（内置 REST 端口被占、下次拉起 bind 失败）。停机时整组回收。
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ManagedError::Rejected(format!(
                "未找到受管 mole client 可执行文件 {binary:?}（请安装或配置 client_binary）"
            ))
        } else {
            ManagedError::Internal(format!("启动受管 mole client {binary:?} 失败：{e}"))
        }
    })?;
    let mut logs = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        logs.push(spawn_log_reader(stdout, "stdout", token.to_string()));
    }
    if let Some(stderr) = child.stderr.take() {
        logs.push(spawn_log_reader(stderr, "stderr", token.to_string()));
    }
    Ok((child, logs))
}

/// 杀掉受管进程及其整个进程组（包装脚本派生的孙进程一并回收）。
async fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // 负 pid = 进程组；忽略 ESRCH（进程已退出）。
        unsafe {
            kill_group(pid as i32);
        }
    }
    let _ = child.kill().await;
}

#[cfg(unix)]
unsafe fn kill_group(pgid: i32) {
    // 直接复用 libc 的 kill，避免为一行系统调用新增依赖。
    extern "C" {
        fn kill(pgid: i32, sig: i32) -> i32;
    }
    kill(-pgid, 9);
}

fn spawn_log_reader<R>(reader: R, stream: &'static str, token: String) -> JoinHandle<()>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    let line = sanitize_log_line(line, &token);
                    tracing::info!(target: LOG_TARGET, "[managed:{stream}] {line}");
                }
                Ok(None) => break,
                Err(e) => {
                    tracing::debug!(target: LOG_TARGET, "[managed:{stream}] 读取子进程输出失败: {e}");
                    break;
                }
            }
        }
    })
}

/// 子进程日志行脱敏 + 截断（纯函数，便于单测）。
///
/// **先脱敏再截断**：反序会在截断边界残留半截 token；截断按 UTF-8 字符边界
/// 向下取整（`String::truncate` 要求边界，否则 panic）。
fn sanitize_log_line(mut line: String, token: &str) -> String {
    if !token.is_empty() {
        line = line.replace(token, "***");
    }
    if line.len() > MAX_LOG_LINE {
        let mut end = MAX_LOG_LINE;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
        line.push('…');
    }
    line
}

async fn supervise(
    first_child: Child,
    mut logs: Vec<JoinHandle<()>>,
    binary: String,
    config_path: PathBuf,
    token: String,
    snapshot: Arc<StdMutex<ManagedStatus>>,
    cancel: CancellationToken,
) {
    let mut next_child = Some(first_child);
    let mut backoff = Duration::from_secs(1);
    loop {
        if cancel.is_cancelled() {
            if let Some(mut child) = next_child.take() {
                kill_tree(&mut child).await;
            }
            break;
        }
        let mut child = match next_child.take() {
            Some(child) => child,
            None => {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(backoff) => {}
                }
                if cancel.is_cancelled() {
                    break;
                }
                backoff = next_backoff(backoff);
                match spawn_child(&binary, &config_path, &token) {
                    Ok((child, new_logs)) => {
                        logs = new_logs;
                        let pid = child.id();
                        update_snapshot(&snapshot, |s| {
                            s.supervising = true;
                            s.running = true;
                            s.pid = pid;
                            s.restarts = s.restarts.saturating_add(1);
                            s.started_at_ms = now_ms();
                            s.last_error = None;
                        });
                        child
                    }
                    Err(error) => {
                        update_snapshot(&snapshot, |s| {
                            s.supervising = true;
                            s.running = false;
                            s.pid = None;
                            s.last_error = Some(error.to_string());
                        });
                        continue;
                    }
                }
            }
        };
        let pid = child.id();
        update_snapshot(&snapshot, |s| {
            s.supervising = true;
            s.running = true;
            s.pid = pid;
        });
        let started = Instant::now();
        let wait = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                kill_tree(&mut child).await;
                break;
            }
            res = child.wait() => res,
        };
        finish_log_readers(std::mem::take(&mut logs)).await;
        let desc = describe_exit(wait);
        update_snapshot(&snapshot, |s| {
            s.running = false;
            s.pid = None;
            s.last_exit = Some(desc);
        });
        if cancel.is_cancelled() {
            break;
        }
        reset_backoff_if_stable(&mut backoff, started.elapsed());
    }
    for handle in logs.drain(..) {
        handle.abort();
    }
    let _ = std::fs::remove_file(&config_path);
    update_snapshot(&snapshot, |s| {
        s.supervising = false;
        s.running = false;
        s.pid = None;
    });
}

/// 子进程自然退出后给日志读取任务一个收尾窗口（尽量保留崩溃前的最后几行）；
/// 超时则中止，防止孙进程继承管道导致读取任务泄漏。
async fn finish_log_readers(handles: Vec<JoinHandle<()>>) {
    for mut handle in handles {
        if tokio::time::timeout(Duration::from_millis(500), &mut handle)
            .await
            .is_err()
        {
            handle.abort();
        }
    }
}

fn describe_exit(result: Result<std::process::ExitStatus, std::io::Error>) -> String {
    match result {
        Ok(status) => {
            if let Some(code) = status.code() {
                return format!("exit code {code}");
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(signal) = status.signal() {
                    return format!("signal {signal}");
                }
            }
            "terminated".into()
        }
        Err(e) => format!("wait error: {e}"),
    }
}

fn snapshot_clone(snapshot: &Arc<StdMutex<ManagedStatus>>) -> ManagedStatus {
    snapshot.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn update_snapshot(snapshot: &Arc<StdMutex<ManagedStatus>>, f: impl FnOnce(&mut ManagedStatus)) {
    let mut guard = snapshot.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard);
}

fn now_ms() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

fn hash_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// 受管配置指纹：可执行文件路径 + client JSON 内容（仅改 `client_binary`
/// 也必须触发重启换进程）。
fn client_fingerprint(binary: &str, config_json: &[u8]) -> String {
    let mut input = Vec::with_capacity(binary.len() + 1 + config_json.len());
    input.extend_from_slice(binary.as_bytes());
    input.push(0);
    input.extend_from_slice(config_json);
    hash_hex(&input)
}

/// 崩溃重试退避翻倍（1s → 2s → … → 30s 上限）。
fn next_backoff(current: Duration) -> Duration {
    (current * 2).min(Duration::from_secs(30))
}

/// 子进程稳定运行 ≥30s 才把退避重置回 1s（否则崩溃循环的退避会被「启动成功」
/// 反复清零而永远停在 2s）。
fn reset_backoff_if_stable(backoff: &mut Duration, ran_for: Duration) {
    if ran_for >= Duration::from_secs(30) {
        *backoff = Duration::from_secs(1);
    }
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("创建受管配置目录 {} 失败：{e}", dir.display()))?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("创建受管配置目录 {} 失败：{e}", dir.display()))?;
    }
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("写受管配置 {} 失败：{e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("收紧受管配置权限失败：{e}"))?;
    }
    use std::io::Write;
    file.write_all(bytes)
        .map_err(|e| format!("写受管配置 {} 失败：{e}", path.display()))?;
    file.sync_all()
        .map_err(|e| format!("同步受管配置 {} 失败：{e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_redacts_before_truncating_and_respects_utf8_boundary() {
        // token 跨 4096 截断边界：先脱敏再截断，输出不得残留半截 token。
        let token = "SECRET-TOKEN-1234567890";
        let mut line = "x".repeat(MAX_LOG_LINE);
        line.push_str(token);
        let out = sanitize_log_line(line, token);
        assert!(!out.contains("SECRET-TOKEN"), "token 残留：{out}");
        assert!(out.ends_with('…'), "脱敏后仍超长应截断并加省略号");
        assert!(out.len() <= MAX_LOG_LINE + '…'.len_utf8());

        // 多字节字符跨边界：不 panic，且仍是合法 UTF-8。
        let line = "汉".repeat(MAX_LOG_LINE);
        let out = sanitize_log_line(line, "");
        assert!(out.ends_with('…'));
        assert!(out.len() <= MAX_LOG_LINE + '…'.len_utf8());
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
    }

    #[test]
    fn sanitize_keeps_short_lines_and_redacts_all_occurrences() {
        let out = sanitize_log_line("token=abc token=abc".into(), "abc");
        assert_eq!(out, "token=*** token=***");
        assert_eq!(sanitize_log_line("plain".into(), ""), "plain");
    }

    #[test]
    fn fingerprint_changes_with_binary_or_config() {
        let base = client_fingerprint("moleagent-client", br#"{"node_id":"node0001"}"#);
        assert_eq!(base.len(), 64, "SHA-256 十六进制");
        assert!(base.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            base,
            client_fingerprint("moleagent-client", br#"{"node_id":"node0001"}"#),
            "同输入指纹稳定"
        );
        assert_ne!(
            base,
            client_fingerprint("other-client", br#"{"node_id":"node0001"}"#),
            "仅改 client_binary 必须换指纹"
        );
        assert_ne!(
            base,
            client_fingerprint("moleagent-client", br#"{"node_id":"node0002"}"#),
            "配置变化必须换指纹"
        );
    }

    #[test]
    fn backoff_doubles_and_resets_only_when_stable() {
        let mut delay = Duration::from_secs(1);
        for want in [2, 4, 8, 16, 30, 30] {
            delay = next_backoff(delay);
            assert_eq!(delay, Duration::from_secs(want));
        }
        // 未满 30s：不重置（崩溃循环保持 30s 上限）。
        reset_backoff_if_stable(&mut delay, Duration::from_secs(29));
        assert_eq!(delay, Duration::from_secs(30));
        // 稳定运行 ≥30s：重置回 1s。
        reset_backoff_if_stable(&mut delay, Duration::from_secs(30));
        assert_eq!(delay, Duration::from_secs(1));
    }

    #[cfg(unix)]
    #[test]
    fn write_private_file_sets_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "rsiot-managed-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let path = dir.join("client.json");
        write_private_file(&path, br#"{"token":"x"}"#).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "受管 client 配置必须 0600");
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "配置目录必须 0700");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
