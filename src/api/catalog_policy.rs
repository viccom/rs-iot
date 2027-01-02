//! catalog token 回退策略（H2 安全修复，2026-12-28）。
//!
//! 历史：`catalog`/`pull`/`sync` 先取请求的 `catalog_url`（无则配置），再取请求的
//! `catalog_token`（无则配置）——两者独立回退，导致**调用方覆盖 URL 却拿到配置 token**，
//! 核心会把配置 token 作为 Bearer 发往任意 URL（凭据外泄 + SSRF）。
//!
//! 规则：显式 token 优先；否则**仅当 effective URL 等于配置 URL**（去尾斜杠归一化）
//! 才允许回退配置 token；URL 被覆盖时必须显式提供 token。

/// 归一化 catalog URL（trim + 去尾斜杠；大小写保留）。
fn normalize(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// 解析应使用的 catalog token。
///
/// - `requested_token` 显式提供 → 原样使用；
/// - 否则无配置 token → `None`（匿名访问）；
/// - 否则：`requested_url` 缺省或与 `configured_url` 归一化相等 → 配置 token；
/// - 否则（URL 被覆盖）→ `Err`，调用方应 400，**绝不把配置 token 发往未知 URL**。
pub(crate) fn resolve_catalog_token(
    requested_url: Option<&str>,
    configured_url: Option<&str>,
    requested_token: Option<&str>,
    configured_token: Option<&str>,
) -> Result<Option<String>, &'static str> {
    if let Some(token) = requested_token {
        return Ok(Some(token.to_string()));
    }
    let Some(configured_token) = configured_token else {
        return Ok(None);
    };
    match requested_url {
        None => Ok(Some(configured_token.to_string())),
        Some(url) => match configured_url {
            Some(cfg) if normalize(url) == normalize(cfg) => Ok(Some(configured_token.to_string())),
            _ => Err("catalog_url 覆盖时必须显式提供 catalog_token（不得使用配置 token）"),
        },
    }
}

pub(crate) use super::catalog_url::validate_catalog_url;

#[cfg(test)]
mod tests {
    use super::resolve_catalog_token;

    #[test]
    fn explicit_token_wins() {
        assert_eq!(
            resolve_catalog_token(Some("http://a"), Some("http://cfg"), Some("t"), Some("ct"))
                .unwrap()
                .as_deref(),
            Some("t")
        );
    }

    #[test]
    fn no_url_override_uses_configured_token() {
        assert_eq!(
            resolve_catalog_token(None, Some("http://cfg"), None, Some("ct"))
                .unwrap()
                .as_deref(),
            Some("ct")
        );
    }

    #[test]
    fn same_url_uses_configured_token() {
        assert_eq!(
            resolve_catalog_token(Some("http://cfg/"), Some("http://cfg"), None, Some("ct"))
                .unwrap()
                .as_deref(),
            Some("ct")
        );
    }

    #[test]
    fn url_override_without_token_is_rejected() {
        let err = resolve_catalog_token(
            Some("http://attacker"),
            Some("http://cfg"),
            None,
            Some("ct"),
        )
        .unwrap_err();
        assert!(
            err.contains("catalog_token"),
            "message should name the fix: {err}"
        );
    }

    #[test]
    fn no_tokens_anywhere_is_anonymous() {
        assert_eq!(
            resolve_catalog_token(Some("http://a"), None, None, None).unwrap(),
            None
        );
    }

    #[test]
    fn configured_token_without_configured_url_cannot_follow_override() {
        assert!(resolve_catalog_token(Some("http://attacker"), None, None, Some("ct")).is_err());
    }

    #[test]
    fn override_with_explicit_token_is_allowed() {
        assert_eq!(
            resolve_catalog_token(
                Some("http://attacker"),
                Some("http://cfg"),
                Some("t"),
                Some("ct")
            )
            .unwrap()
            .as_deref(),
            Some("t")
        );
    }
}
