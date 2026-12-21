//! TUI color palette, sparkline/meter helpers, and zh-TW/en localization.

use ratatui::style::Color;

pub const CYAN: Color = Color::Rgb(82, 222, 214);
pub const MINT: Color = Color::Rgb(175, 245, 207);
pub const AMBER: Color = Color::Rgb(255, 207, 112);
pub const MUTED: Color = Color::Rgb(163, 181, 197);
pub const RED: Color = Color::Rgb(255, 147, 147);
pub const BG_DARK: Color = Color::Rgb(15, 20, 28);
pub const BG_PANEL: Color = Color::Rgb(22, 29, 40);
pub const BORDER: Color = Color::Rgb(56, 72, 92);

const SPARK_CHARS: &[char] = &[' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

pub fn is_zh(lang: &str) -> bool {
    lang.to_lowercase().starts_with("zh")
}

pub fn t<'a>(lang: &str, zh: &'a str, en: &'a str) -> &'a str {
    if is_zh(lang) { zh } else { en }
}

pub fn pct_color(pct: Option<f64>) -> Color {
    match pct {
        Some(v) if v >= 85.0 => RED,
        Some(v) if v >= 65.0 => AMBER,
        Some(_) => CYAN,
        None => MUTED,
    }
}

pub fn meter_bar(pct: Option<f64>, width: usize) -> String {
    let Some(v) = pct.filter(|x| x.is_finite()) else {
        return "─".repeat(width);
    };
    let clamped = v.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * width as f64).round() as usize;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

pub fn sparkline(values: &[f64], width: usize, max_override: Option<f64>) -> String {
    if width == 0 {
        return String::new();
    }
    let slice = if values.len() > width {
        &values[values.len() - width..]
    } else {
        values
    };
    let max_v = max_override
        .unwrap_or_else(|| slice.iter().copied().fold(1.0_f64, f64::max))
        .max(1e-6);
    let pad = width.saturating_sub(slice.len());
    let mut out = String::with_capacity(width * 3);
    for _ in 0..pad {
        out.push(' ');
    }
    for &v in slice {
        let ratio = (v.max(0.0) / max_v).clamp(0.0, 1.0);
        let idx = ((ratio * (SPARK_CHARS.len() - 1) as f64).round() as usize)
            .min(SPARK_CHARS.len() - 1);
        out.push(SPARK_CHARS[idx]);
    }
    out
}

pub fn fmt_duration(secs: Option<f64>) -> String {
    let Some(s) = secs.filter(|v| v.is_finite() && *v >= 0.0) else {
        return "—".into();
    };
    let total = s as u64;
    let d = total / 86400;
    let h = (total % 86400) / 3600;
    let m = (total % 3600) / 60;
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m {}s", total % 60)
    }
}

pub fn fmt_rate(bps: Option<f64>) -> String {
    match bps.filter(|v| v.is_finite() && *v >= 0.0) {
        Some(v) => format!("{}/s", crate::formatting::size(Some(v))),
        None => "—".into(),
    }
}

pub fn fmt_time_short(ts: f64) -> String {
    use chrono::{DateTime, Local};
    DateTime::from_timestamp(ts as i64, 0)
        .map(|dt| dt.with_timezone(&Local).format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| format!("{ts:.0}"))
}

pub fn clean_cell(s: &str, max_chars: usize) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else if max_chars > 1 {
        let mut out: String = collapsed.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    } else {
        collapsed.chars().take(max_chars).collect()
    }
}
