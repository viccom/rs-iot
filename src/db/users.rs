//! lux Hash `users` / `passwords` 的类型化访问层（P2 收尾，2026-12-19 审查）。
//!
//! 此前 `routes_user.rs` 是 api 层裸 RESP 写入的最后两张核心表之一（`instances`
//! 已于 P2-2 收拢到 [`crate::db::instances`]）：用户对象与 bcrypt 口令散列直接拼
//! `HSET`/`HDEL` 命令。本模块收拢表名与读写语义：
//!
//! - [`list`] / [`get`]：用户对象（value 是任意 JSON，保持 api 原有「解析失败保留
//!   原始字符串」口径，故 `list` 直接复用 [`crate::db::hgetall`]）；
//! - [`set_raw`] / [`delete`]：用户对象写入/删除（`set_raw` 不做校验——REST 入口
//!   已序列化，保持原有「序列化失败」与「落库失败」分离的 5xx 语义）；
//! - [`get_password`] / [`set_password`] / [`delete_password`]：口令散列（bcrypt
//!   计算留在 api 层——那是认证域逻辑，不是存储职责）。
//!
//! `identity::bootstrap` 仍直接写同两表（首启幂等建 admin），本模块不接管启动引导。

use crate::error::RsIotError;
use lux::EmbeddedClient;

/// lux Hash key：用户对象。
const USERS: &str = "users";
/// lux Hash key：口令 bcrypt 散列。
const PASSWORDS: &str = "passwords";

/// `HGETALL users` → JSON 对象（value 尝试解析为 JSON，失败保留原始字符串）。
pub async fn list(c: &EmbeddedClient) -> serde_json::Value {
    crate::db::hgetall(c, USERS).await
}

/// `HGET users <user_id>` → 原始 JSON 文本；缺席/空 → `None`。
pub async fn get(c: &EmbeddedClient, user_id: &str) -> Option<String> {
    crate::db::hget(c, USERS, user_id).await
}

/// `HSET users <user_id> <raw>`（raw 须为合法 JSON 文本——序列化由调用方负责）。
pub async fn set_raw(c: &EmbeddedClient, user_id: &str, raw: &str) -> Result<(), RsIotError> {
    crate::db::execute_write(c, "HSET", &[USERS, user_id, raw]).await
}

/// `HDEL users <user_id>`（口令记录由调用方另调 [`delete_password`]，保持两表
/// 分别报错——半删状态可重试，delete 幂等）。
pub async fn delete(c: &EmbeddedClient, user_id: &str) -> Result<(), RsIotError> {
    crate::db::execute_write(c, "HDEL", &[USERS, user_id]).await
}

/// `HGET passwords <user_id>` → bcrypt 散列；缺席 → `None`。
pub async fn get_password(c: &EmbeddedClient, user_id: &str) -> Option<String> {
    crate::db::hget(c, PASSWORDS, user_id).await
}

/// `HSET passwords <user_id> <hash>`（hash 由调用方 bcrypt 计算后传入）。
pub async fn set_password(c: &EmbeddedClient, user_id: &str, hash: &str) -> Result<(), RsIotError> {
    crate::db::execute_write(c, "HSET", &[PASSWORDS, user_id, hash]).await
}

/// `HDEL passwords <user_id>`。
pub async fn delete_password(c: &EmbeddedClient, user_id: &str) -> Result<(), RsIotError> {
    crate::db::execute_write(c, "HDEL", &[PASSWORDS, user_id]).await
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
                    .join(format!("users-{tag}-{}", std::process::id()))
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
    async fn user_object_roundtrip_and_list() {
        let c = test_client("object").await;
        assert!(get(&c, "u1").await.is_none());
        assert!(list(&c).await.as_object().expect("空表对象").is_empty());

        set_raw(&c, "u1", r#"{"userid":"u1","username":"甲"}"#)
            .await
            .unwrap();
        assert_eq!(
            get(&c, "u1").await.as_deref(),
            Some(r#"{"userid":"u1","username":"甲"}"#)
        );

        let all = list(&c).await;
        assert_eq!(all["u1"]["username"], "甲", "value 解析为 JSON");

        delete(&c, "u1").await.unwrap();
        assert!(get(&c, "u1").await.is_none());
    }

    #[tokio::test]
    async fn password_roundtrip_and_delete_clears_both_tables() {
        let c = test_client("password").await;
        assert!(get_password(&c, "u1").await.is_none());

        set_password(&c, "u1", "$2b$12$hash").await.unwrap();
        assert_eq!(get_password(&c, "u1").await.as_deref(), Some("$2b$12$hash"));

        set_raw(&c, "u1", r#"{"userid":"u1"}"#).await.unwrap();
        delete(&c, "u1").await.unwrap();
        delete_password(&c, "u1").await.unwrap();
        assert!(get(&c, "u1").await.is_none());
        assert!(get_password(&c, "u1").await.is_none());
    }
}
