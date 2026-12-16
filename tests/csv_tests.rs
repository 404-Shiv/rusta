use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rusta::analyzer::{analyze_file, AnalyzeOptions};
use rusta::csv_reader::{open_csv, parse_delimiter};
use rusta::detector::ColumnType;
use rusta::errors::RustaError;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempCsv {
    path: PathBuf,
}

impl TempCsv {
    fn new(name: &str, contents: &[u8]) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "rusta_it_csv_{}_{}_{}",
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
fn test_valid_csv_loading_with_quotes_and_headers() {
    let csv = TempCsv::new(
        "valid.csv",
        b"id,full_name,city,active\n1,\"Raaj, Shiv\",Chennai,true\n2,\"Doe, Jane\",\"New Delhi\",false\n",
    );

    let report = analyze_file(&csv.path, &AnalyzeOptions::default()).expect("valid csv");
    assert_eq!(report.overview.total_rows, 2);
    assert_eq!(report.overview.total_columns, 4);
    assert_eq!(report.columns[0].detected_type, ColumnType::Integer);
    assert_eq!(report.columns[1].detected_type, ColumnType::Text);
    assert_eq!(report.columns[3].detected_type, ColumnType::Boolean);
}

#[test]
fn test_empty_file_and_whitespace_only_file() {
    let empty = TempCsv::new("empty.csv", b"");
    let err = analyze_file(&empty.path, &AnalyzeOptions::default()).unwrap_err();
    assert!(matches!(err, RustaError::EmptyFile(_)));

    let ws = TempCsv::new("ws.csv", b"   \r\n\t\n");
    let err2 = analyze_file(&ws.path, &AnalyzeOptions::default()).unwrap_err();
    assert!(matches!(err2, RustaError::EmptyFile(_)));
}

#[test]
fn test_header_only_and_nonexistent_and_directory() {
    let header_only = TempCsv::new("headers.csv", b"a,b,c\n");
    let err = analyze_file(&header_only.path, &AnalyzeOptions::default()).unwrap_err();
    assert!(matches!(err, RustaError::NoDataRows(_)));

    let missing = PathBuf::from("this_file_does_not_exist_rusta_test.csv");
    let err_missing = analyze_file(&missing, &AnalyzeOptions::default()).unwrap_err();
    assert!(matches!(err_missing, RustaError::FileNotFound(_)));

    let dir = std::env::temp_dir();
    let err_dir = analyze_file(&dir, &AnalyzeOptions::default()).unwrap_err();
    assert!(matches!(err_dir, RustaError::NotAFile(_)));
}

#[test]
fn test_invalid_csv_unequal_columns_fails_cleanly() {
    let malformed = TempCsv::new("malformed.csv", b"a,b,c\n1,2,3\n4,5\n");
    let err = analyze_file(&malformed.path, &AnalyzeOptions::default()).unwrap_err();
    assert!(matches!(err, RustaError::CsvReadError { .. }));
}

#[test]
fn test_single_row_dataset_and_alternate_delimiters() {
    let single = TempCsv::new("single.csv", b"id|amount|date\n1|-45.75|2026-12-15\n");
    let report = analyze_file(&single.path, &AnalyzeOptions::default()).expect("single row pipe");
    assert_eq!(report.overview.total_rows, 1);
    assert_eq!(report.overview.delimiter, "|");
    assert_eq!(report.columns[0].detected_type, ColumnType::Integer);
    assert_eq!(report.columns[1].detected_type, ColumnType::Float);
    assert_eq!(report.columns[2].detected_type, ColumnType::Date);

    let custom_delim = parse_delimiter(";").expect("semicolon delimiter");
    let semi = TempCsv::new("semi.csv", b"x;y\n10;20\n30;40\n");
    let opened = open_csv(&semi.path, Some(custom_delim)).expect("open with override");
    assert_eq!(opened.metadata.delimiter, b';');
    assert_eq!(opened.metadata.headers, vec!["x", "y"]);
}
