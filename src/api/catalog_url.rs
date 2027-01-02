//! 市场/catalog URL 形态校验（纯函数，任何 feature 档可用）。
//!
//! 从 `catalog_policy`（`lua-http` 档）拆出：`PUT /api/v1/config` 写回市场地址时
//! 在最小裁剪档也必须拒绝非 http(s)/畸形 URL，不能依赖 reqwest 特性。

/// 校验 catalog URL：仅 http(s)、≤2048、无空白/控制字符（防 SSRF 的畸形目标）。
pub(crate) fn validate_catalog_url(url: &str) -> Result<(), &'static str> {
    let lower = url.to_ascii_lowercase();
    if url.is_empty()
        || url.len() > 2048
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
        || !(lower.starts_with("http://") || lower.starts_with("https://"))
    {
        return Err("catalog_url 必须为 http(s) URL（≤2048 字符，无空白/控制字符）");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_catalog_url;

    #[test]
    fn accepts_http_and_https() {
        assert!(validate_catalog_url("http://127.0.0.1:8080/catalog").is_ok());
        assert!(validate_catalog_url("https://hub.example/catalog").is_ok());
    }

    #[test]
    fn rejects_non_http_and_malformed() {
        for bad in [
            "file:///etc/passwd",
            "ftp://example/catalog",
            "javascript:alert(1)",
            "http://exa mple/catalog",
            "http://example/catalog\nX-Injected: 1",
            "   ",
            "",
        ] {
            assert!(
                validate_catalog_url(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
        let long = format!("https://example/{}", "a".repeat(2100));
        assert!(validate_catalog_url(&long).is_err());
    }
}
