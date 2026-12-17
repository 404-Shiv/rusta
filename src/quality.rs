use serde::Serialize;

use crate::detector::ColumnType;
use crate::profiler::DatasetProfile;
use crate::statistics::round_clean;

/// Heuristic weights for the 0–100 data quality score (sum = 1.00).
const WEIGHT_MISSING: f64 = 0.40;
const WEIGHT_DUPLICATES: f64 = 0.25;
const WEIGHT_INCONSISTENT: f64 = 0.20;
const WEIGHT_TYPE_CONSISTENCY: f64 = 0.15;

/// Warning thresholds.
const HIGH_MISSING_PCT_THRESHOLD: f64 = 20.0;
const EXCESSIVE_DUPLICATE_PCT_THRESHOLD: f64 = 10.0;
const HIGH_CARDINALITY_MIN_ROWS: usize = 10;
const HIGH_CARDINALITY_RATIO_THRESHOLD: f64 = 0.85;
const HIGH_CARDINALITY_COUNT_THRESHOLD: usize = 50;

/// Severity level for a data quality warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WarningSeverity {
    Info,
    Warning,
    High,
}

/// Structured data quality warning with optional column association.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QualityWarning {
    pub severity: WarningSeverity,
    pub category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    pub message: String,
}

/// Transparent breakdown of the heuristic quality score inputs and penalties.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QualityScoreBreakdown {
    pub average_missing_percentage: f64,
    pub duplicate_percentage: f64,
    pub inconsistent_value_percentage: f64,
    pub average_type_inconsistency_percentage: f64,
    pub missing_penalty: f64,
    pub duplicate_penalty: f64,
    pub inconsistency_penalty: f64,
    pub type_consistency_penalty: f64,
    pub formula: String,
}

/// Combined quality score and generated warnings for a dataset profile.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QualityAssessment {
    pub score: u8,
    pub breakdown: QualityScoreBreakdown,
    pub warnings: Vec<QualityWarning>,
}

/// Computes a transparent heuristic data quality score (0–100) and generates
/// actionable data quality warnings from a `DatasetProfile`.
///
/// This score is a rule-based heuristic summary rather than a scientifically
/// validated statistical metric.
pub fn assess_quality(profile: &DatasetProfile) -> QualityAssessment {
    let breakdown = compute_score_breakdown(profile);
    let total_penalty = breakdown.missing_penalty
        + breakdown.duplicate_penalty
        + breakdown.inconsistency_penalty
        + breakdown.type_consistency_penalty;

    let raw_score = (100.0 - total_penalty).clamp(0.0, 100.0);
    let score = raw_score.round() as u8;
    let warnings = generate_warnings(profile);

    QualityAssessment {
        score,
        breakdown,
        warnings,
    }
}

fn compute_score_breakdown(profile: &DatasetProfile) -> QualityScoreBreakdown {
    let col_count = profile.columns.len().max(1) as f64;

    let avg_missing_pct = profile
        .columns
        .iter()
        .map(|c| c.missing_percentage)
        .sum::<f64>()
        / col_count;

    let total_non_missing: usize = profile.columns.iter().map(|c| c.non_missing_values).sum();
    let total_inconsistent: usize = profile.columns.iter().map(|c| c.inconsistent_values).sum();

    let inconsistent_value_pct = if total_non_missing > 0 {
        (total_inconsistent as f64 / total_non_missing as f64) * 100.0
    } else {
        0.0
    };

    let avg_type_inconsistency_pct = profile
        .columns
        .iter()
        .map(|c| 100.0 - c.type_consistency_percentage)
        .sum::<f64>()
        / col_count;

    let missing_penalty = WEIGHT_MISSING * avg_missing_pct;
    let duplicate_penalty = WEIGHT_DUPLICATES * profile.duplicate_percentage;
    let inconsistency_penalty = WEIGHT_INCONSISTENT * inconsistent_value_pct;
    let type_consistency_penalty = WEIGHT_TYPE_CONSISTENCY * avg_type_inconsistency_pct;

    QualityScoreBreakdown {
        average_missing_percentage: round_clean(avg_missing_pct),
        duplicate_percentage: round_clean(profile.duplicate_percentage),
        inconsistent_value_percentage: round_clean(inconsistent_value_pct),
        average_type_inconsistency_percentage: round_clean(avg_type_inconsistency_pct),
        missing_penalty: round_clean(missing_penalty),
        duplicate_penalty: round_clean(duplicate_penalty),
        inconsistency_penalty: round_clean(inconsistency_penalty),
        type_consistency_penalty: round_clean(type_consistency_penalty),
        formula: "score = round(clamp(100 - (0.40 * avg_missing_pct + 0.25 * duplicate_pct + 0.20 * inconsistent_value_pct + 0.15 * avg_type_inconsistency_pct), 0, 100))".to_string(),
    }
}

