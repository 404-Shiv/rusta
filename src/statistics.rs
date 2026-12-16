use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

/// Maximum number of entries emitted in `CategoricalStats::frequency_distribution`
/// to keep serialized reports bounded on ultra-high-cardinality columns.
pub const MAX_DISTRIBUTION_ENTRIES: usize = 1000;

/// Number of top frequent categories included in `CategoricalStats::top_values`.
pub const TOP_CATEGORIES_LIMIT: usize = 10;

/// Summary statistics for a numerical column (`Integer` or `Float`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NumericStats {
    pub count: usize,
    pub minimum: f64,
    pub maximum: f64,
    pub mean: f64,
    pub median: f64,
    pub std_dev: f64,
    pub sum: f64,
    pub unique_values: usize,
}

/// Frequency summary for a single categorical value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CategoryFrequency {
    pub value: String,
    pub count: usize,
    pub percentage: f64,
}

/// Summary statistics for a categorical, boolean, or date column.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CategoricalStats {
    pub total_non_missing: usize,
    pub unique_count: usize,
    pub most_frequent: Option<CategoryFrequency>,
    pub least_frequent: Option<CategoryFrequency>,
    pub top_values: Vec<CategoryFrequency>,
    pub frequency_distribution: BTreeMap<String, usize>,
    pub distribution_truncated: bool,
}

/// Streaming accumulator for numeric column values.
///
/// Uses Welford's online algorithm for mean and variance, and stores finite values
/// in memory so an exact median can be computed.
#[derive(Debug, Default)]
pub struct NumericAccumulator {
    count: usize,
    mean: f64,
    m2: f64,
    sum: f64,
    min: f64,
    max: f64,
    values: Vec<f64>,
    unique_bits: HashSet<u64>,
}

impl NumericAccumulator {
    /// Creates an empty numeric accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses a trimmed string and records it if it is a finite floating-point number.
    /// Returns `true` if accepted, `false` if non-numeric or non-finite.
    pub fn push_str(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if let Ok(val) = trimmed.parse::<f64>() {
            if val.is_finite() {
                self.push(val);
                return true;
            }
        }
        false
    }

    /// Records a single finite numeric value.
    pub fn push(&mut self, value: f64) {
        if !value.is_finite() {
            return;
        }
        // Normalize -0.0 to 0.0 for consistent hashing and display.
        let normalized = if value == 0.0 { 0.0 } else { value };

        self.count += 1;
        if self.count == 1 {
            self.min = normalized;
            self.max = normalized;
        } else {
            if normalized < self.min {
                self.min = normalized;
            }
            if normalized > self.max {
                self.max = normalized;
            }
        }

        self.sum += normalized;

        let delta = normalized - self.mean;
        self.mean += delta / (self.count as f64);
        let delta2 = normalized - self.mean;
        self.m2 += delta * delta2;

        self.unique_bits.insert(normalized.to_bits());
        self.values.push(normalized);
    }

    /// Finalizes numeric statistics, returning `None` if no valid numeric values were observed.
    pub fn finalize(mut self) -> Option<NumericStats> {
        if self.count == 0 {
            return None;
        }

        let median = compute_median(&mut self.values)?;
        let std_dev = if self.count > 1 {
            (self.m2 / ((self.count - 1) as f64)).sqrt()
        } else {
            0.0
        };

        Some(NumericStats {
            count: self.count,
            minimum: round_clean(self.min),
            maximum: round_clean(self.max),
            mean: round_clean(self.mean),
            median: round_clean(median),
            std_dev: round_clean(std_dev),
            sum: round_clean(self.sum),
            unique_values: self.unique_bits.len(),
        })
    }
}

/// Accumulator for categorical/text frequency analysis.
#[derive(Debug, Default)]
pub struct CategoricalAccumulator {
    total: usize,
    counts: HashMap<String, usize>,
}

impl CategoricalAccumulator {
    /// Creates an empty categorical accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a single non-missing value (trimmed).
    pub fn push(&mut self, raw: &str) {
        let key = raw.trim();
        if key.is_empty() {
            return;
        }
        self.total += 1;
        if let Some(c) = self.counts.get_mut(key) {
            *c += 1;
        } else {
            self.counts.insert(key.to_string(), 1);
        }
    }

