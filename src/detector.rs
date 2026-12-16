use serde::Serialize;
use std::fmt;

/// Minimum share of non-missing values required to infer a structured type
/// (Integer, Float, Boolean, or Date) when stray inconsistent values exist.
pub const STRUCTURED_TYPE_THRESHOLD: f64 = 0.80;

/// Value-level classification for a single non-missing CSV cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValueKind {
    Integer,
    Float,
    Boolean,
    Date,
    Text,
}

/// Column-level inferred data type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum ColumnType {
    Integer,
    Float,
    Boolean,
    Date,
    Text,
    Empty,
}

impl fmt::Display for ColumnType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ColumnType::Integer => write!(f, "Integer"),
            ColumnType::Float => write!(f, "Float"),
            ColumnType::Boolean => write!(f, "Boolean"),
            ColumnType::Date => write!(f, "Date"),
            ColumnType::Text => write!(f, "Text"),
            ColumnType::Empty => write!(f, "Empty / Unknown"),
        }
    }
}

/// Tracks observed value kinds across a column to infer its type and consistency.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeCounts {
    pub integer: usize,
    pub float: usize,
    pub boolean: usize,
    pub date: usize,
    pub text: usize,
}

/// Summary of column type inference and type consistency.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeInference {
    pub detected_type: ColumnType,
    pub consistent_count: usize,
    pub inconsistent_count: usize,
    pub consistency_ratio: f64,
    pub has_mixed_types: bool,
}

/// Returns `true` if a raw cell value should be treated as missing.
///
/// Empty strings and whitespace-only strings are treated as missing.
/// Literal strings such as `"NA"` or `"null"` are intentionally not coerced
/// to missing so they remain visible in profiling and type-consistency checks.
pub fn is_missing(raw: &str) -> bool {
    raw.trim().is_empty()
}

/// Classifies a single trimmed, non-empty cell value.
pub fn classify_value(raw: &str) -> ValueKind {
    let trimmed = raw.trim();

    if trimmed.parse::<i64>().is_ok() {
        return ValueKind::Integer;
    }

    if let Ok(val) = trimmed.parse::<f64>() {
        if val.is_finite() {
            return ValueKind::Float;
        }
    }

    if is_boolean_literal(trimmed) {
        return ValueKind::Boolean;
    }

    if is_date_literal(trimmed) {
        return ValueKind::Date;
    }

    ValueKind::Text
}

impl TypeCounts {
    /// Records one non-missing value classification.
    pub fn record(&mut self, kind: ValueKind) {
        match kind {
            ValueKind::Integer => self.integer += 1,
            ValueKind::Float => self.float += 1,
            ValueKind::Boolean => self.boolean += 1,
            ValueKind::Date => self.date += 1,
            ValueKind::Text => self.text += 1,
        }
    }

    /// Total number of non-missing values recorded.
    pub fn non_missing(&self) -> usize {
        self.integer + self.float + self.boolean + self.date + self.text
    }

    /// Number of distinct non-zero value-kind buckets (treating Integer+Float as compatible numeric).
    fn distinct_families(&self) -> usize {
        let numeric = usize::from(self.integer > 0 || self.float > 0);
        let boolean = usize::from(self.boolean > 0);
        let date = usize::from(self.date > 0);
        let text = usize::from(self.text > 0);
        numeric + boolean + date + text
    }

