use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::Path;

use log::debug;
use serde::Serialize;

use crate::csv_reader::{open_csv, CsvMetadata};
use crate::detector::{classify_value, is_missing, ColumnType, TypeCounts, TypeInference};
use crate::errors::{Result, RustaError};
use crate::statistics::{
    round_clean, CategoricalAccumulator, CategoricalStats, NumericAccumulator, NumericStats,
};

/// Complete profiled metadata and statistics for a single CSV column.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ColumnProfile {
    pub name: String,
    pub index: usize,
    pub detected_type: ColumnType,
    pub total_rows: usize,
    pub missing_values: usize,
    pub non_missing_values: usize,
    pub missing_percentage: f64,
    pub consistent_values: usize,
    pub inconsistent_values: usize,
    pub type_consistency_percentage: f64,
    pub has_mixed_types: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numeric_stats: Option<NumericStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categorical_stats: Option<CategoricalStats>,
}

/// Dataset-level profile produced before quality scoring and warning evaluation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DatasetProfile {
    pub dataset: String,
    pub delimiter: String,
    pub total_rows: usize,
    pub total_columns: usize,
    pub duplicate_rows: usize,
    pub duplicate_percentage: f64,
    pub duplicate_detection_method: String,
    pub columns: Vec<ColumnProfile>,
}

#[derive(Debug, Default)]
struct Pass1Column {
    missing_values: usize,
    type_counts: TypeCounts,
}

enum Pass2Accumulator {
    Numeric(NumericAccumulator),
    Categorical(CategoricalAccumulator),
    Empty,
}

/// Profiles a CSV dataset using a two-pass streaming strategy.
///
/// Pass 1 counts rows, identifies duplicate rows via a 128-bit field-boundary-aware
/// fingerprint, counts missing cells, and infers column types.
/// Pass 2 accumulates exact numeric or categorical statistics per column based on
/// its inferred type.
pub fn profile_csv(path: &Path, delimiter_override: Option<u8>) -> Result<DatasetProfile> {
    let mut opened = open_csv(path, delimiter_override)?;
    let metadata: CsvMetadata = opened.metadata.clone();
    let num_cols = metadata.headers.len();
    let display_path = path.display().to_string();

    debug!(
        "Pass 1 starting for '{}' ({} columns, delimiter={:?})",
        metadata.file_name, num_cols, metadata.delimiter as char
    );

    let mut pass1_cols: Vec<Pass1Column> = (0..num_cols).map(|_| Pass1Column::default()).collect();
    let mut seen_rows: HashSet<(u64, u64)> = HashSet::new();
    let mut total_rows = 0usize;
    let mut duplicate_rows = 0usize;

    let mut record = csv::StringRecord::new();
    loop {
        let has_next =
            opened
                .reader
                .read_record(&mut record)
                .map_err(|source| RustaError::CsvReadError {
                    path: display_path.clone(),
                    source,
                })?;
        if !has_next {
            break;
        }

        total_rows += 1;

        let fp = fingerprint_record(&record);
        if !seen_rows.insert(fp) {
            duplicate_rows += 1;
        }

        for (idx, field) in record.iter().enumerate() {
            if let Some(col) = pass1_cols.get_mut(idx) {
                if is_missing(field) {
                    col.missing_values += 1;
                } else {
                    col.type_counts.record(classify_value(field));
                }
            }
        }
    }

    if total_rows == 0 {
        return Err(RustaError::NoDataRows(display_path));
    }

    // Free row fingerprint set before Pass 2 allocations.
    drop(seen_rows);

    let inferences: Vec<TypeInference> = pass1_cols.iter().map(|c| c.type_counts.infer()).collect();

    debug!(
        "Pass 1 complete: {} rows, {} duplicates",
        total_rows, duplicate_rows
    );

    let mut pass2_accs: Vec<Pass2Accumulator> = inferences
        .iter()
        .map(|inf| match inf.detected_type {
            ColumnType::Integer | ColumnType::Float => {
                Pass2Accumulator::Numeric(NumericAccumulator::new())
            }
            ColumnType::Boolean | ColumnType::Date | ColumnType::Text => {
                Pass2Accumulator::Categorical(CategoricalAccumulator::new())
            }
            ColumnType::Empty => Pass2Accumulator::Empty,
        })
        .collect();

    let needs_pass2 = pass2_accs
        .iter()
        .any(|acc| !matches!(acc, Pass2Accumulator::Empty));

    if needs_pass2 {
        let mut opened_pass2 = open_csv(path, Some(metadata.delimiter))?;
        loop {
            let has_next = opened_pass2
                .reader
                .read_record(&mut record)
                .map_err(|source| RustaError::CsvReadError {
                    path: display_path.clone(),
                    source,
                })?;
            if !has_next {
                break;
            }

            for (idx, field) in record.iter().enumerate() {
                if is_missing(field) {
                    continue;
                }
                if let Some(acc) = pass2_accs.get_mut(idx) {
                    match acc {
                        Pass2Accumulator::Numeric(num) => {
                            num.push_str(field);
                        }
                        Pass2Accumulator::Categorical(cat) => {
                            cat.push(field);
                        }
                        Pass2Accumulator::Empty => {}
                    }
                }
            }
        }
    }

    let columns = metadata
        .headers
        .into_iter()
        .enumerate()
        .zip(pass1_cols)
        .zip(inferences)
        .zip(pass2_accs)
        .map(|((((idx, name), p1), inf), p2)| {
            let non_missing_values = total_rows.saturating_sub(p1.missing_values);
            let missing_percentage =
                round_clean((p1.missing_values as f64 / total_rows as f64) * 100.0);
            let type_consistency_percentage = round_clean(inf.consistency_ratio * 100.0);

            let (numeric_stats, categorical_stats) = match p2 {
                Pass2Accumulator::Numeric(num) => (num.finalize(), None),
                Pass2Accumulator::Categorical(cat) => (None, cat.finalize()),
                Pass2Accumulator::Empty => (None, None),
            };

            ColumnProfile {
                name,
                index: idx,
                detected_type: inf.detected_type,
                total_rows,
                missing_values: p1.missing_values,
                non_missing_values,
                missing_percentage,
                consistent_values: inf.consistent_count,
                inconsistent_values: inf.inconsistent_count,
                type_consistency_percentage,
                has_mixed_types: inf.has_mixed_types,
                numeric_stats,
                categorical_stats,
            }
        })
        .collect();

    let duplicate_percentage = round_clean((duplicate_rows as f64 / total_rows as f64) * 100.0);

    Ok(DatasetProfile {
        dataset: metadata.file_name,
        delimiter: format_delimiter(metadata.delimiter),
        total_rows,
        total_columns: num_cols,
        duplicate_rows,
        duplicate_percentage,
        duplicate_detection_method: "Exact field-by-field match across all columns using a length-prefixed 128-bit row fingerprint (first occurrence kept; subsequent identical rows counted as duplicates)."
            .to_string(),
        columns,
    })
}

