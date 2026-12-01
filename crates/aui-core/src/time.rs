//! Timecode parsing and formatting.

/// Parses `90`, `90.5`, `1:30`, `01:30.250` or `1:02:03.5` into seconds.
pub fn parse_time(input: &str) -> Option<f64> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let last = parts.len() - 1;
    let mut total = 0.0f64;
    for (i, part) in parts.iter().enumerate() {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        let v: f64 = part.parse().ok()?;
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        if i < last && v.fract() != 0.0 {
            return None;
        }
        if i > 0 && v >= 60.0 {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some(total)
}

/// Formats seconds as `HH:MM:SS` or `HH:MM:SS.mmm`.
pub fn format_time(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let (h, rem) = (ms / 3_600_000, ms % 3_600_000);
    let (m, rem) = (rem / 60_000, rem % 60_000);
    let (s, ms) = (rem / 1000, rem % 1000);
    if ms == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}.{ms:03}")
    }
}

/// Formats seconds for an FFmpeg argument: `12.5`, `3`, `0.04`.
pub fn format_seconds_arg(seconds: f64) -> String {
    let s = format!("{seconds:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_forms() {
        assert_eq!(parse_time("90"), Some(90.0));
        assert_eq!(parse_time("1:30"), Some(90.0));
        assert_eq!(parse_time("01:02:03.5"), Some(3723.5));
        assert_eq!(parse_time(" 00:00:15 "), Some(15.0));
    }

    #[test]
    fn rejects_bad_forms() {
        for bad in ["", "-1", "1:60", "1.5:10", "a", "1:2:3:4", "inf", "1::2"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn formats() {
        assert_eq!(format_time(3723.5), "01:02:03.500");
        assert_eq!(format_time(15.0), "00:00:15");
        assert_eq!(format_seconds_arg(12.5), "12.5");
        assert_eq!(format_seconds_arg(3.0), "3");
        assert_eq!(format_seconds_arg(0.04), "0.04");
    }
}