    /// Finalizes categorical statistics, returning `None` if no non-missing values were recorded.
    pub fn finalize(self) -> Option<CategoricalStats> {
        if self.total == 0 || self.counts.is_empty() {
            return None;
        }

        let unique_count = self.counts.len();
        let total_f = self.total as f64;

        // Sort deterministically: highest frequency first, then lexicographically.
        let mut sorted: Vec<(String, usize)> = self.counts.into_iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let to_freq = |(value, count): &(String, usize)| CategoryFrequency {
            value: value.clone(),
            count: *count,
            percentage: round_clean((*count as f64 / total_f) * 100.0),
        };

        let most_frequent = sorted.first().map(to_freq);

        // For least frequent, break ties lexicographically (ascending) among the minimum count.
        let least_frequent = sorted
            .iter()
            .min_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
            .map(to_freq);

        let top_values: Vec<CategoryFrequency> = sorted
            .iter()
            .take(TOP_CATEGORIES_LIMIT)
            .map(to_freq)
            .collect();

        let distribution_truncated = unique_count > MAX_DISTRIBUTION_ENTRIES;
        let frequency_distribution: BTreeMap<String, usize> =
            sorted.into_iter().take(MAX_DISTRIBUTION_ENTRIES).collect();

        Some(CategoricalStats {
            total_non_missing: self.total,
            unique_count,
            most_frequent,
            least_frequent,
            top_values,
            frequency_distribution,
            distribution_truncated,
        })
    }
}

/// Computes the exact median of a non-empty slice in O(N) average time using selection.
pub fn compute_median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }

    let len = values.len();
    let mid = len / 2;

    if len % 2 == 1 {
        let (_, median, _) = values.select_nth_unstable_by(mid, f64::total_cmp);
        Some(*median)
    } else {
        let (left, upper, _) = values.select_nth_unstable_by(mid, f64::total_cmp);
        let upper_val = *upper;
        let lower_val = left
            .iter()
            .copied()
            .max_by(f64::total_cmp)
            .unwrap_or(upper_val);
        Some((lower_val + upper_val) / 2.0)
    }
}

/// Rounds floating-point artifacts to 6 decimal places while preserving exact integers.
pub fn round_clean(val: f64) -> f64 {
    if !val.is_finite() {
        return val;
    }
    let scale = 1_000_000.0;
    let rounded = (val * scale).round() / scale;
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_numeric_stats_odd_and_even_median() {
        let mut acc = NumericAccumulator::new();
        for v in [10.0, 20.0, 30.0, 40.0, 50.0] {
            acc.push(v);
        }
        let stats = acc.finalize().expect("numeric stats");
        assert_eq!(stats.count, 5);
        assert_eq!(stats.minimum, 10.0);
        assert_eq!(stats.maximum, 50.0);
        assert_eq!(stats.mean, 30.0);
        assert_eq!(stats.median, 30.0);
        assert_eq!(stats.sum, 150.0);
        assert_eq!(stats.unique_values, 5);
        assert!((stats.std_dev - 15.811388).abs() < 1e-5);

        let mut even_vals = vec![40.0, 10.0, 20.0, 30.0];
        assert_eq!(compute_median(&mut even_vals), Some(25.0));
    }

    #[test]
    fn test_numeric_stats_empty_and_single_row() {
        let empty = NumericAccumulator::new();
        assert!(empty.finalize().is_none());

        let mut single = NumericAccumulator::new();
        single.push(-12.5);
        let stats = single.finalize().expect("single stats");
        assert_eq!(stats.count, 1);
        assert_eq!(stats.minimum, -12.5);
        assert_eq!(stats.maximum, -12.5);
        assert_eq!(stats.mean, -12.5);
        assert_eq!(stats.median, -12.5);
        assert_eq!(stats.std_dev, 0.0);
        assert_eq!(stats.sum, -12.5);
    }

    #[test]
    fn test_categorical_stats() {
        let mut acc = CategoricalAccumulator::new();
        for city in ["Chennai", "Mumbai", "Chennai", "Delhi", "Chennai", "Mumbai"] {
            acc.push(city);
        }
        let stats = acc.finalize().expect("categorical stats");
        assert_eq!(stats.unique_count, 3);
        assert_eq!(stats.total_non_missing, 6);
        assert_eq!(stats.most_frequent.as_ref().unwrap().value, "Chennai");
        assert_eq!(stats.most_frequent.as_ref().unwrap().count, 3);
        assert_eq!(stats.least_frequent.as_ref().unwrap().value, "Delhi");
        assert_eq!(stats.least_frequent.as_ref().unwrap().count, 1);
        assert_eq!(stats.top_values.len(), 3);
        assert!(!stats.distribution_truncated);
    }
}
