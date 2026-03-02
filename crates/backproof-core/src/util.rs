use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the operating system must provide randomness");
    b
}

pub fn random_id() -> String {
    hex(&random_bytes::<8>())
}

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

/// Decimal units, matching Finder and drive labels.
pub fn human_bytes(n: i64) -> String {
    let mut v = n.max(0) as f64;
    for unit in ["bytes", "KB", "MB", "GB", "TB"] {
        if v < 1000.0 || unit == "TB" {
            return match unit {
                "bytes" => format!("{v:.0} bytes"),
                "KB" | "MB" => format!("{v:.0} {unit}"),
                _ => format!("{v:.1} {unit}"),
            };
        }
        v /= 1000.0;
    }
    unreachable!()
}

pub fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{} {}", group(n), if n == 1 { one } else { many })
}
pub fn files(n: i64) -> String {
    plural(n, "file", "files")
}
pub fn group(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

pub fn local_time(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M %Z").to_string()).unwrap_or_else(|_| "unknown".into())
}
pub fn local_stamp(ms: i64, fmt: &str) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime(fmt).to_string()).unwrap_or_else(|_| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats() {
        assert_eq!(files(1), "1 file");
        assert_eq!(files(1234567), "1,234,567 files");
        assert_eq!(human_bytes(999), "999 bytes");
        assert_eq!(human_bytes(8_001_546_092_544), "8.0 TB");
    }
}