fn generate_warnings(profile: &DatasetProfile) -> Vec<QualityWarning> {
    let mut warnings = Vec::new();

    if profile.duplicate_rows > 0 {
        if profile.duplicate_percentage >= EXCESSIVE_DUPLICATE_PCT_THRESHOLD {
            warnings.push(QualityWarning {
                severity: WarningSeverity::High,
                category: "excessive_duplicates".to_string(),
                column: None,
                message: format!(
                    "Dataset contains excessive duplicate rows ({} of {} rows, {:.2}%).",
                    profile.duplicate_rows, profile.total_rows, profile.duplicate_percentage
                ),
            });
        } else {
            warnings.push(QualityWarning {
                severity: WarningSeverity::Info,
                category: "duplicate_rows".to_string(),
                column: None,
                message: format!(
                    "Dataset contains duplicate rows ({} of {} rows, {:.2}%).",
                    profile.duplicate_rows, profile.total_rows, profile.duplicate_percentage
                ),
            });
        }
    }

    for col in &profile.columns {
        if col.detected_type == ColumnType::Empty {
            warnings.push(QualityWarning {
                severity: WarningSeverity::High,
                category: "empty_column".to_string(),
                column: Some(col.name.clone()),
                message: format!(
                    "{} contains only missing values (100.00% missing).",
                    col.name
                ),
            });
            continue;
        }

        if col.missing_values > 0 {
            if col.missing_percentage >= HIGH_MISSING_PCT_THRESHOLD {
                warnings.push(QualityWarning {
                    severity: WarningSeverity::High,
                    category: "high_missing_values".to_string(),
                    column: Some(col.name.clone()),
                    message: format!(
                        "{} has a high missing-value percentage ({:.2}%, {}/{} rows).",
                        col.name, col.missing_percentage, col.missing_values, col.total_rows
                    ),
                });
            } else {
                warnings.push(QualityWarning {
                    severity: WarningSeverity::Warning,
                    category: "missing_values".to_string(),
                    column: Some(col.name.clone()),
                    message: format!(
                        "{} contains missing values ({:.2}%, {}/{} rows).",
                        col.name, col.missing_percentage, col.missing_values, col.total_rows
                    ),
                });
            }
        }

        if col.has_mixed_types || col.inconsistent_values > 0 {
            warnings.push(QualityWarning {
                severity: WarningSeverity::Warning,
                category: "inconsistent_types".to_string(),
                column: Some(col.name.clone()),
                message: format!(
                    "{} contains inconsistent data types ({} non-conforming values; type consistency {:.2}%).",
                    col.name, col.inconsistent_values, col.type_consistency_percentage
                ),
            });
        }

        let unique_non_missing = col
            .numeric_stats
            .as_ref()
            .map(|s| s.unique_values)
            .or_else(|| col.categorical_stats.as_ref().map(|s| s.unique_count));

        if let Some(unique_count) = unique_non_missing {
            if profile.total_rows > 1 && col.non_missing_values > 1 && unique_count == 1 {
                warnings.push(QualityWarning {
                    severity: WarningSeverity::Info,
                    category: "constant_column".to_string(),
                    column: Some(col.name.clone()),
                    message: format!(
                        "{} is potentially constant (only 1 unique value across {} non-missing rows).",
                        col.name, col.non_missing_values
                    ),
                });
            }

            if col.detected_type == ColumnType::Text
                && col.non_missing_values >= HIGH_CARDINALITY_MIN_ROWS
            {
                let ratio = unique_count as f64 / col.non_missing_values as f64;
                if ratio >= HIGH_CARDINALITY_RATIO_THRESHOLD
                    || unique_count >= HIGH_CARDINALITY_COUNT_THRESHOLD
                {
                    warnings.push(QualityWarning {
                        severity: WarningSeverity::Warning,
                        category: "high_cardinality".to_string(),
                        column: Some(col.name.clone()),
                        message: format!(
                            "{} contains high-cardinality categorical data ({} unique values across {} non-missing rows, {:.2}%).",
                            col.name,
                            unique_count,
                            col.non_missing_values,
                            ratio * 100.0
                        ),
                    });
                }
            }
        }
    }

    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiler::ColumnProfile;
    use crate::statistics::{CategoricalStats, NumericStats};
    use std::collections::BTreeMap;

    fn sample_profile(
        total_rows: usize,
        dup_rows: usize,
        columns: Vec<ColumnProfile>,
    ) -> DatasetProfile {
        let dup_pct = if total_rows > 0 {
            (dup_rows as f64 / total_rows as f64) * 100.0
        } else {
            0.0
        };
        DatasetProfile {
            dataset: "test.csv".to_string(),
            delimiter: ",".to_string(),
            total_rows,
            total_columns: columns.len(),
            duplicate_rows: dup_rows,
            duplicate_percentage: round_clean(dup_pct),
            duplicate_detection_method: "test".to_string(),
            columns,
        }
    }

    #[test]
    fn test_perfect_quality_score() {
        let col = ColumnProfile {
            name: "age".to_string(),
            index: 0,
            detected_type: ColumnType::Integer,
            total_rows: 10,
            missing_values: 0,
            non_missing_values: 10,
            missing_percentage: 0.0,
            consistent_values: 10,
            inconsistent_values: 0,
            type_consistency_percentage: 100.0,
            has_mixed_types: false,
            numeric_stats: Some(NumericStats {
                count: 10,
                minimum: 20.0,
                maximum: 50.0,
                mean: 35.0,
                median: 35.0,
                q1: 27.5,
                q3: 42.5,
                iqr: 15.0,
                outlier_count: 0,
                std_dev: 9.5,
                sum: 350.0,
                unique_values: 10,
                histogram: vec![],
            }),
            categorical_stats: None,
        };
        let profile = sample_profile(10, 0, vec![col]);
        let qa = assess_quality(&profile);
        assert_eq!(qa.score, 100);
        assert!(qa.warnings.is_empty());
    }

    #[test]
    fn test_quality_warnings_generation() {
        let const_col = ColumnProfile {
            name: "country".to_string(),
            index: 0,
            detected_type: ColumnType::Text,
            total_rows: 10,
            missing_values: 0,
            non_missing_values: 10,
            missing_percentage: 0.0,
            consistent_values: 10,
            inconsistent_values: 0,
            type_consistency_percentage: 100.0,
            has_mixed_types: false,
            numeric_stats: None,
            categorical_stats: Some(CategoricalStats {
                total_non_missing: 10,
                unique_count: 1,
                most_frequent: None,
                least_frequent: None,
                top_values: vec![],
                frequency_distribution: BTreeMap::new(),
                distribution_truncated: false,
            }),
        };

        let mixed_high_missing = ColumnProfile {
            name: "age".to_string(),
            index: 1,
            detected_type: ColumnType::Integer,
            total_rows: 10,
            missing_values: 3,
            non_missing_values: 7,
            missing_percentage: 30.0,
            consistent_values: 6,
            inconsistent_values: 1,
            type_consistency_percentage: 85.714286,
            has_mixed_types: true,
            numeric_stats: None,
            categorical_stats: None,
        };

        let high_card = ColumnProfile {
            name: "user_code".to_string(),
            index: 2,
            detected_type: ColumnType::Text,
            total_rows: 10,
            missing_values: 0,
            non_missing_values: 10,
            missing_percentage: 0.0,
            consistent_values: 10,
            inconsistent_values: 0,
            type_consistency_percentage: 100.0,
            has_mixed_types: false,
            numeric_stats: None,
            categorical_stats: Some(CategoricalStats {
                total_non_missing: 10,
                unique_count: 10,
                most_frequent: None,
                least_frequent: None,
                top_values: vec![],
                frequency_distribution: BTreeMap::new(),
                distribution_truncated: false,
            }),
        };

        let profile = sample_profile(10, 2, vec![const_col, mixed_high_missing, high_card]);
        let qa = assess_quality(&profile);
        assert!(qa.score < 100);

        let categories: Vec<&str> = qa.warnings.iter().map(|w| w.category.as_str()).collect();
        assert!(categories.contains(&"excessive_duplicates"));
        assert!(categories.contains(&"constant_column"));
        assert!(categories.contains(&"high_missing_values"));
        assert!(categories.contains(&"inconsistent_types"));
        assert!(categories.contains(&"high_cardinality"));
    }
}