/// Computes a 128-bit field-boundary-aware fingerprint for a CSV record
/// using two independent hash functions (FNV-1a 64-bit and SipHash).
pub(crate) fn fingerprint_record(record: &csv::StringRecord) -> (u64, u64) {
    let mut sip = std::collections::hash_map::DefaultHasher::new();
    let mut fnv: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    record.len().hash(&mut sip);
    fnv ^= record.len() as u64;
    fnv = fnv.wrapping_mul(FNV_PRIME);

    for field in record.iter() {
        let bytes = field.as_bytes();
        bytes.len().hash(&mut sip);
        bytes.hash(&mut sip);

        fnv ^= bytes.len() as u64;
        fnv = fnv.wrapping_mul(FNV_PRIME);
        for &b in bytes {
            fnv ^= u64::from(b);
            fnv = fnv.wrapping_mul(FNV_PRIME);
        }
        // Domain separator after each field.
        fnv ^= 0xff;
        fnv = fnv.wrapping_mul(FNV_PRIME);
    }

    (sip.finish(), fnv)
}

fn format_delimiter(delimiter: u8) -> String {
    match delimiter {
        b'\t' => "\\t".to_string(),
        other => (other as char).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn write_temp_csv(name: &str, content: &[u8]) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("rusta_prof_{}_{}", std::process::id(), name));
        let mut f = File::create(&path).expect("create temp csv");
        f.write_all(content).expect("write temp csv");
        path
    }

    #[test]
    fn test_profile_missing_and_duplicates() {
        let data = b"id,age,city\n1,25,Chennai\n2,,Mumbai\n1,25,Chennai\n3,  ,Chennai\n";
        let path = write_temp_csv("dup_miss.csv", data);

        let profile = profile_csv(&path, None).expect("profile csv");
        assert_eq!(profile.total_rows, 4);
        assert_eq!(profile.total_columns, 3);
        assert_eq!(profile.duplicate_rows, 1);
        assert_eq!(profile.duplicate_percentage, 25.0);

        let age = &profile.columns[1];
        assert_eq!(age.detected_type, ColumnType::Integer);
        assert_eq!(age.missing_values, 2);
        assert_eq!(age.non_missing_values, 2);
        assert_eq!(age.missing_percentage, 50.0);
        assert_eq!(age.numeric_stats.as_ref().unwrap().mean, 25.0);

        let city = &profile.columns[2];
        assert_eq!(city.detected_type, ColumnType::Text);
        assert_eq!(city.categorical_stats.as_ref().unwrap().unique_count, 2);
        assert_eq!(
            city.categorical_stats
                .as_ref()
                .unwrap()
                .most_frequent
                .as_ref()
                .unwrap()
                .value,
            "Chennai"
        );

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_profile_header_only_returns_no_data_rows() {
        let data = b"id,name,score\n";
        let path = write_temp_csv("header_only.csv", data);
        let err = profile_csv(&path, None).unwrap_err();
        assert!(matches!(err, RustaError::NoDataRows(_)));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_fingerprint_respects_field_boundaries() {
        let r1 = csv::StringRecord::from(vec!["ab", "c"]);
        let r2 = csv::StringRecord::from(vec!["a", "bc"]);
        assert_ne!(fingerprint_record(&r1), fingerprint_record(&r2));
    }
}
