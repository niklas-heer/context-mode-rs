//! Small pieces of reply text.

use cm_core::text::prefix;

/// One line of at most `max` bytes, for labels and titles. A cut shows as `…`.
pub fn line(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let flat: String = flat.chars().filter(|c| !c.is_control()).collect();
    if flat.len() <= max {
        flat
    } else {
        format!(
            "{}…",
            prefix(&flat, max.saturating_sub('…'.len_utf8())).trim_end()
        )
    }
}

/// The first line of `code` that says something, for a label.
pub fn code_line(code: &str, max: usize) -> String {
    let lines = || code.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines().find(|l| !l.starts_with("#!")).or_else(|| lines().next());
    line(first.unwrap_or_default(), max)
}

pub fn push_line(out: &mut String, line: &str) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(line);
    out.push('\n');
}

/// `2026-12-17 15:25:11Z`.
pub fn utc(ms: i64) -> String {
    let secs = ms.div_euclid(1_000);
    let (days, day_secs) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from a day count, with years that start in March so that the leap day comes last.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let (hour, minute, second) = (day_secs / 3_600, day_secs / 60 % 60, day_secs % 60);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_matches_known_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(utc(951_782_400_000), "2000-02-29 00:00:00Z");
        assert_eq!(utc(1_797_521_111_999), "2026-12-17 15:25:11Z");
        assert_eq!(utc(-1), "1969-12-31 23:59:59Z");
    }

    #[test]
    fn labels_are_one_short_line() {
        assert_eq!(code_line("#!/bin/sh\n\n  cargo\ttest \n", 80), "cargo test");
        assert_eq!(code_line("#!/bin/sh", 80), "#!/bin/sh");
        assert_eq!(line("aé\nbéé", 6), "aé…");
    }
}
