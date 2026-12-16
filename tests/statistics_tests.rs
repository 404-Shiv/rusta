use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rusta::analyzer::{analyze_file, AnalyzeOptions};
use rusta::detector::ColumnType;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempCsv {
    path: PathBuf,
}

impl TempCsv {
    fn new(name: &str, contents: &[u8]) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "rusta_it_stat_{}_{}_{}",
            std::process::id(),
            id,
            name
        ));
        let mut f = File::create(&path).expect("create temp csv");
        f.write_all(contents).expect("write temp csv");
        Self { path }
    }
}

impl Drop for TempCsv {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[test]
fn test_numeric_stats_negatives_decimals_and_even_median() {
    let csv = TempCsv::new(
        "nums.csv",
        b"temp,score\n-10.5,100\n5.5,20\n0.0,40\n-5.0,60\n",
    );

    let report = analyze_file(&csv.path, &AnalyzeOptions::default()).expect("analyze nums");
    let temp = &report.columns[0];
    assert_eq!(temp.detected_type, ColumnType::Float);
    let t_stats = temp.numeric_stats.as_ref().expect("temp numeric stats");
    assert_eq!(t_stats.count, 4);
    assert_eq!(t_stats.minimum, -10.5);
    assert_eq!(t_stats.maximum, 5.5);
    assert_eq!(t_stats.sum, -10.0);
    assert_eq!(t_stats.mean, -2.5);
    // Sorted: -10.5, -5.0, 0.0, 5.5 -> median = (-5.0 + 0.0) / 2 = -2.5
    assert_eq!(t_stats.median, -2.5);
    assert_eq!(t_stats.unique_values, 4);
    assert!(t_stats.std_dev > 0.0);

    let score = &report.columns[1];
    assert_eq!(score.detected_type, ColumnType::Integer);
    let s_stats = score.numeric_stats.as_ref().expect("score numeric stats");
    // Sorted: 20, 40, 60, 100 -> median = 50
    assert_eq!(s_stats.median, 50.0);
    assert_eq!(s_stats.mean, 55.0);
    assert_eq!(s_stats.sum, 220.0);
}

#[test]
fn test_odd_median_and_empty_column_safety() {
    let csv = TempCsv::new("odd_empty.csv", b"val,blank\n50,\n10,   \n20,\n");

    let report = analyze_file(&csv.path, &AnalyzeOptions::default()).expect("analyze");
    let val = &report.columns[0];
    assert_eq!(val.numeric_stats.as_ref().unwrap().median, 20.0);

    let blank = &report.columns[1];
    assert_eq!(blank.detected_type, ColumnType::Empty);
    assert_eq!(blank.missing_values, 3);
    assert_eq!(blank.missing_percentage, 100.0);
    assert!(blank.numeric_stats.is_none());
    assert!(blank.categorical_stats.is_none());
}

#[test]
fn test_categorical_distribution_and_top_values() {
    let mut rows = String::from("city\n");
    for i in 1..=12 {
        for _ in 0..i {
            rows.push_str(&format!("City_{i:02}\n"));
        }
    }
    let csv = TempCsv::new("cats.csv", rows.as_bytes());
    let report = analyze_file(&csv.path, &AnalyzeOptions::default()).expect("analyze cats");

    let city = &report.columns[0];
    assert_eq!(city.detected_type, ColumnType::Text);
    let cat = city.categorical_stats.as_ref().expect("cat stats");
    assert_eq!(cat.unique_count, 12);
    assert_eq!(cat.top_values.len(), 10);
    assert_eq!(cat.most_frequent.as_ref().unwrap().value, "City_12");
    assert_eq!(cat.most_frequent.as_ref().unwrap().count, 12);
    assert_eq!(cat.least_frequent.as_ref().unwrap().value, "City_01");
    assert_eq!(cat.least_frequent.as_ref().unwrap().count, 1);
    assert_eq!(cat.frequency_distribution.get("City_12"), Some(&12));
}

#[test]
fn test_mixed_data_types_inference_and_safe_numeric_exclusion() {
    // 9 valid integers and 1 invalid text -> inferred Integer with 1 inconsistent value.
    let csv_mostly_int = TempCsv::new(
        "mostly_int.csv",
        b"age\n20\n25\n30\n35\n40\n45\n50\n55\n60\ninvalid\n",
    );
    let r1 = analyze_file(&csv_mostly_int.path, &AnalyzeOptions::default()).expect("mostly int");
    let col1 = &r1.columns[0];
    assert_eq!(col1.detected_type, ColumnType::Integer);
    assert_eq!(col1.inconsistent_values, 1);
    assert!(col1.has_mixed_types);
    assert_eq!(col1.numeric_stats.as_ref().unwrap().count, 9);

    // 50/50 mixed -> falls back safely to Text while preserving mixed-type flag.
    let csv_half = TempCsv::new("half_mixed.csv", b"mixed\n10\nabc\n20\nxyz\n");
    let r2 = analyze_file(&csv_half.path, &AnalyzeOptions::default()).expect("half mixed");
    let col2 = &r2.columns[0];
    assert_eq!(col2.detected_type, ColumnType::Text);
    assert!(col2.has_mixed_types);
    assert_eq!(col2.type_consistency_percentage, 50.0);
}