    /// Infers the column's overall type and consistency metrics.
    pub fn infer(&self) -> TypeInference {
        let total = self.non_missing();
        if total == 0 {
            return TypeInference {
                detected_type: ColumnType::Empty,
                consistent_count: 0,
                inconsistent_count: 0,
                consistency_ratio: 1.0,
                has_mixed_types: false,
            };
        }

        let numeric_total = self.integer + self.float;
        let has_mixed_types = self.distinct_families() > 1;

        // Pure or predominant structured types.
        if self.integer == total {
            return TypeInference {
                detected_type: ColumnType::Integer,
                consistent_count: total,
                inconsistent_count: 0,
                consistency_ratio: 1.0,
                has_mixed_types: false,
            };
        }

        if numeric_total == total {
            // Pure integer + float mix is consistently Float.
            return TypeInference {
                detected_type: ColumnType::Float,
                consistent_count: total,
                inconsistent_count: 0,
                consistency_ratio: 1.0,
                has_mixed_types: false,
            };
        }

        if self.boolean == total {
            return TypeInference {
                detected_type: ColumnType::Boolean,
                consistent_count: total,
                inconsistent_count: 0,
                consistency_ratio: 1.0,
                has_mixed_types: false,
            };
        }

        if self.date == total {
            return TypeInference {
                detected_type: ColumnType::Date,
                consistent_count: total,
                inconsistent_count: 0,
                consistency_ratio: 1.0,
                has_mixed_types: false,
            };
        }

        // Check if a structured type meets the threshold despite stray inconsistent cells.
        let total_f = total as f64;
        if (self.integer as f64) / total_f >= STRUCTURED_TYPE_THRESHOLD {
            let inconsistent = total - self.integer;
            return TypeInference {
                detected_type: ColumnType::Integer,
                consistent_count: self.integer,
                inconsistent_count: inconsistent,
                consistency_ratio: (self.integer as f64) / total_f,
                has_mixed_types,
            };
        }

        if (numeric_total as f64) / total_f >= STRUCTURED_TYPE_THRESHOLD {
            let inconsistent = total - numeric_total;
            return TypeInference {
                detected_type: ColumnType::Float,
                consistent_count: numeric_total,
                inconsistent_count: inconsistent,
                consistency_ratio: (numeric_total as f64) / total_f,
                has_mixed_types,
            };
        }

        if (self.boolean as f64) / total_f >= STRUCTURED_TYPE_THRESHOLD {
            let inconsistent = total - self.boolean;
            return TypeInference {
                detected_type: ColumnType::Boolean,
                consistent_count: self.boolean,
                inconsistent_count: inconsistent,
                consistency_ratio: (self.boolean as f64) / total_f,
                has_mixed_types,
            };
        }

        if (self.date as f64) / total_f >= STRUCTURED_TYPE_THRESHOLD {
            let inconsistent = total - self.date;
            return TypeInference {
                detected_type: ColumnType::Date,
                consistent_count: self.date,
                inconsistent_count: inconsistent,
                consistency_ratio: (self.date as f64) / total_f,
                has_mixed_types,
            };
        }

        // Fall back to Text; if structured types were mixed in, reflect the dominant family in consistency.
        let dominant = [numeric_total, self.boolean, self.date, self.text]
            .into_iter()
            .max()
            .unwrap_or(total);
        let inconsistent = if has_mixed_types { total - dominant } else { 0 };
        let consistency_ratio = if has_mixed_types {
            (dominant as f64) / total_f
        } else {
            1.0
        };

        TypeInference {
            detected_type: ColumnType::Text,
            consistent_count: total - inconsistent,
            inconsistent_count: inconsistent,
            consistency_ratio,
            has_mixed_types,
        }
    }
}

/// Checks unambiguous boolean literals case-insensitively (`true`/`false`/`yes`/`no`).
fn is_boolean_literal(s: &str) -> bool {
    s.eq_ignore_ascii_case("true")
        || s.eq_ignore_ascii_case("false")
        || s.eq_ignore_ascii_case("yes")
        || s.eq_ignore_ascii_case("no")
}

/// Validates common calendar date and ISO-8601 datetime strings.
fn is_date_literal(s: &str) -> bool {
    // Reject obviously short or long strings early.
    if s.len() < 8 || s.len() > 35 {
        return false;
    }

    // Check for date + time separated by 'T' or ' '.
    if let Some((date_part, time_part)) = s.split_once('T').or_else(|| s.split_once(' ')) {
        return is_ymd_date(date_part, b'-') && is_valid_time_suffix(time_part);
    }

    is_ymd_date(s, b'-')
        || is_ymd_date(s, b'/')
        || is_dmy_or_mdy_date(s, b'/')
        || is_dmy_or_mdy_date(s, b'-')
}

/// Parses `YYYY<sep>MM<sep>DD` with calendar-accurate day validation.
fn is_ymd_date(s: &str, sep: u8) -> bool {
    let parts: Vec<&str> = s.split(sep as char).collect();
    if parts.len() != 3 {
        return false;
    }
    if parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        parts[0].parse::<u32>(),
        parts[1].parse::<u32>(),
        parts[2].parse::<u32>(),
    ) else {
        return false;
    };

    is_valid_calendar_date(year, month, day)
}

/// Parses `DD<sep>MM<sep>YYYY` or `MM<sep>DD<sep>YYYY`.
fn is_dmy_or_mdy_date(s: &str, sep: u8) -> bool {
    let parts: Vec<&str> = s.split(sep as char).collect();
    if parts.len() != 3 {
        return false;
    }
    if !(1..=2).contains(&parts[0].len())
        || !(1..=2).contains(&parts[1].len())
        || parts[2].len() != 4
    {
        return false;
    }
    let (Ok(a), Ok(b), Ok(year)) = (
        parts[0].parse::<u32>(),
        parts[1].parse::<u32>(),
        parts[2].parse::<u32>(),
    ) else {
        return false;
    };

    is_valid_calendar_date(year, b, a) || is_valid_calendar_date(year, a, b)
}

