//! RUSTA — Rust Utility for Statistical and Tabular Analysis.
//!
//! Core library modules for CSV loading, type detection, statistical profiling,
//! data quality scoring, report generation, and local dashboard serving.

pub mod analyzer;
pub mod cli;
pub mod csv_reader;
pub mod detector;
pub mod errors;
pub mod profiler;
pub mod quality;
pub mod report;
pub mod server;
pub mod statistics;
