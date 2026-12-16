use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use rusta::analyzer::{analyze_file, AnalyzeOptions};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(name: &str, contents: &[u8]) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "rusta_it_qual_{}_{}_{}",
            std::process::id(),
            id,
            name
        ));
        let mut f = File::create(&path).expect("create temp file");
        f.write_all(contents).expect("write temp file");
        Self { path }
    }

    fn path_only(name: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "rusta_it_qual_{}_{}_{}",
            std::process::id(),
            id,
            name
        ));
        Self { path }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[test]
fn test_duplicate_detection_and_quality_score_penalties() {
    let csv = TempFile::new(
        "quality.csv",
        b"id,age,region\n1,25,South\n1,25,South\n2,,South\n3,30,South\n4,bad,South\n",
    );

    let report = analyze_file(&csv.path, &AnalyzeOptions::default()).expect("analyze quality");
    assert_eq!(report.overview.total_rows, 5);
    assert_eq!(report.overview.duplicate_rows, 1);
    assert_eq!(report.overview.duplicate_percentage, 20.0);
    assert!(report.overview.data_quality_score < 100);

    let cats: Vec<&str> = report
        .warnings
        .iter()
        .map(|w| w.category.as_str())
        .collect();
    assert!(cats.contains(&"excessive_duplicates"));
    assert!(cats.contains(&"constant_column"));
    assert!(cats.contains(&"high_missing_values"));
    assert!(cats.contains(&"inconsistent_types"));
}

#[test]
fn test_json_report_serialization_and_schema() {
    let csv = TempFile::new(
        "json_check.csv",
        b"id,age,city\n1,28,Chennai\n2,34,Mumbai\n3,22,Chennai\n",
    );

    let report = analyze_file(&csv.path, &AnalyzeOptions::default()).expect("analyze");
    let json_text = report.to_json_pretty().expect("serialize json");
    let parsed: serde_json::Value = serde_json::from_str(&json_text).expect("valid json");

    assert_eq!(parsed["tool"], "RUSTA");
    assert_eq!(parsed["overview"]["total_rows"], 3);
    assert_eq!(parsed["overview"]["total_columns"], 3);
    assert_eq!(parsed["overview"]["data_quality_score"], 100);
    assert_eq!(parsed["columns"].as_array().unwrap().len(), 3);
}

#[test]
fn test_cli_end_to_end_text_json_and_output_file() {
    let csv = TempFile::new(
        "cli_e2e.csv",
        b"id,age,city\n1,29,Chennai\n2,31,Bengaluru\n3,,Chennai\n",
    );
    let out_json = TempFile::path_only("out_report.json");
    let bin = env!("CARGO_BIN_EXE_rusta");

    // Text output to stdout with --verbose.
    let text_out = Command::new(bin)
        .args(["analyze", csv.path.to_str().unwrap(), "--verbose"])
        .output()
        .expect("run rusta text");
    assert!(text_out.status.success());
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(stdout.contains("RUSTA — DATA PROFILING REPORT"));
    assert!(stdout.contains("OVERVIEW"));
    assert!(stdout.contains("COLUMN ANALYSIS"));
    assert!(stdout.contains("DATA QUALITY WARNINGS"));
    assert!(stdout.contains("Analysis completed successfully."));

    // JSON written to --output report.json.
    let file_out = Command::new(bin)
        .args([
            "analyze",
            csv.path.to_str().unwrap(),
            "--output",
            out_json.path.to_str().unwrap(),
        ])
        .output()
        .expect("run rusta output json");
    assert!(file_out.status.success());

    let written = fs::read_to_string(&out_json.path).expect("read output json");
    let parsed: serde_json::Value = serde_json::from_str(&written).expect("parse output json");
    assert_eq!(parsed["overview"]["total_rows"], 3);
    assert_eq!(parsed["columns"][1]["missing_values"], 1);
}
