//! lux Hash `groups` + 全局 `accesskey` 的类型化访问层（P2 收尾，2026-12-19 审查）。
//!
//! 此前 `routes_group.rs` 直接拼 `HGET`/`HSET`/`SET`，组成员的「读-改-写」
//! （去重加入/移除）也在 handler 侧。本模块收拢：
//!
//! - [`list`] / [`members`] / [`set_members`]：组表原始与类型化读写；
//! - [`add_member`] / [`remove_member`]：RMW 语义（去重加入 / 移除）；读失败或
//!   坏 JSON 按空表处理（与既有 api 行为一致，RMW 容错口径不变）；
//! - [`set_accesskey`]：全局访问密钥（string，非 Hash field）。
//!
//! `identity::bootstrap` 仍直接写 `groups`（首启幂等建 AdminG/UserG）。

use crate::error::RsIotError;
use lux::EmbeddedClient;

/// lux Hash key：用户组。
const GROUPS: &str = "groups";
/// lux string key：全局访问密钥。
const ACCESSKEY: &str = "accesskey";

/// `HGETALL groups` → JSON 对象（value 尝试解析为 JSON，失败保留原始字符串）。
pub async fn list(c: &EmbeddedClient) -> serde_json::Value {
    crate::db::hgetall(c, GROUPS).await
}

/// 读组成员；缺席/读失败/坏 JSON → 空表（与既有 api 行为一致）。
pub async fn members(c: &EmbeddedClient, group_id: &str) -> Vec<String> {
    crate::db::hget(c, GROUPS, group_id)
        .await
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// `HSET groups <group_id> <JSON 数组>`。
pub async fn set_members(
    c: &EmbeddedClient,
    group_id: &str,
    members: &[String],
) -> Result<(), RsIotError> {
    let raw = serde_json::to_string(members)?;
    crate::db::execute_write(c, "HSET", &[GROUPS, group_id, &raw]).await
}

/// 加入组成员（已存在则 no-op，但仍回写——与既有 api 行为一致）。
pub async fn add_member(
    c: &EmbeddedClient,
    group_id: &str,
    user_id: &str,
) -> Result<(), RsIotError> {
    let mut members = members(c, group_id).await;
    if !members.iter().any(|m| m == user_id) {
        members.push(user_id.to_string());
    }
    set_members(c, group_id, &members).await
}

/// 移除组成员（不存在则 no-op 回写）。
pub async fn remove_member(
    c: &EmbeddedClient,
    group_id: &str,
    user_id: &str,
) -> Result<(), RsIotError> {
    let mut members = members(c, group_id).await;
    members.retain(|m| m != user_id);
    set_members(c, group_id, &members).await
}

/// `SET accesskey <key>`。
pub async fn set_accesskey(c: &EmbeddedClient, key: &str) -> Result<(), RsIotError> {
    crate::db::execute_write(c, "SET", &[ACCESSKEY, key]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 唯一临时 data_dir（照 instances::tests 模式；handle forget 保活）。
    async fn test_client(tag: &str) -> EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("groups-{tag}-{}", std::process::id()))
                    .to_str()
                    .unwrap()
                    .to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("lux");
        let client = handle.client();
        std::mem::forget(handle);
        client
    }

    #[tokio::test]
    async fn member_roundtrip_add_dedupes_and_remove() {
        let c = test_client("members").await;
        assert!(members(&c, "g1").await.is_empty());

        set_members(&c, "g1", &["u1".to_string(), "u2".to_string()])
            .await
            .unwrap();
        assert_eq!(members(&c, "g1").await, vec!["u1", "u2"]);

        // 重复加入 no-op，但仍回写（既有行为：HSET 幂等）。
        add_member(&c, "g1", "u1").await.unwrap();
        assert_eq!(members(&c, "g1").await, vec!["u1", "u2"], "不得重复");

        remove_member(&c, "g1", "u1").await.unwrap();
        assert_eq!(members(&c, "g1").await, vec!["u2"]);

        // 移除不存在的成员：no-op 回写，不报错。
        remove_member(&c, "g1", "u9").await.unwrap();
        assert_eq!(members(&c, "g1").await, vec!["u2"]);

        let all = list(&c).await;
        assert_eq!(all["g1"], serde_json::json!(["u2"]));
    }

    #[tokio::test]
    async fn accesskey_roundtrip() {
        let c = test_client("accesskey").await;
        set_accesskey(&c, "k-123").await.unwrap();
        let v = c.execute_value("GET", &[ACCESSKEY]).await.unwrap();
        assert_eq!(crate::db::str_from_value(&v), "k-123");
    }
}
