#[cfg(target_os = "linux")]
pub fn rss_bytes() -> u64 {
    status_kib("VmRSS:")
}

#[cfg(target_os = "linux")]
pub fn peak_rss_bytes() -> u64 {
    status_kib("VmHWM:")
}

#[cfg(target_os = "linux")]
pub fn anon_bytes() -> u64 {
    status_kib("RssAnon:")
}

#[cfg(target_os = "linux")]
pub fn file_bytes() -> u64 {
    status_kib("RssFile:")
}

#[cfg(not(target_os = "linux"))]
pub fn rss_bytes() -> u64 {
    0
}

#[cfg(not(target_os = "linux"))]
pub fn peak_rss_bytes() -> u64 {
    0
}

#[cfg(not(target_os = "linux"))]
pub fn anon_bytes() -> u64 {
    0
}

#[cfg(not(target_os = "linux"))]
pub fn file_bytes() -> u64 {
    0
}

#[cfg(target_os = "linux")]
fn status_kib(key: &str) -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            let Some(value) = rest.split_whitespace().next() else {
                continue;
            };
            let Ok(kib) = value.parse::<u64>() else {
                continue;
            };
            return kib.saturating_mul(1024);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn live_status_exposes_anonymous_or_file_resident_memory() {
        assert!(
            super::status_kib("VmRSS:") > 0 && (super::anon_bytes() > 0 || super::file_bytes() > 0),
            "/proc/self/status must expose RssAnon or RssFile on Linux"
        );
    }
}
