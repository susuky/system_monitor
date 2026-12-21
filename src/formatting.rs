//! Format sampled values for both the dashboard and text reports.

pub fn number(value: Option<f64>, suffix: &str, digits: usize) -> String {
    match value {
        Some(v) if v.is_finite() => format!("{v:.digits$}{suffix}"),
        _ => "—".to_string(),
    }
}

pub fn size(value: Option<f64>) -> String {
    let Some(mut v) = value else {
        return "—".to_string();
    };
    if !v.is_finite() {
        return "—".to_string();
    }
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if v.abs() < 1024.0 {
            return format!("{v:.1} {unit}");
        }
        v /= 1024.0;
    }
    format!("{v:.1} PiB")
}

pub fn size_u64(value: Option<u64>) -> String {
    size(value.map(|v| v as f64))
}

pub fn memory_speed(speeds: &[u32]) -> String {
    if speeds.is_empty() {
        "—".to_string()
    } else {
        let joined = speeds
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(" / ");
        format!("{joined} MT/s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_number() {
        assert_eq!(number(None, "%", 1), "—");
        assert_eq!(number(Some(12.34), "%", 1), "12.3%");
        assert_eq!(number(Some(12.34), " W", 0), "12 W");
    }

    #[test]
    fn test_size() {
        assert_eq!(size(None), "—");
        assert_eq!(size(Some(512.0)), "512.0 B");
        assert_eq!(size(Some(1024.0)), "1.0 KiB");
        assert_eq!(size(Some(1024.0 * 1024.0 * 1.5)), "1.5 MiB");
    }

    #[test]
    fn test_memory_speed() {
        assert_eq!(memory_speed(&[]), "—");
        assert_eq!(memory_speed(&[4800]), "4800 MT/s");
        assert_eq!(memory_speed(&[4800, 5600]), "4800 / 5600 MT/s");
    }
}
