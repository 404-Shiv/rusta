# RUSTA — Rust Utility for Statistical and Tabular Analysis

**Explore data. Expose quality. Build confidence.**

RUSTA is an individual, lightweight command-line CSV data profiling and quality analysis tool written in Rust by **Shiv Sunjey Raaj** ([404-Shiv/rusta](https://github.com/404-Shiv/rusta)).

---

## Problem Statement

Inspecting a new CSV dataset often requires spinning up Python notebooks, writing ad-hoc pandas scripts, or opening large spreadsheets—all just to answer basic structural and quality questions:

- What columns exist, and what data types do they actually hold?
- How many values are missing, inconsistent, or duplicated?
- What do numeric distributions and categorical frequencies look like?
- Are there hidden data quality issues before feeding the file into downstream pipelines?

RUSTA solves this by providing fast, dependency-free terminal and JSON dataset profiling from a single compiled binary.

---

## Project Objectives

- Inspect CSV structure, headers, and delimiters reliably.
- Automatically infer column types (`Integer`, `Float`, `Boolean`, `Date`, `Text`, `Empty / Unknown`) and surface type inconsistencies.
- Quantify missing values and duplicate records clearly.
- Compute core numeric statistics and categorical frequency summaries.
- Summarize dataset health via a transparent, documented heuristic quality score and actionable warnings.
- Emit both human-readable terminal reports and machine-readable JSON reports.

---

## Features

- **CSV Loading & Validation:** Validates file existence, rejects empty or header-only files, handles UTF-8 BOMs, supports quoted fields, and auto-detects common delimiters (`,`, `;`, `\t`, `|`) with optional `--delimiter` override.
- **Automatic Type Detection:** Classifies cells as `Integer`, `Float`, `Boolean` (`true`/`false`/`yes`/`no`), `Date` (calendar-validated ISO dates/datetimes and `DD/MM/YYYY` / `MM/DD/YYYY` forms), or `Text`. Uses an 80% consistency threshold to identify predominantly structured columns with stray invalid values while flagging mixed-type columns safely.
- **Missing Value Analysis:** Computes total rows, missing count, non-missing count, and missing percentage per column. Empty strings and whitespace-only strings are treated as missing; literal markers such as `"NA"`, `"null"`, or `"unknown"` are intentionally preserved as non-missing text so they appear in type-consistency checks.
- **Numeric Statistics:** Calculates minimum, maximum, mean, exact median, quartiles (`Q1`, `Q3`, `IQR`), Tukey-fence outlier count, 10-bin histogram, sample standard deviation (via Welford's online algorithm), sum, and unique value count for `Integer` and `Float` columns while safely skipping non-finite or non-numeric cells.
- **Categorical Analysis:** Calculates unique category count, most frequent value, least frequent value, top 10 values, and frequency distribution (bounded at 1,000 entries for ultra-high-cardinality columns).
- **Duplicate Row Detection:** Detects duplicate records across all columns using exact field-by-field equality via a length-prefixed 128-bit row fingerprint (first occurrence is kept; subsequent identical rows are counted as duplicates).
- **Heuristic Data Quality Score (0–100):** Transparent weighted penalty formula combining missingness, duplicate rate, inconsistent values, and column type consistency.
- **Data Quality Warnings:** Flags missing values, high missing-value rates (`>= 20%`), empty columns, inconsistent/mixed types, potentially constant columns, duplicate/excessive duplicate rows (`>= 10%`), and high-cardinality text columns.
- **Local Web Report (`rusta serve`):** Serves a minimalist editorial web report from editable `web/` assets (`web/index.html`, `web/styles.css`, `web/app.js`) with `--dev` live-reload support, SVG histograms and box plots, sortable schema table, sample row anomaly highlighting, and live CSV upload via `POST /api/analyze`.

---

## Technology Stack

- **Language:** Rust (2021 edition, stable toolchain)
- **CSV Parsing:** `csv`
- **CLI Framework:** `clap` (derive API)
- **Serialization:** `serde` and `serde_json`
- **Error Handling:** `thiserror` and `anyhow`
- **Logging:** `log` and `env_logger`
- **Testing:** Rust built-in unit and integration test harness
- **CI/CD:** GitHub Actions

---

## Architecture

```text
rusta/
├── Cargo.toml
├── Cargo.lock
├── README.md
├── LICENSE
├── .gitignore
├── src/
│   ├── main.rs          # CLI entry point, logger setup, output dispatch
│   ├── lib.rs           # Public library module exports
│   ├── cli.rs           # Clap command/argument definitions and format resolution
│   ├── analyzer.rs      # End-to-end analysis orchestration and file writing
│   ├── csv_reader.rs    # File validation, BOM handling, delimiter sniffing, CSV reader setup
│   ├── detector.rs      # Value classification, date validation, column type inference
│   ├── profiler.rs      # Two-pass streaming profiler, missingness & duplicate detection
│   ├── statistics.rs    # Numeric (Welford + exact median) and categorical accumulators
│   ├── quality.rs       # Heuristic 0–100 quality score and warning generator
│   ├── report.rs        # Terminal and JSON report rendering
│   ├── server.rs        # Local HTTP dashboard and JSON API server
│   └── errors.rs        # Typed error definitions via thiserror
├── tests/
│   ├── csv_tests.rs
│   ├── statistics_tests.rs
│   └── quality_tests.rs
├── examples/
│   └── sample.csv
├── web/
│   ├── index.html       # Editable report document structure
│   ├── styles.css       # Editorial paper/ink stylesheet & tokens
│   ├── app.js           # Client rendering, SVG figures, & CSV upload
│   └── README.md        # Frontend customization guide
└── .github/
    └── workflows/
        └── rust.yml
```

---

## Installation

### Prerequisites

- Stable Rust toolchain (`rustc` and `cargo`)

### Build from Source

```bash
git clone https://github.com/404-Shiv/rusta.git
cd rusta
cargo build --release
```

The compiled binary will be available at `target/release/rusta` (or `target\release\rusta.exe` on Windows).

Optionally install locally via Cargo:

```bash
cargo install --path .
```

---

## Usage

```bash
# Default human-readable terminal report
rusta analyze examples/sample.csv

# Valid JSON report printed to stdout
rusta analyze examples/sample.csv --format json

# Save report directly to a JSON file (auto-selects JSON for .json output paths)
rusta analyze examples/sample.csv --output report.json

# Verbose diagnostics and extended report breakdown
rusta analyze examples/sample.csv --verbose

# Override delimiter manually (e.g., semicolon or tab)
rusta analyze dataset.tsv --delimiter tab

# Serve the editorial web report + JSON API on localhost
rusta serve examples/sample.csv --port 8080

# Live-edit web/index.html, web/styles.css, and web/app.js without recompiling Rust
rusta serve examples/sample.csv --dev --port 8080

# Display CLI help
rusta --help
```

---

## Example Terminal Output

Running `rusta analyze examples/sample.csv`:

```text
RUSTA — DATA PROFILING REPORT

Dataset: sample.csv

OVERVIEW
- Total Rows: 12
- Total Columns: 7
- Delimiter: ,
- Duplicate Rows: 1 (8.33%)
- Data Quality Score: 97/100

COLUMN ANALYSIS

Column: customer_id
- Detected Type: Integer
- Missing: 0 (0.00%)
- Mean: 105.6667
- Median: 105.5
- Minimum: 101
- Maximum: 111
- Std Dev: 3.3665
- Sum: 1268
- Unique Values: 11

Column: age
- Detected Type: Integer
- Missing: 1 (8.33%)
- Mean: 35.4
- Median: 34
- Minimum: 23
- Maximum: 52
- Std Dev: 8.7838
- Sum: 354
- Unique Values: 9

Column: city
- Detected Type: Text
- Missing: 0 (0.00%)
- Unique Values: 7
- Most Frequent: Chennai (4, 33.33%)
- Least Frequent: Delhi (1, 8.33%)
- Top Values: Chennai (4), Bengaluru (3), Delhi (1), Hyderabad (1), Kolkata (1)

Column: signup_date
- Detected Type: Date
- Missing: 0 (0.00%)
- Unique Values: 11
- Most Frequent: 2025-02-20 (2, 16.67%)
- Least Frequent: 2025-01-15 (1, 8.33%)
- Top Values: 2025-02-20 (2), 2025-01-15 (1), 2025-03-05 (1), 2025-03-18 (1), 2025-04-02 (1)

Column: monthly_spend
- Detected Type: Float
- Missing: 1 (8.33%)
- Mean: 150.9
- Median: 120
- Minimum: 45.25
- Maximum: 315
- Std Dev: 82.1513
- Sum: 1659.9
- Unique Values: 10

Column: is_active
- Detected Type: Boolean
- Missing: 0 (0.00%)
- Unique Values: 2
- Most Frequent: true (9, 75.00%)
- Least Frequent: false (3, 25.00%)
- Top Values: true (9), false (3)

Column: tier
- Detected Type: Text
- Missing: 0 (0.00%)
- Unique Values: 4
- Most Frequent: Silver (5, 41.67%)
- Least Frequent: Bronze (2, 16.67%)
- Top Values: Silver (5), Gold (3), Bronze (2), Platinum (2)

DATA QUALITY WARNINGS
- Dataset contains duplicate rows (1 of 12 rows, 8.33%).
- age contains missing values (8.33%, 1/12 rows).
- age contains inconsistent data types (1 non-conforming values; type consistency 90.91%).
- monthly_spend contains missing values (8.33%, 1/12 rows).

Analysis completed successfully.
```

---

## JSON Report Example

Running `rusta analyze examples/sample.csv --format json` produces structured JSON:

```json
{
  "tool": "RUSTA",
  "version": "0.1.0",
  "dataset": "sample.csv",
  "overview": {
    "total_rows": 12,
    "total_columns": 7,
    "delimiter": ",",
    "duplicate_rows": 1,
    "duplicate_percentage": 8.333333,
    "duplicate_detection_method": "Exact field-by-field match across all columns using a length-prefixed 128-bit row fingerprint (first occurrence kept; subsequent identical rows counted as duplicates).",
    "data_quality_score": 97
  },
  "quality_breakdown": {
    "average_missing_percentage": 2.380952,
    "duplicate_percentage": 8.333333,
    "inconsistent_value_percentage": 1.219512,
    "average_type_inconsistency_percentage": 1.298701,
    "missing_penalty": 0.952381,
    "duplicate_penalty": 2.083333,
    "inconsistency_penalty": 0.243902,
    "type_consistency_penalty": 0.194805,
    "formula": "score = round(clamp(100 - (0.40 * avg_missing_pct + 0.25 * duplicate_pct + 0.20 * inconsistent_value_pct + 0.15 * avg_type_inconsistency_pct), 0, 100))"
  },
  "columns": [
    {
      "name": "age",
      "index": 1,
      "detected_type": "Integer",
      "total_rows": 12,
      "missing_values": 1,
      "non_missing_values": 11,
      "missing_percentage": 8.333333,
      "consistent_values": 10,
      "inconsistent_values": 1,
      "type_consistency_percentage": 90.909091,
      "has_mixed_types": true,
      "numeric_stats": {
        "count": 10,
        "minimum": 23.0,
        "maximum": 52.0,
        "mean": 35.4,
        "median": 34.0,
        "std_dev": 8.783824,
        "sum": 354.0,
        "unique_values": 9
      }
    }
  ],
  "warnings": [
    {
      "severity": "info",
      "category": "duplicate_rows",
      "message": "Dataset contains duplicate rows (1 of 12 rows, 8.33%)."
    }
  ]
}
```

---

## Data Quality Score Formula

RUSTA computes a rule-based heuristic score between `0` and `100` to summarize dataset health at a glance:

```text
score = round(clamp(100 - (
    0.40 * avg_missing_pct +
    0.25 * duplicate_pct +
    0.20 * inconsistent_value_pct +
    0.15 * avg_type_inconsistency_pct
), 0, 100))
```

- `avg_missing_pct`: Mean missing-value percentage across all columns.
- `duplicate_pct`: Percentage of duplicate rows in the dataset.
- `inconsistent_value_pct`: Percentage of non-missing cells across the dataset that do not conform to their column's inferred type.
- `avg_type_inconsistency_pct`: Mean `(100 - type_consistency_percentage)` across all columns.

> **Note:** This score is a transparent heuristic indicator intended for quick triage, not a scientifically validated statistical measure of fitness for any specific domain.

---

## Testing

Run formatting checks, Clippy lints, and the full unit and integration test suite:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

---

## Limitations

- **Exact Median Memory Usage:** Computing an exact median requires storing numeric column values in memory (`Vec<f64>`) during Pass 2; very large datasets with many high-row numeric columns will consume memory proportional to numeric cell count.
- **Duplicate Tracking Memory:** Row fingerprints (`128-bit` hashes) are stored in a `HashSet` proportional to the number of unique rows, and while 128-bit hashing makes collisions astronomically unlikely, exact string comparison is not re-checked on hash hits.
- **Categorical Map Memory:** Categorical frequency maps store unique category strings in memory; serialized `frequency_distribution` maps are capped at 1,000 entries to prevent oversized JSON reports.
- **Two-Pass File Input:** RUSTA reads the file twice (Pass 1 for type inference and duplicate detection; Pass 2 for type-specific statistics), so input must be a seekable/re-openable file path rather than `stdin`.
- **Header Assumption:** CSV files are expected to include a header row.
- **Literal Null Markers:** Only empty and whitespace-only strings are treated as missing by default; sentinel strings such as `"NA"` or `"null"` remain visible as text/inconsistent values.

---

## Future Improvements

- Configurable null markers (e.g., `--null-values NA,null,N/A`).
- Approximate streaming quantiles (e.g., P² or t-digest) option for multi-gigabyte datasets.
- Quantiles (`P25`, `P75`, `P95`, `P99`) and skewness/outlier detection (IQR / Z-score).
- Support for reading from `stdin` and compressed `.csv.gz` inputs.

---

## License

Licensed under the [MIT License](LICENSE) — Copyright (c) 2026 Shiv Sunjey Raaj...........