/// Checks whether `(year, month, day)` represents a valid Gregorian calendar date.
fn is_valid_calendar_date(year: u32, month: u32, day: u32) -> bool {
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    day <= max_day
}

/// Validates `HH:MM[:SS[.fff]][Z|+HH:MM|-HH:MM]`.
fn is_valid_time_suffix(s: &str) -> bool {
    let core = s.strip_suffix('Z').unwrap_or_else(|| {
        if let Some(pos) = s.rfind(['+', '-']) {
            if pos >= 5 {
                let tz = &s[pos + 1..];
                if is_valid_tz_offset(tz) {
                    return &s[..pos];
                }
            }
        }
        s
    });

    let (hms, frac) = match core.split_once('.') {
        Some((left, right)) => {
            if right.is_empty() || !right.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            (left, true)
        }
        None => (core, false),
    };
    let _ = frac;

    let parts: Vec<&str> = hms.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return false;
    }
    if parts.iter().any(|p| p.len() != 2) {
        return false;
    }

    let Ok(hour) = parts[0].parse::<u32>() else {
        return false;
    };
    let Ok(min) = parts[1].parse::<u32>() else {
        return false;
    };
    let sec = if parts.len() == 3 {
        match parts[2].parse::<u32>() {
            Ok(v) => v,
            Err(_) => return false,
        }
    } else {
        0
    };

    hour <= 23 && min <= 59 && sec <= 59
}

fn is_valid_tz_offset(tz: &str) -> bool {
    let Some((hh, mm)) = tz.split_once(':') else {
        return false;
    };
    if hh.len() != 2 || mm.len() != 2 {
        return false;
    }
    matches!(
        (hh.parse::<u32>(), mm.parse::<u32>()),
        (Ok(h), Ok(m)) if h <= 23 && m <= 59
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_values() {
        assert_eq!(classify_value("42"), ValueKind::Integer);
        assert_eq!(classify_value(" -17 "), ValueKind::Integer);
        assert_eq!(classify_value("3.14"), ValueKind::Float);
        assert_eq!(classify_value("-0.5"), ValueKind::Float);
        assert_eq!(classify_value("NaN"), ValueKind::Text);
        assert_eq!(classify_value("inf"), ValueKind::Text);
        assert_eq!(classify_value("true"), ValueKind::Boolean);
        assert_eq!(classify_value("NO"), ValueKind::Boolean);
        assert_eq!(classify_value("2026-02-28"), ValueKind::Date);
        assert_eq!(classify_value("2024-02-29T14:30:00Z"), ValueKind::Date);
        assert_eq!(classify_value("2025-02-29"), ValueKind::Text); // Not a leap year.
        assert_eq!(classify_value("15/12/2026"), ValueKind::Date);
        assert_eq!(classify_value("Chennai"), ValueKind::Text);
    }

    #[test]
    fn test_missing_detection() {
        assert!(is_missing(""));
        assert!(is_missing("   \t "));
        assert!(!is_missing("0"));
        assert!(!is_missing("NA"));
    }

    #[test]
    fn test_column_type_inference_mixed_and_pure() {
        let mut counts = TypeCounts::default();
        counts.record(ValueKind::Integer);
        counts.record(ValueKind::Integer);
        counts.record(ValueKind::Float);
        let inf = counts.infer();
        assert_eq!(inf.detected_type, ColumnType::Float);
        assert_eq!(inf.inconsistent_count, 0);
        assert!(!inf.has_mixed_types);

        let mut predominantly_int = TypeCounts::default();
        for _ in 0..9 {
            predominantly_int.record(ValueKind::Integer);
        }
        predominantly_int.record(ValueKind::Text);
        let inf2 = predominantly_int.infer();
        assert_eq!(inf2.detected_type, ColumnType::Integer);
        assert_eq!(inf2.inconsistent_count, 1);
        assert!(inf2.has_mixed_types);

        let mut heavily_mixed = TypeCounts::default();
        heavily_mixed.record(ValueKind::Integer);
        heavily_mixed.record(ValueKind::Text);
        let inf3 = heavily_mixed.infer();
        assert_eq!(inf3.detected_type, ColumnType::Text);
        assert!(inf3.has_mixed_types);
        assert!((inf3.consistency_ratio - 0.5).abs() < 1e-9);
    }
}
