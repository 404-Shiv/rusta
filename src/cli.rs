use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// RUSTA — Rust Utility for Statistical and Tabular Analysis.
/// Explore data. Expose quality. Build confidence.
#[derive(Debug, Parser)]
#[command(
    name = "rusta",
    version,
    about = "RUSTA — Rust Utility for Statistical and Tabular Analysis",
    long_about = "RUSTA is a lightweight command-line CSV data profiling and quality analysis tool."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

/// Supported CLI subcommands.
#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Analyze a CSV dataset and produce a profiling and data quality report.
    Analyze(AnalyzeArgs),

    /// Analyze a CSV dataset and serve an interactive report dashboard on localhost.
    Serve(ServeArgs),
}

/// Arguments for the `serve` subcommand.
#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Path to the input CSV file.
    pub file: PathBuf,

    /// Host address to bind the local HTTP server to.
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,

    /// Port to bind the local HTTP server to.
    #[arg(short, long, default_value_t = 8080)]
    pub port: u16,

    /// Optional field delimiter override (e.g. `,`, `;`, `|`, `\t`, or `tab`).
    #[arg(short, long, value_name = "CHAR")]
    pub delimiter: Option<String>,

    /// Enable verbose diagnostic logging.
    #[arg(short, long)]
    pub verbose: bool,

    /// Serve frontend assets directly from the local `web/` directory for live editing.
    #[arg(long)]
    pub dev: bool,
}

/// Output format for the generated profiling report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
}

/// Arguments for the `analyze` subcommand.
#[derive(Debug, Args)]
pub struct AnalyzeArgs {
    /// Path to the input CSV file.
    pub file: PathBuf,

    /// Report output format (`text` or `json`). Defaults to `json` when `--output` ends with `.json`, otherwise `text`.
    #[arg(short, long, value_enum)]
    pub format: Option<OutputFormat>,

    /// Optional file path to write the generated report to instead of stdout.
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,

    /// Optional field delimiter override (e.g. `,`, `;`, `|`, `\t`, or `tab`).
    #[arg(short, long, value_name = "CHAR")]
    pub delimiter: Option<String>,

    /// Enable verbose diagnostic logging and extended report details.
    #[arg(short, long)]
    pub verbose: bool,
}

impl AnalyzeArgs {
    /// Resolves the effective output format based on `--format` and `--output` extension.
    pub fn resolved_format(&self) -> OutputFormat {
        if let Some(fmt) = self.format {
            return fmt;
        }
        if let Some(path) = &self.output {
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                return OutputFormat::Json;
            }
        }
        OutputFormat::Text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cli_format_resolution() {
        let cli_default = Cli::try_parse_from(["rusta", "analyze", "data.csv"]).unwrap();
        let Commands::Analyze(args) = cli_default.command else {
            panic!("expected analyze subcommand");
        };
        assert_eq!(args.resolved_format(), OutputFormat::Text);

        let cli_out_json =
            Cli::try_parse_from(["rusta", "analyze", "data.csv", "--output", "report.json"])
                .unwrap();
        let Commands::Analyze(args2) = cli_out_json.command else {
            panic!("expected analyze subcommand");
        };
        assert_eq!(args2.resolved_format(), OutputFormat::Json);

        let cli_explicit_text = Cli::try_parse_from([
            "rusta",
            "analyze",
            "data.csv",
            "--format",
            "text",
            "--output",
            "report.json",
        ])
        .unwrap();
        let Commands::Analyze(args3) = cli_explicit_text.command else {
            panic!("expected analyze subcommand");
        };
        assert_eq!(args3.resolved_format(), OutputFormat::Text);

        let cli_serve =
            Cli::try_parse_from(["rusta", "serve", "data.csv", "--port", "9090", "--dev"]).unwrap();
        let Commands::Serve(serve_args) = cli_serve.command else {
            panic!("expected serve subcommand");
        };
        assert_eq!(serve_args.host, "127.0.0.1");
        assert_eq!(serve_args.port, 9090);
        assert!(serve_args.dev);
    }
}
