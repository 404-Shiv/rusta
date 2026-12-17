use anyhow::{Context, Result};
use clap::Parser;
use env_logger::Env;

use rusta::analyzer::{analyze_file, write_report_file, AnalyzeOptions};
use rusta::cli::{Cli, Commands, OutputFormat};
use rusta::server::serve_dataset;

fn main() {
    if let Err(err) = run() {
        eprintln!("Error: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Analyze(args) => {
            let default_level = if args.verbose { "info" } else { "warn" };
            env_logger::Builder::from_env(Env::default().default_filter_or(default_level)).init();

            let options = AnalyzeOptions::from_raw_delimiter(args.delimiter.as_deref())
                .context("Invalid CLI delimiter option")?;

            let report = analyze_file(&args.file, &options)
                .with_context(|| format!("Failed to analyze '{}'", args.file.display()))?;

            let rendered = match args.resolved_format() {
                OutputFormat::Text => report.to_terminal_string(args.verbose),
                OutputFormat::Json => report
                    .to_json_pretty()
                    .context("Failed to serialize JSON report")?,
            };

            if let Some(output_path) = &args.output {
                write_report_file(output_path, &rendered)
                    .with_context(|| format!("Failed to write '{}'", output_path.display()))?;
                println!("Report saved to {}", output_path.display());
            } else {
                print!("{rendered}");
                if !rendered.ends_with('\n') {
                    println!();
                }
            }
        }
        Commands::Serve(args) => {
            let default_level = if args.verbose { "info" } else { "warn" };
            env_logger::Builder::from_env(Env::default().default_filter_or(default_level)).init();

            let options = AnalyzeOptions::from_raw_delimiter(args.delimiter.as_deref())
                .context("Invalid CLI delimiter option")?;

            serve_dataset(&args.file, &options, &args.host, args.port, args.dev).with_context(
                || {
                    format!(
                        "Failed to start local server on {}:{}",
                        args.host, args.port
                    )
                },
            )?;
        }
    }

    Ok(())
}
