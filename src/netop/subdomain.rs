//! 子域名 / 隧道名派生（RPX R1.2，ADR D4 / C-6）。
//!
//! server 泛域名规则 `<mappingName>-<clientId>.<domain>`（`gateway.hyphen_routing: true`）：
//! rs-iot 只负责生成**规范化前缀**并校验字符集（DNS label 合法），完整域名以 server
//! 返回的 tunnel `domain` 为权威源（rs-iot 不猜 `<domain>`）。前缀同时作为隧道名。

/// 规范化前缀 `<mapping>-<clientId>`（小写；每段 `[a-z0-9-]`，不得以 `-` 开头/结尾，
/// 整体 ≤ 63 字符 = DNS label 上限）。
pub(crate) fn host_prefix(mapping: &str, client_id: &str) -> Result<String, String> {
    let part = |name: &str, value: &str| -> Result<String, String> {
        let v = value.trim().to_ascii_lowercase();
        if v.is_empty() {
            return Err(format!("{name} 为空"));
        }
        if !v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(format!("{name}={value:?} 非法：仅允许 [A-Za-z0-9-]"));
        }
        if v.starts_with('-') || v.ends_with('-') {
            return Err(format!("{name}={value:?} 非法：不得以 - 开头/结尾"));
        }
        Ok(v)
    };
    let prefix = format!(
        "{}-{}",
        part("mapping_name", mapping)?,
        part("client_id", client_id)?
    );
    if prefix.len() > 63 {
        return Err(format!("子域名前缀过长（{} > 63）：{prefix}", prefix.len()));
    }
    Ok(prefix)
}
