//! 子域名 / 隧道名派生（RPX R1.2，按 mole server 源码契约对齐）。
//!
//! mole server `gateway.hyphen_routing: true` 将 Host 首段按 `-` 拆成
//! `<mappingName>-<clientId>`：`mappingName` 作为隧道名匹配，`clientId` 作为
//! node ID 匹配。因此：
//! - `mapping_name` = 隧道名，只允许小写字母数字，不得含 `-` / `.`；
//! - `client_id` = mole 节点 ID，固定 8 位小写字母数字且首字符为字母；
//! - 对外子域名前缀为 `<mapping>-<client_id>`（完整域名由部署侧域名决定）。

/// 校验并规范化 mole 节点 ID（8 位小写字母数字，首字符字母）。
pub(crate) fn node_id(value: &str) -> Result<String, String> {
    let v = value.trim();
    let mut chars = v.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    if v.len() != 8 || !first_ok || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
        return Err(format!(
            "node_id={value:?} 非法：mole 节点 ID 须为 8 位小写字母数字且首字符为字母"
        ));
    }
    Ok(v.to_string())
}

/// 校验 `mappingName` / 隧道名（小写字母数字，1..=32，不得含连字符或点）。
pub(crate) fn mapping_name(value: &str) -> Result<String, String> {
    let v = value.trim();
    if v.is_empty()
        || v.len() > 32
        || !v
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err(format!(
            "mapping_name={value:?} 非法：须为 1..=32 位小写字母数字（mole server 按 '-' 拆分 Host）"
        ));
    }
    Ok(v.to_string())
}

/// 隧道名 = `mappingName`（server 网关用 Host 解析出的 mappingName 匹配隧道名）。
pub(crate) fn tunnel_name(mapping: &str) -> Result<String, String> {
    mapping_name(mapping)
}

/// 对外子域名前缀 `<mappingName>-<nodeId>`（DNS label；不含根域名）。
pub(crate) fn host_prefix(mapping: &str, client_id: &str) -> Result<String, String> {
    let mapping = mapping_name(mapping)?;
    let node_id = node_id(client_id)?;
    Ok(format!("{mapping}-{node_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_id_is_exactly_eight_lowercase_alnum_starting_with_letter() {
        assert_eq!(node_id("node0001").unwrap(), "node0001");
        assert_eq!(node_id("  node0001  ").unwrap(), "node0001");
        for bad in [
            "",
            "node001",
            "node00012",
            "1ode0001",
            "node-001",
            "NODE0001",
            "node_001",
            "节点00001",
        ] {
            assert!(node_id(bad).is_err(), "{bad:?} 应拒绝");
        }
    }

    #[test]
    fn mapping_name_is_lowercase_alnum_without_separators() {
        assert_eq!(mapping_name("rsiot").unwrap(), "rsiot");
        assert_eq!(mapping_name("a1").unwrap(), "a1");
        let too_long = "a".repeat(33);
        for bad in ["", "r-siot", "a.b", "R", "a_b", "a b", too_long.as_str()] {
            assert!(mapping_name(bad).is_err(), "{bad:?} 应拒绝");
        }
    }

    #[test]
    fn host_prefix_is_mapping_hyphen_node_id() {
        assert_eq!(host_prefix("rsiot", "node0001").unwrap(), "rsiot-node0001");
        assert!(host_prefix("r-siot", "node0001").is_err());
        assert!(host_prefix("rsiot", "bad").is_err());
    }
}
