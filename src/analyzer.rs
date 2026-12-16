use std::fs;
use std::path::Path;

use log::info;

use crate::csv_reader::parse_delimiter;
use crate::errors::{Result, RustaError};
use crate::profiler::profile_csv;
use crate::quality::assess_quality;
use crate::report::AnalysisReport;

/// Options controlling dataset profiling execution.
#[derive(Debug, Clone, Default)]
pub struct AnalyzeOptions {
    pub delimiter: Option<u8>,
}

impl AnalyzeOptions {
    /// Constructs `AnalyzeOptions` from an optional raw delimiter CLI string.
    pub fn from_raw_delimiter(raw: Option<&str>) -> Result<Self> {
        let delimiter = match raw {
            Some(s) => Some(parse_delimiter(s)?),
            None => None,
        };
        Ok(Self { delimiter })
    }
}

/// Executes the full RUSTA analysis pipeline on a CSV file.
pub fn analyze_file(path: &Path, options: &AnalyzeOptions) -> Result<AnalysisReport> {
    info!("Analyzing CSV dataset: {}", path.display());
    let profile = profile_csv(path, options.delimiter)?;
    let assessment = assess_quality(&profile);
    let report = AnalysisReport::from_parts(profile, assessment);
    info!(
        "Analysis complete for '{}': {} rows, {} columns, quality score {}/100",
        report.dataset,
        report.overview.total_rows,
        report.overview.total_columns,
        report.overview.data_quality_score
    );
    Ok(report)
}

/// Writes rendered report content to a destination file path.
pub fn write_report_file(output_path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|source| RustaError::IoError {
                path: output_path.display().to_string(),
                source,
            })?;
        }
    }

    fs::write(output_path, content).map_err(|source| RustaError::IoError {
        path: output_path.display().to_string(),
        source,
    })
}
