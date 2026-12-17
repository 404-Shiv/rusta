use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use log::{debug, info, warn};
use serde::{Deserialize, Serialize};

use crate::analyzer::{analyze_file, AnalyzeOptions};
use crate::csv_reader::open_csv;
use crate::detector::{classify_value, is_missing, ColumnType, ValueKind};
use crate::errors::{Result, RustaError};
use crate::profiler::fingerprint_record;
use crate::report::AnalysisReport;

/// Maximum number of data rows captured for the interactive Data Explorer preview.
pub const PREVIEW_ROW_LIMIT: usize = 50;

/// Maximum request body size accepted by `POST /api/analyze` (25 MiB).
const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

static UPLOAD_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Single cell in the interactive Data Explorer preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreviewCell {
    pub value: String,
    pub is_missing: bool,
    pub is_inconsistent: bool,
}

/// Single row in the interactive Data Explorer preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreviewRow {
    pub row_number: usize,
    pub is_duplicate: bool,
    pub cells: Vec<PreviewCell>,
}

/// Sampled dataset preview paired with the full profiling report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DatasetPreview {
    pub headers: Vec<String>,
    pub rows: Vec<PreviewRow>,
    pub truncated: bool,
}

/// Complete payload served to the RUSTA web workbench.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DashboardPayload {
    pub report: AnalysisReport,
    pub preview: DatasetPreview,
}

#[derive(Debug, Deserialize)]
struct AnalyzeUploadRequest {
    filename: Option<String>,
    csv: String,
}

/// Builds a bounded preview of up to `PREVIEW_ROW_LIMIT` rows, annotating missing,
/// duplicate, and type-inconsistent cells against the inferred column schema.
pub fn build_preview(
    path: &Path,
    delimiter: Option<u8>,
    report: &AnalysisReport,
) -> Result<DatasetPreview> {
    let mut opened = open_csv(path, delimiter)?;
    let headers = opened.metadata.headers.clone();
    let display_path = path.display().to_string();

    let mut seen_rows: HashSet<(u64, u64)> = HashSet::new();
    let mut rows = Vec::new();
    let mut truncated = false;
    let mut record = csv::StringRecord::new();
    let mut row_number = 0usize;

    loop {
        let has_next =
            opened
                .reader
                .read_record(&mut record)
                .map_err(|source| RustaError::CsvReadError {
                    path: display_path.clone(),
                    source,
                })?;
        if !has_next {
            break;
        }
        row_number += 1;

        if rows.len() >= PREVIEW_ROW_LIMIT {
            truncated = true;
            break;
        }

        let fp = fingerprint_record(&record);
        let is_duplicate = !seen_rows.insert(fp);

        let cells = record
            .iter()
            .enumerate()
            .map(|(idx, raw)| {
                let missing = is_missing(raw);
                let expected = report
                    .columns
                    .get(idx)
                    .map(|c| c.detected_type)
                    .unwrap_or(ColumnType::Text);
                let inconsistent = !missing && is_cell_inconsistent(raw, expected);
                PreviewCell {
                    value: raw.to_string(),
                    is_missing: missing,
                    is_inconsistent: inconsistent,
                }
            })
            .collect();

        rows.push(PreviewRow {
            row_number,
            is_duplicate,
            cells,
        });
    }

    Ok(DatasetPreview {
        headers,
        rows,
        truncated,
    })
}

fn is_cell_inconsistent(raw: &str, expected: ColumnType) -> bool {
    let kind = classify_value(raw);
    match expected {
        ColumnType::Integer => kind != ValueKind::Integer,
        ColumnType::Float => !matches!(kind, ValueKind::Integer | ValueKind::Float),
        ColumnType::Boolean => kind != ValueKind::Boolean,
        ColumnType::Date => kind != ValueKind::Date,
        ColumnType::Text | ColumnType::Empty => false,
    }
}

/// Starts a blocking HTTP/1.1 server for a CSV dataset path, serving both the
/// interactive HTML workbench and live JSON/upload API endpoints.
pub fn serve_dataset(path: &Path, options: &AnalyzeOptions, host: &str, port: u16) -> Result<()> {
    let report = analyze_file(path, options)?;
    let preview = build_preview(path, options.delimiter, &report)?;
    let payload = DashboardPayload { report, preview };
    serve_payload(payload, host, port)
}

/// Starts a blocking HTTP/1.1 server from a precomputed `AnalysisReport`.
pub fn serve_report(report: &AnalysisReport, host: &str, port: u16) -> Result<()> {
    let preview = DatasetPreview {
        headers: report.columns.iter().map(|c| c.name.clone()).collect(),
        rows: Vec::new(),
        truncated: false,
    };
    serve_payload(
        DashboardPayload {
            report: report.clone(),
            preview,
        },
        host,
        port,
    )
}

fn serve_payload(initial_payload: DashboardPayload, host: &str, port: u16) -> Result<()> {
    let addr = format!("{host}:{port}");
    let listener = TcpListener::bind(&addr).map_err(|source| RustaError::IoError {
        path: addr.clone(),
        source,
    })?;

    info!("RUSTA workbench listening on http://{addr}");
    println!("RUSTA dashboard running at http://{addr}");
    println!("Dashboard API available at http://{addr}/api/dashboard");
    println!("JSON report API available at http://{addr}/api/report");
    println!("Press Ctrl+C to stop the server.");

    let state = Arc::new(RwLock::new(initial_payload));

    for stream_res in listener.incoming() {
        match stream_res {
            Ok(stream) => {
                let shared = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Err(err) = handle_connection(stream, &shared) {
                        warn!("Failed to handle HTTP request: {err}");
                    }
                });
            }
            Err(err) => {
                warn!("Incoming TCP connection error: {err}");
            }
        }
    }

    Ok(())
}

/// Handles a single HTTP/1.1 request over a TCP stream against shared dashboard state.
pub fn handle_connection(
    mut stream: TcpStream,
    state: &Arc<RwLock<DashboardPayload>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(&stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }

    let mut content_length: usize = 0;
    let mut header_line = String::new();
    loop {
        header_line.clear();
        let n = reader.read_line(&mut header_line)?;
        if n == 0 || header_line == "\r\n" || header_line == "\n" {
            break;
        }
        if let Some((name, val)) = header_line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = val.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");

    debug!("HTTP {method} {path}");

    if method == "POST" && path == "/api/analyze" {
        if content_length == 0 {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                r#"{"error":"Empty request body."}"#,
                false,
            );
        }
        if content_length > MAX_UPLOAD_BYTES {
            return write_response(
                &mut stream,
                "413 Payload Too Large",
                "application/json; charset=utf-8",
                r#"{"error":"Uploaded CSV exceeds 25 MiB limit."}"#,
                false,
            );
        }

        let mut body = vec![0u8; content_length];
        reader.read_exact(&mut body)?;

        return match process_uploaded_csv(&body) {
            Ok(new_payload) => {
                let json =
                    serde_json::to_string_pretty(&new_payload).unwrap_or_else(|_| "{}".to_string());
                if let Ok(mut guard) = state.write() {
                    *guard = new_payload;
                }
                write_response(
                    &mut stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    &json,
                    false,
                )
            }
            Err(err_msg) => {
                let err_json = serde_json::json!({ "error": err_msg }).to_string();
                write_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    &err_json,
                    false,
                )
            }
        };
    }

    if method != "GET" && method != "HEAD" {
        return write_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            "Method Not Allowed\n",
            false,
        );
    }

    let head_only = method == "HEAD";
    let snapshot = state
        .read()
        .map_err(|_| std::io::Error::other("state lock poisoned"))?
        .clone();

    match path {
        "/" | "/index.html" => match render_dashboard_html(&snapshot) {
            Ok(html) => write_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                &html,
                head_only,
            ),
            Err(err) => write_response(
                &mut stream,
                "500 Internal Server Error",
                "text/plain; charset=utf-8",
                &format!("Failed to render dashboard: {err}\n"),
                head_only,
            ),
        },
        "/api/report" => match snapshot.report.to_json_pretty() {
            Ok(json) => write_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                &json,
                head_only,
            ),
            Err(err) => write_response(
                &mut stream,
                "500 Internal Server Error",
                "text/plain; charset=utf-8",
                &format!("Failed to serialize report: {err}\n"),
                head_only,
            ),
        },
        "/api/dashboard" => match serde_json::to_string_pretty(&snapshot) {
            Ok(json) => write_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                &json,
                head_only,
            ),
            Err(err) => write_response(
                &mut stream,
                "500 Internal Server Error",
                "text/plain; charset=utf-8",
                &format!("Failed to serialize dashboard payload: {err}\n"),
                head_only,
            ),
        },
        _ => write_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            "Not Found\n",
            head_only,
        ),
    }
}

struct TempUploadGuard(PathBuf);

impl Drop for TempUploadGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn process_uploaded_csv(body: &[u8]) -> std::result::Result<DashboardPayload, String> {
    let req: AnalyzeUploadRequest =
        serde_json::from_slice(body).map_err(|e| format!("Invalid upload JSON payload: {e}"))?;

    let raw_name = req.filename.as_deref().unwrap_or("uploaded.csv").trim();
    let sanitized_name: String = Path::new(raw_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("uploaded.csv")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let display_name = if sanitized_name.is_empty() {
        "uploaded.csv".to_string()
    } else {
        sanitized_name
    };

    let id = UPLOAD_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!(
        "rusta_upload_{}_{}_{}",
        std::process::id(),
        id,
        display_name
    ));

    let guard = TempUploadGuard(tmp_path.clone());
    {
        let mut f =
            File::create(&guard.0).map_err(|e| format!("Failed to stage uploaded CSV: {e}"))?;
        f.write_all(req.csv.as_bytes())
            .map_err(|e| format!("Failed to write uploaded CSV: {e}"))?;
    }

    let options = AnalyzeOptions::default();
    let mut report = analyze_file(&guard.0, &options).map_err(|e| e.to_string())?;
    report.dataset = display_name;
    let preview = build_preview(&guard.0, options.delimiter, &report).map_err(|e| e.to_string())?;

    Ok(DashboardPayload { report, preview })
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
    head_only: bool,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !head_only {
        stream.write_all(body.as_bytes())?;
    }
    stream.flush()
}

/// Renders the self-contained interactive RUSTA workbench HTML page.
pub fn render_dashboard_html(payload: &DashboardPayload) -> Result<String> {
    let raw_json = serde_json::to_string(payload)?;
    let safe_json = raw_json.replace("</", "<\\/");
    Ok(DASHBOARD_TEMPLATE.replace("__RUSTA_PAYLOAD_JSON__", &safe_json))
}

const DASHBOARD_TEMPLATE: &str = r##"<!DOCTYPE html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>RUSTA — Data Profiling Workbench</title>
  <style>
    :root, [data-theme="dark"] {
      --bg: #0c0a09;
      --bg-elevated: #14110f;
      --panel: #1a1512;
      --panel-hover: #241d18;
      --border: #2e251f;
      --border-strong: #44362d;
      --text: #faf7f5;
      --text-soft: #d6cfc9;
      --muted: #9c8f84;
      --accent: #f97316;
      --accent-soft: rgba(249, 115, 22, 0.16);
      --indigo: #fb923c;
      --ok: #22c55e;
      --ok-soft: rgba(34, 197, 94, 0.14);
      --warn: #fbbf24;
      --warn-soft: rgba(251, 191, 36, 0.15);
      --high: #f43f5e;
      --high-soft: rgba(244, 63, 94, 0.16);
      --info: #fb923c;
      --info-soft: rgba(251, 146, 60, 0.15);
      --shadow: 0 12px 32px rgba(0, 0, 0, 0.42);
      --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    }
    [data-theme="light"] {
      --bg: #faf7f4;
      --bg-elevated: #ffffff;
      --panel: #ffffff;
      --panel-hover: #f6f0ea;
      --border: #e7ddd3;
      --border-strong: #d4c5b7;
      --text: #1c1917;
      --text-soft: #44403c;
      --muted: #78716c;
      --accent: #ea580c;
      --accent-soft: rgba(234, 88, 12, 0.11);
      --indigo: #c2410c;
      --ok: #16a34a;
      --ok-soft: rgba(22, 163, 74, 0.12);
      --warn: #d97706;
      --warn-soft: rgba(217, 119, 6, 0.12);
      --high: #e11d48;
      --high-soft: rgba(225, 29, 72, 0.12);
      --info: #c2410c;
      --info-soft: rgba(194, 65, 12, 0.10);
      --shadow: 0 10px 24px rgba(28, 25, 23, 0.06);
    }
    * { box-sizing: border-box; }
    html, body { margin: 0; padding: 0; }
    body {
      font-family: Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      background:
        radial-gradient(1200px 420px at 15% -5%, rgba(249, 115, 22, 0.13), transparent 60%),
        radial-gradient(900px 360px at 85% -8%, rgba(245, 158, 11, 0.10), transparent 60%),
        var(--bg);
      color: var(--text);
      line-height: 1.5;
      min-height: 100vh;
    }
    .shell {
      max-width: 1360px;
      margin: 0 auto;
      padding: 18px 24px 56px;
    }
    .topbar {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      gap: 14px;
      padding: 14px 18px;
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 14px;
      box-shadow: var(--shadow);
    }
    .brand {
      display: flex;
      align-items: center;
      gap: 14px;
    }
    .logo {
      width: 40px;
      height: 40px;
      border-radius: 10px;
      background: linear-gradient(135deg, #f97316, #c2410c);
      display: grid;
      place-items: center;
      font-weight: 800;
      font-size: 1.05rem;
      color: #fff;
      letter-spacing: 0.04em;
      flex-shrink: 0;
    }
    .brand-title {
      font-size: 1.12rem;
      font-weight: 700;
      letter-spacing: 0.02em;
      display: flex;
      align-items: center;
      gap: 8px;
      flex-wrap: wrap;
    }
    .pill {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      font-size: 0.74rem;
      font-weight: 600;
      padding: 2px 9px;
      border-radius: 999px;
      border: 1px solid var(--border);
      background: var(--bg-elevated);
      color: var(--text-soft);
    }
    .brand-sub {
      color: var(--muted);
      font-size: 0.83rem;
      margin-top: 2px;
    }
    .toolbar {
      display: flex;
      align-items: center;
      gap: 8px;
      flex-wrap: wrap;
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      background: var(--bg-elevated);
      color: var(--text);
      border: 1px solid var(--border);
      padding: 8px 13px;
      border-radius: 9px;
      font-size: 0.84rem;
      font-weight: 600;
      cursor: pointer;
      text-decoration: none;
      transition: border-color 0.15s, background 0.15s, transform 0.1s;
    }
    .btn:hover { border-color: var(--accent); color: var(--accent); }
    .btn-primary {
      background: linear-gradient(135deg, #f97316, #c2410c);
      color: #fff;
      border-color: transparent;
    }
    .btn-primary:hover { color: #fff; filter: brightness(1.06); }
    .tabs {
      display: flex;
      gap: 6px;
      margin: 18px 0 20px;
      padding: 5px;
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 12px;
      overflow-x: auto;
    }
    .tab-btn {
      background: transparent;
      color: var(--muted);
      border: none;
      padding: 9px 15px;
      border-radius: 8px;
      font-size: 0.86rem;
      font-weight: 600;
      cursor: pointer;
      white-space: nowrap;
      transition: background 0.15s, color 0.15s;
    }
    .tab-btn:hover { color: var(--text); background: var(--panel-hover); }
    .tab-btn.active {
      background: var(--accent-soft);
      color: var(--accent);
      box-shadow: inset 0 0 0 1px rgba(249, 115, 22, 0.40);
    }
    .tab-panel { display: none; }
    .tab-panel.active { display: block; animation: fadeIn 0.18s ease-out; }
    @keyframes fadeIn { from { opacity: 0; transform: translateY(3px); } to { opacity: 1; transform: none; } }

    .grid-4 {
      display: grid;
      grid-template-columns: repeat(4, minmax(0, 1fr));
      gap: 14px;
      margin-bottom: 18px;
    }
    .grid-2 {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 16px;
      margin-bottom: 18px;
    }
    .grid-hero {
      display: grid;
      grid-template-columns: 360px 1fr;
      gap: 16px;
      margin-bottom: 18px;
    }
    @media (max-width: 1080px) {
      .grid-4 { grid-template-columns: repeat(2, minmax(0, 1fr)); }
      .grid-hero, .grid-2 { grid-template-columns: 1fr; }
    }
    @media (max-width: 600px) {
      .grid-4 { grid-template-columns: 1fr; }
    }

    .card {
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 14px;
      padding: 18px 20px;
      box-shadow: var(--shadow);
    }
    .card-header {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      margin-bottom: 14px;
      flex-wrap: wrap;
    }
    .card-title {
      font-size: 0.96rem;
      font-weight: 700;
      margin: 0;
    }
    .card-sub {
      font-size: 0.8rem;
      color: var(--muted);
    }
    .kpi-label {
      color: var(--muted);
      font-size: 0.76rem;
      font-weight: 700;
      text-transform: uppercase;
      letter-spacing: 0.06em;
    }
    .kpi-value {
      font-size: 1.9rem;
      font-weight: 800;
      margin: 6px 0 4px;
      font-variant-numeric: tabular-nums;
    }
    .kpi-foot {
      font-size: 0.82rem;
      color: var(--muted);
      display: flex;
      justify-content: space-between;
      align-items: center;
    }
    .progress-track {
      height: 6px;
      background: var(--bg-elevated);
      border: 1px solid var(--border);
      border-radius: 999px;
      overflow: hidden;
      margin-top: 10px;
    }
    .progress-fill { height: 100%; border-radius: 999px; }

    .gauge-wrap {
      display: flex;
      align-items: center;
      gap: 18px;
    }
    .waterfall-row {
      display: grid;
      grid-template-columns: 140px 1fr 64px;
      align-items: center;
      gap: 10px;
      font-size: 0.82rem;
      margin: 8px 0;
    }
    .wf-track {
      height: 9px;
      background: var(--bg-elevated);
      border-radius: 999px;
      overflow: hidden;
      border: 1px solid var(--border);
    }
    .wf-fill { height: 100%; border-radius: 999px; }

    .badge {
      display: inline-flex;
      align-items: center;
      padding: 2px 8px;
      border-radius: 999px;
      font-size: 0.72rem;
      font-weight: 700;
      text-transform: uppercase;
      letter-spacing: 0.04em;
    }
    .sev-high { background: var(--high-soft); color: #fda4af; border: 1px solid rgba(244, 63, 94, 0.35); }
    .sev-warning { background: var(--warn-soft); color: #fde68a; border: 1px solid rgba(251, 191, 36, 0.35); }
    .sev-info { background: var(--info-soft); color: #fdba74; border: 1px solid rgba(251, 146, 60, 0.35); }
    [data-theme="light"] .sev-high { color: var(--high); }
    [data-theme="light"] .sev-warning { color: var(--warn); }
    [data-theme="light"] .sev-info { color: var(--info); }

    .type-Integer { background: rgba(249, 115, 22, 0.15); color: var(--accent); border: 1px solid rgba(249, 115, 22, 0.38); }
    .type-Float { background: rgba(251, 191, 36, 0.15); color: var(--warn); border: 1px solid rgba(251, 191, 36, 0.38); }
    .type-Boolean { background: rgba(34, 197, 94, 0.15); color: var(--ok); border: 1px solid rgba(34, 197, 94, 0.35); }
    .type-Date { background: rgba(251, 113, 133, 0.15); color: #fb7185; border: 1px solid rgba(251, 113, 133, 0.35); }
    .type-Text { background: rgba(168, 162, 158, 0.16); color: var(--text-soft); border: 1px solid var(--border); }
    .type-Empty { background: var(--high-soft); color: var(--high); border: 1px solid rgba(244, 63, 94, 0.35); }

    .chip-group { display: flex; gap: 6px; flex-wrap: wrap; }
    .chip {
      background: var(--bg-elevated);
      color: var(--muted);
      border: 1px solid var(--border);
      border-radius: 999px;
      padding: 4px 11px;
      font-size: 0.78rem;
      font-weight: 600;
      cursor: pointer;
    }
    .chip.active {
      background: var(--accent-soft);
      color: var(--accent);
      border-color: rgba(249, 115, 22, 0.45);
    }

    .warn-list { display: flex; flex-direction: column; gap: 8px; }
    .warn-row {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      padding: 10px 12px;
      border-radius: 10px;
      background: var(--bg-elevated);
      border: 1px solid var(--border);
      font-size: 0.87rem;
    }
    .warn-left { display: flex; align-items: center; gap: 10px; }
    .link-btn {
      background: none;
      border: none;
      color: var(--accent);
      font-weight: 600;
      font-size: 0.8rem;
      cursor: pointer;
      white-space: nowrap;
    }
    .link-btn:hover { text-decoration: underline; }

    .completeness-row {
      display: grid;
      grid-template-columns: 150px 1fr 78px;
      align-items: center;
      gap: 10px;
      padding: 6px 8px;
      border-radius: 8px;
      cursor: pointer;
      font-size: 0.84rem;
    }
    .completeness-row:hover { background: var(--panel-hover); }
    .stack-bar {
      height: 10px;
      border-radius: 999px;
      overflow: hidden;
      display: flex;
      background: var(--bg-elevated);
      border: 1px solid var(--border);
    }
    .sb-valid { background: var(--ok); }
    .sb-inconsistent { background: var(--warn); }
    .sb-missing { background: var(--high); opacity: 0.75; }

    .split-view {
      display: grid;
      grid-template-columns: 300px 1fr;
      gap: 16px;
      align-items: start;
    }
    @media (max-width: 960px) { .split-view { grid-template-columns: 1fr; } }
    .col-sidebar {
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 14px;
      padding: 12px;
      max-height: 760px;
      overflow-y: auto;
    }
    .input {
      width: 100%;
      background: var(--bg-elevated);
      color: var(--text);
      border: 1px solid var(--border);
      border-radius: 9px;
      padding: 8px 12px;
      font-size: 0.85rem;
      outline: none;
    }
    .input:focus { border-color: var(--accent); }
    .col-nav-item {
      width: 100%;
      text-align: left;
      background: transparent;
      border: 1px solid transparent;
      border-radius: 10px;
      padding: 10px 12px;
      margin-top: 6px;
      cursor: pointer;
      color: var(--text);
      display: flex;
      flex-direction: column;
      gap: 5px;
    }
    .col-nav-item:hover { background: var(--panel-hover); }
    .col-nav-item.active {
      background: var(--accent-soft);
      border-color: rgba(249, 115, 22, 0.45);
    }
    .col-nav-top {
      display: flex;
      justify-content: space-between;
      align-items: center;
      gap: 6px;
      font-weight: 600;
      font-size: 0.88rem;
    }
    .col-nav-meta {
      display: flex;
      justify-content: space-between;
      font-size: 0.76rem;
      color: var(--muted);
    }

    .stat-grid {
      display: grid;
      grid-template-columns: repeat(auto-fit, minmax(145px, 1fr));
      gap: 10px;
      margin: 14px 0 18px;
    }
    .mini-stat {
      background: var(--bg-elevated);
      border: 1px solid var(--border);
      border-radius: 10px;
      padding: 10px 12px;
    }
    .mini-stat .lbl { font-size: 0.74rem; color: var(--muted); text-transform: uppercase; }
    .mini-stat .val { font-size: 1.08rem; font-weight: 700; margin-top: 2px; font-variant-numeric: tabular-nums; }

    .chart-box {
      background: var(--bg-elevated);
      border: 1px solid var(--border);
      border-radius: 12px;
      padding: 14px 16px;
      margin-bottom: 16px;
      position: relative;
    }
    .chart-tooltip {
      position: fixed;
      pointer-events: none;
      z-index: 999;
      background: #14110f;
      color: #faf7f5;
      border: 1px solid #f97316;
      padding: 6px 10px;
      border-radius: 8px;
      font-size: 0.78rem;
      box-shadow: 0 8px 24px rgba(0, 0, 0, 0.45);
      display: none;
    }

    .table-wrap {
      overflow-x: auto;
      border: 1px solid var(--border);
      border-radius: 12px;
      background: var(--bg-elevated);
    }
    table.data-table {
      width: 100%;
      border-collapse: collapse;
      font-size: 0.84rem;
    }
    table.data-table th, table.data-table td {
      padding: 10px 12px;
      border-bottom: 1px solid var(--border);
      text-align: left;
      white-space: nowrap;
    }
    table.data-table th {
      background: var(--panel);
      color: var(--muted);
      font-size: 0.75rem;
      text-transform: uppercase;
      letter-spacing: 0.05em;
      user-select: none;
    }
    table.data-table th.sortable { cursor: pointer; }
    table.data-table th.sortable:hover { color: var(--accent); }
    table.data-table tbody tr:hover { background: var(--panel-hover); }

    .cell-missing {
      background: var(--warn-soft);
      color: var(--warn);
      font-style: italic;
      font-size: 0.76rem;
    }
    .cell-bad {
      background: var(--high-soft);
      color: var(--high);
      font-weight: 600;
      box-shadow: inset 0 0 0 1px rgba(239, 68, 68, 0.45);
    }
    .row-dup {
      background: rgba(249, 115, 22, 0.06);
    }

    pre.json-view {
      margin: 0;
      padding: 16px;
      background: var(--bg-elevated);
      border: 1px solid var(--border);
      border-radius: 12px;
      font-family: var(--mono);
      font-size: 0.82rem;
      line-height: 1.55;
      overflow: auto;
      max-height: 680px;
      color: var(--text-soft);
    }

    .drop-overlay {
      position: fixed;
      inset: 0;
      background: rgba(12, 10, 9, 0.85);
      backdrop-filter: blur(4px);
      z-index: 1000;
      display: none;
      place-items: center;
    }
    .drop-overlay.active { display: grid; }
    .drop-card {
      border: 2px dashed var(--accent);
      background: var(--panel);
      padding: 42px 56px;
      border-radius: 18px;
      text-align: center;
    }
    .toast {
      position: fixed;
      bottom: 20px;
      right: 20px;
      z-index: 1001;
      background: var(--panel);
      border: 1px solid var(--accent);
      color: var(--text);
      padding: 10px 16px;
      border-radius: 10px;
      box-shadow: var(--shadow);
      font-size: 0.85rem;
      display: none;
    }
    .toast.error { border-color: var(--high); color: #fecaca; }
    @media print {
      .toolbar, .tabs, #dropOverlay, #toast, #tooltip { display: none !important; }
      .tab-panel { display: block !important; margin-bottom: 24px; }
    }
  </style>
</head>
<body>
  <div class="shell">
    <header class="topbar">
      <div class="brand">
        <div class="logo">R</div>
        <div>
          <div class="brand-title">
            <span>RUSTA Workbench</span>
            <span class="pill" id="datasetPill">dataset.csv</span>
            <span class="pill" id="versionPill">v0.1.0</span>
          </div>
          <div class="brand-sub" id="subtitle">Explore data. Expose quality. Build confidence.</div>
        </div>
      </div>
      <div class="toolbar">
        <input type="file" id="csvFileInput" accept=".csv,.tsv,.txt,text/csv" hidden />
        <button class="btn btn-primary" id="uploadBtn" type="button">Upload CSV</button>
        <button class="btn" id="downloadJsonBtn" type="button">Export JSON</button>
        <button class="btn" id="printBtn" type="button">Print</button>
        <button class="btn" id="themeBtn" type="button">Light Mode</button>
      </div>
    </header>

    <nav class="tabs" role="tablist">
      <button class="tab-btn active" data-tab="overview">Overview</button>
      <button class="tab-btn" data-tab="columns">Column Deep-Dive</button>
      <button class="tab-btn" data-tab="schema">Schema Matrix</button>
      <button class="tab-btn" data-tab="explorer">Data Explorer</button>
      <button class="tab-btn" data-tab="json">JSON Inspector</button>
    </nav>

    <section class="tab-panel active" id="tab-overview">
      <div class="grid-4" id="kpiGrid"></div>

      <div class="grid-hero">
        <div class="card">
          <div class="card-header">
            <h2 class="card-title">Data Quality Index</h2>
            <span class="card-sub">Heuristic 0–100</span>
          </div>
          <div id="qualityGauge"></div>
          <div id="penaltyWaterfall" style="margin-top:16px;"></div>
          <div id="formulaText" style="margin-top:12px;font-size:0.75rem;color:var(--muted);font-family:var(--mono);word-break:break-word;"></div>
        </div>

        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Column Health & Completeness</h2>
              <div class="card-sub">Click any column to inspect distributions and outliers</div>
            </div>
            <div class="chip-group">
              <span class="pill"><span style="width:8px;height:8px;border-radius:50%;background:var(--ok);display:inline-block;"></span>Valid</span>
              <span class="pill"><span style="width:8px;height:8px;border-radius:50%;background:var(--warn);display:inline-block;"></span>Inconsistent</span>
              <span class="pill"><span style="width:8px;height:8px;border-radius:50%;background:var(--high);display:inline-block;"></span>Missing</span>
            </div>
          </div>
          <div id="completenessList"></div>
        </div>
      </div>

      <div class="grid-2">
        <div class="card">
          <div class="card-header">
            <h2 class="card-title">Schema Type Composition</h2>
            <span class="card-sub" id="typeCountSummary"></span>
          </div>
          <div id="typeDonut"></div>
        </div>

        <div class="card">
          <div class="card-header">
            <h2 class="card-title">Data Quality Warnings</h2>
            <div class="chip-group" id="warnFilters">
              <button class="chip active" data-sev="all">All</button>
              <button class="chip" data-sev="high">High</button>
              <button class="chip" data-sev="warning">Warning</button>
              <button class="chip" data-sev="info">Info</button>
            </div>
          </div>
          <div class="warn-list" id="warnList"></div>
        </div>
      </div>
    </section>

    <section class="tab-panel" id="tab-columns">
      <div class="split-view">
        <aside class="col-sidebar">
          <input class="input" id="sidebarSearch" type="search" placeholder="Search columns…" />
          <div id="colNavList"></div>
        </aside>
        <div class="card" id="colDetailPane"></div>
      </div>
    </section>

    <section class="tab-panel" id="tab-schema">
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Schema & Profiling Matrix</h2>
            <div class="card-sub">Click any column header to sort; click a row to jump to Column Deep-Dive</div>
          </div>
          <div style="display:flex;gap:10px;align-items:center;flex-wrap:wrap;">
            <div class="chip-group" id="schemaTypeFilters"></div>
            <input class="input" id="schemaSearch" style="width:210px;" type="search" placeholder="Filter columns…" />
          </div>
        </div>
        <div class="table-wrap" id="schemaTableWrap"></div>
      </div>
    </section>

    <section class="tab-panel" id="tab-explorer">
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Sample Data & Anomaly Explorer</h2>
            <div class="card-sub" id="previewSubtitle">Showing sample rows</div>
          </div>
          <div style="display:flex;gap:10px;align-items:center;flex-wrap:wrap;">
            <label class="pill" style="cursor:pointer;">
              <input type="checkbox" id="anomaliesOnly" style="margin:0;" />
              Flagged Rows Only
            </label>
            <input class="input" id="previewSearch" style="width:220px;" type="search" placeholder="Search cell values…" />
          </div>
        </div>
        <div class="table-wrap" id="previewTableWrap"></div>
      </div>
    </section>

    <section class="tab-panel" id="tab-json">
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Raw JSON Report</h2>
            <div class="card-sub">Matches CLI output from <code style="font-family:var(--mono);">rusta analyze --format json</code></div>
          </div>
          <div style="display:flex;gap:8px;align-items:center;">
            <input class="input" id="jsonSearch" style="width:200px;" type="search" placeholder="Filter JSON lines…" />
            <button class="btn" id="copyJsonBtn" type="button">Copy JSON</button>
          </div>
        </div>
        <pre class="json-view" id="jsonView"></pre>
      </div>
    </section>
  </div>

  <div class="drop-overlay" id="dropOverlay">
    <div class="drop-card">
      <h2 style="margin:0 0 6px;">Drop CSV to Profile Live</h2>
      <p style="margin:0;color:var(--muted);">RUSTA will analyze the dataset using the Rust profiling engine.</p>
    </div>
  </div>
  <div class="toast" id="toast"></div>
  <div class="chart-tooltip" id="tooltip"></div>

  <script>
    let PAYLOAD = __RUSTA_PAYLOAD_JSON__;
    let selectedColumnIdx = 0;
    let warnFilter = "all";
    let schemaSort = { key: "index", dir: 1 };
    let schemaTypeFilter = "all";

    const TYPE_COLORS = {
      Integer: "#f97316",
      Float: "#fbbf24",
      Boolean: "#22c55e",
      Date: "#fb7185",
      Text: "#a8a29e",
      Empty: "#f43f5e"
    };

    function escapeHtml(v) {
      return String(v)
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;")
        .replace(/'/g, "&#39;");
    }

    function fmtInt(n) {
      return Number(n || 0).toLocaleString("en-US");
    }

    function fmtFloat(n) {
      if (typeof n !== "number" || !isFinite(n)) return String(n);
      return Number(n.toFixed(4)).toString();
    }

    function showToast(msg, isError = false) {
      const el = document.getElementById("toast");
      el.textContent = msg;
      el.className = isError ? "toast error" : "toast";
      el.style.display = "block";
      clearTimeout(el._timer);
      el._timer = setTimeout(() => { el.style.display = "none"; }, 3600);
    }

    function switchTab(tabName) {
      document.querySelectorAll(".tab-btn").forEach((b) => {
        b.classList.toggle("active", b.dataset.tab === tabName);
      });
      document.querySelectorAll(".tab-panel").forEach((p) => {
        p.classList.toggle("active", p.id === `tab-${tabName}`);
      });
    }

    function openColumnDeepDive(idx) {
      selectedColumnIdx = idx;
      switchTab("columns");
      renderColumnsTab();
    }

    function renderAll() {
      const r = PAYLOAD.report;
      const ov = r.overview;
      if (selectedColumnIdx >= r.columns.length) selectedColumnIdx = 0;

      document.getElementById("datasetPill").textContent = r.dataset;
      document.getElementById("versionPill").textContent = `v${r.version}`;
      document.getElementById("subtitle").textContent =
        `Dataset: ${r.dataset} · Delimiter: "${ov.delimiter}" · ${fmtInt(ov.total_rows)} rows × ${fmtInt(ov.total_columns)} columns`;

      renderOverview();
      renderColumnsTab();
      renderSchemaTab();
      renderExplorerTab();
      renderJsonTab();
    }

    function renderOverview() {
      const r = PAYLOAD.report;
      const ov = r.overview;
      const qb = r.quality_breakdown;

      const totalCells = ov.total_rows * ov.total_columns;
      const totalMissing = r.columns.reduce((acc, c) => acc + c.missing_values, 0);
      const missingRate = totalCells > 0 ? (totalMissing / totalCells) * 100 : 0;
      const uniqueRows = Math.max(0, ov.total_rows - ov.duplicate_rows);
      const uniqueRowPct = ov.total_rows > 0 ? (uniqueRows / ov.total_rows) * 100 : 100;
      const structuredCols = r.columns.filter((c) => ["Integer", "Float", "Boolean", "Date"].includes(c.detected_type)).length;
      const scoreColor = ov.data_quality_score >= 85 ? "var(--ok)" : ov.data_quality_score >= 60 ? "var(--warn)" : "var(--high)";

      document.getElementById("kpiGrid").innerHTML = `
        <div class="card">
          <div class="kpi-label">Total Rows</div>
          <div class="kpi-value">${fmtInt(ov.total_rows)}</div>
          <div class="kpi-foot"><span>${fmtInt(uniqueRows)} unique</span><span>${fmtFloat(uniqueRowPct)}%</span></div>
          <div class="progress-track"><div class="progress-fill" style="width:${uniqueRowPct}%;background:var(--accent);"></div></div>
        </div>
        <div class="card">
          <div class="kpi-label">Total Columns</div>
          <div class="kpi-value">${fmtInt(ov.total_columns)}</div>
          <div class="kpi-foot"><span>${structuredCols} typed / ${ov.total_columns - structuredCols} text</span><span>delim "${escapeHtml(ov.delimiter)}"</span></div>
          <div class="progress-track"><div class="progress-fill" style="width:${ov.total_columns ? (structuredCols / ov.total_columns) * 100 : 0}%;background:var(--indigo);"></div></div>
        </div>
        <div class="card">
          <div class="kpi-label">Missing Cells</div>
          <div class="kpi-value">${fmtInt(totalMissing)}</div>
          <div class="kpi-foot"><span>out of ${fmtInt(totalCells)} cells</span><span>${fmtFloat(missingRate)}%</span></div>
          <div class="progress-track"><div class="progress-fill" style="width:${Math.min(100, missingRate)}%;background:var(--warn);"></div></div>
        </div>
        <div class="card">
          <div class="kpi-label">Quality Score</div>
          <div class="kpi-value" style="color:${scoreColor}">${ov.data_quality_score}<span style="font-size:1rem;color:var(--muted);">/100</span></div>
          <div class="kpi-foot"><span>${ov.duplicate_rows} duplicate rows</span><span>${r.warnings.length} warnings</span></div>
          <div class="progress-track"><div class="progress-fill" style="width:${ov.data_quality_score}%;background:${scoreColor};"></div></div>
        </div>
      `;

      // SVG radial gauge
      const radius = 48;
      const circ = 2 * Math.PI * radius;
      const offset = circ * (1 - ov.data_quality_score / 100);
      const tier = ov.data_quality_score >= 85 ? "Healthy Dataset" : ov.data_quality_score >= 60 ? "Needs Review" : "Critical Issues";
      document.getElementById("qualityGauge").innerHTML = `
        <div class="gauge-wrap">
          <svg width="122" height="122" viewBox="0 0 120 120" aria-label="Quality Score Gauge">
            <circle cx="60" cy="60" r="${radius}" fill="none" stroke="var(--border)" stroke-width="10" />
            <circle cx="60" cy="60" r="${radius}" fill="none" stroke="${scoreColor}" stroke-width="10"
              stroke-linecap="round" stroke-dasharray="${circ}" stroke-dashoffset="${offset}"
              transform="rotate(-90 60 60)" />
            <text x="60" y="57" text-anchor="middle" fill="var(--text)" font-size="24" font-weight="800">${ov.data_quality_score}</text>
            <text x="60" y="75" text-anchor="middle" fill="var(--muted)" font-size="11">/ 100</text>
          </svg>
          <div>
            <div style="font-weight:700;font-size:1.02rem;color:${scoreColor};">${tier}</div>
            <div style="font-size:0.82rem;color:var(--muted);margin-top:4px;">
              Total deduction: <strong>-${fmtFloat(100 - ov.data_quality_score)} pts</strong><br/>
              Duplicate rows: ${fmtInt(ov.duplicate_rows)} (${fmtFloat(ov.duplicate_percentage)}%)
            </div>
          </div>
        </div>
      `;

      const penalties = [
        { label: "Missing Values (40%)", val: qb.missing_penalty, max: 40, color: "var(--warn)" },
        { label: "Duplicates (25%)", val: qb.duplicate_penalty, max: 25, color: "var(--info)" },
        { label: "Invalid Values (20%)", val: qb.inconsistency_penalty, max: 20, color: "var(--high)" },
        { label: "Type Consistency (15%)", val: qb.type_consistency_penalty, max: 15, color: "var(--indigo)" }
      ];
      document.getElementById("penaltyWaterfall").innerHTML = penalties.map((p) => {
        const w = Math.min(100, (p.val / p.max) * 100);
        return `
          <div class="waterfall-row">
            <span style="color:var(--text-soft);">${p.label}</span>
            <div class="wf-track"><div class="wf-fill" style="width:${w}%;background:${p.color};"></div></div>
            <span style="text-align:right;font-family:var(--mono);color:var(--muted);">-${fmtFloat(p.val)}</span>
          </div>
        `;
      }).join("");
      document.getElementById("formulaText").textContent = qb.formula;

      // Completeness matrix
      document.getElementById("completenessList").innerHTML = r.columns.map((col) => {
        const missPct = col.missing_percentage;
        const nonMissPct = Math.max(0, 100 - missPct);
        const inconPct = nonMissPct * ((100 - col.type_consistency_percentage) / 100);
        const validPct = Math.max(0, nonMissPct - inconPct);
        return `
          <div class="completeness-row" onclick="openColumnDeepDive(${col.index})">
            <span style="font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" title="${escapeHtml(col.name)}">${escapeHtml(col.name)}</span>
            <div class="stack-bar" title="Valid ${fmtFloat(validPct)}% · Inconsistent ${fmtFloat(inconPct)}% · Missing ${fmtFloat(missPct)}%">
              <div class="sb-valid" style="width:${validPct}%"></div>
              <div class="sb-inconsistent" style="width:${inconPct}%"></div>
              <div class="sb-missing" style="width:${missPct}%"></div>
            </div>
            <span style="text-align:right;font-family:var(--mono);font-size:0.78rem;color:var(--muted);">${fmtFloat(validPct)}% ok</span>
          </div>
        `;
      }).join("");

      // Type Donut
      const counts = {};
      r.columns.forEach((c) => { counts[c.detected_type] = (counts[c.detected_type] || 0) + 1; });
      const entries = Object.entries(counts).sort((a, b) => b[1] - a[1]);
      document.getElementById("typeCountSummary").textContent = `${entries.length} distinct types`;

      const dr = 44;
      const dCirc = 2 * Math.PI * dr;
      let acc = 0;
      const arcs = entries.map(([t, cnt]) => {
        const frac = cnt / Math.max(1, r.columns.length);
        const dash = frac * dCirc;
        const gap = dCirc - dash;
        const rot = -90 + acc * 360;
        acc += frac;
        const color = TYPE_COLORS[t] || "#94a3b8";
        return `<circle cx="60" cy="60" r="${dr}" fill="none" stroke="${color}" stroke-width="14"
          stroke-dasharray="${dash} ${gap}" transform="rotate(${rot} 60 60)" />`;
      }).join("");

      const legend = entries.map(([t, cnt]) => `
        <div style="display:flex;justify-content:space-between;align-items:center;gap:14px;font-size:0.84rem;margin:5px 0;">
          <span style="display:flex;align-items:center;gap:8px;">
            <span style="width:10px;height:10px;border-radius:3px;background:${TYPE_COLORS[t] || "#94a3b8"};display:inline-block;"></span>
            ${escapeHtml(t)}
          </span>
          <strong style="font-variant-numeric:tabular-nums;">${cnt}</strong>
        </div>
      `).join("");

      document.getElementById("typeDonut").innerHTML = `
        <div style="display:flex;align-items:center;gap:28px;flex-wrap:wrap;">
          <svg width="130" height="130" viewBox="0 0 120 120">
            <circle cx="60" cy="60" r="${dr}" fill="none" stroke="var(--border)" stroke-width="14" />
            ${arcs}
            <text x="60" y="57" text-anchor="middle" fill="var(--text)" font-size="20" font-weight="800">${r.columns.length}</text>
            <text x="60" y="73" text-anchor="middle" fill="var(--muted)" font-size="10">columns</text>
          </svg>
          <div style="flex:1;min-width:170px;">${legend}</div>
        </div>
      `;

      renderWarnings();
    }

    function renderWarnings() {
      const r = PAYLOAD.report;
      const list = r.warnings.filter((w) => warnFilter === "all" || w.severity === warnFilter);
      const container = document.getElementById("warnList");
      if (list.length === 0) {
        container.innerHTML = `<div class="warn-row"><div class="warn-left"><span class="badge sev-info">ok</span><span>No warnings match this filter.</span></div></div>`;
        return;
      }
      container.innerHTML = list.map((w) => {
        const cls = w.severity === "high" ? "sev-high" : w.severity === "warning" ? "sev-warning" : "sev-info";
        const col = w.column ? r.columns.find((c) => c.name === w.column) : null;
        const btn = col ? `<button class="link-btn" onclick="openColumnDeepDive(${col.index})">Inspect →</button>` : "";
        return `
          <div class="warn-row">
            <div class="warn-left">
              <span class="badge ${cls}">${escapeHtml(w.severity)}</span>
              <span>${escapeHtml(w.message)}</span>
            </div>
            ${btn}
          </div>
        `;
      }).join("");
    }

    function renderColumnsTab() {
      const r = PAYLOAD.report;
      const query = document.getElementById("sidebarSearch").value.trim().toLowerCase();
      const filtered = r.columns.filter((c) => c.name.toLowerCase().includes(query));

      document.getElementById("colNavList").innerHTML = filtered.map((col) => {
        const active = col.index === selectedColumnIdx ? "active" : "";
        const hasWarn = r.warnings.some((w) => w.column === col.name);
        return `
          <button class="col-nav-item ${active}" onclick="openColumnDeepDive(${col.index})">
            <div class="col-nav-top">
              <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${escapeHtml(col.name)}</span>
              <span class="badge type-${escapeHtml(col.detected_type)}">${escapeHtml(col.detected_type)}</span>
            </div>
            <div class="col-nav-meta">
              <span>Missing: ${fmtFloat(col.missing_percentage)}%</span>
              <span>${hasWarn ? "⚠ Warning" : "✓ Clean"}</span>
            </div>
          </button>
        `;
      }).join("");

      const col = r.columns[selectedColumnIdx];
      const pane = document.getElementById("colDetailPane");
      if (!col) {
        pane.innerHTML = `<p style="color:var(--muted);">No columns available.</p>`;
        return;
      }

      const colWarnings = r.warnings.filter((w) => w.column === col.name);
      const warnHtml = colWarnings.length
        ? `<div class="warn-list" style="margin-bottom:16px;">${colWarnings.map((w) => {
            const cls = w.severity === "high" ? "sev-high" : w.severity === "warning" ? "sev-warning" : "sev-info";
            return `<div class="warn-row"><div class="warn-left"><span class="badge ${cls}">${escapeHtml(w.severity)}</span><span>${escapeHtml(w.message)}</span></div></div>`;
          }).join("")}</div>`
        : "";

      let bodyHtml = "";
      if (col.numeric_stats) {
        const ns = col.numeric_stats;
        const cv = ns.mean !== 0 ? (Math.abs(ns.std_dev / ns.mean) * 100) : 0;
        bodyHtml = `
          <div class="stat-grid">
            <div class="mini-stat"><div class="lbl">Valid Count</div><div class="val">${fmtInt(ns.count)}</div></div>
            <div class="mini-stat"><div class="lbl">Mean</div><div class="val">${fmtFloat(ns.mean)}</div></div>
            <div class="mini-stat"><div class="lbl">Median (P50)</div><div class="val">${fmtFloat(ns.median)}</div></div>
            <div class="mini-stat"><div class="lbl">Std Dev</div><div class="val">${fmtFloat(ns.std_dev)}</div></div>
            <div class="mini-stat"><div class="lbl">Min</div><div class="val">${fmtFloat(ns.minimum)}</div></div>
            <div class="mini-stat"><div class="lbl">Q1 (P25)</div><div class="val">${fmtFloat(ns.q1)}</div></div>
            <div class="mini-stat"><div class="lbl">Q3 (P75)</div><div class="val">${fmtFloat(ns.q3)}</div></div>
            <div class="mini-stat"><div class="lbl">Max</div><div class="val">${fmtFloat(ns.maximum)}</div></div>
            <div class="mini-stat"><div class="lbl">IQR</div><div class="val">${fmtFloat(ns.iqr)}</div></div>
            <div class="mini-stat"><div class="lbl">IQR Outliers</div><div class="val" style="color:${ns.outlier_count ? "var(--warn)" : "var(--ok)"}">${fmtInt(ns.outlier_count)}</div></div>
            <div class="mini-stat"><div class="lbl">Sum</div><div class="val">${fmtFloat(ns.sum)}</div></div>
            <div class="mini-stat"><div class="lbl">Coeff. Var</div><div class="val">${fmtFloat(cv)}%</div></div>
          </div>
          <div class="chart-box">
            <div class="card-header" style="margin-bottom:8px;">
              <span class="card-title">Distribution Histogram</span>
              <span class="card-sub">Hover bars for bin range & count</span>
            </div>
            ${renderHistogramSvg(ns)}
          </div>
          <div class="chart-box">
            <div class="card-header" style="margin-bottom:8px;">
              <span class="card-title">Box-and-Whisker Summary</span>
              <span class="card-sub">Min · Q1 · Median · Mean (◆) · Q3 · Max</span>
            </div>
            ${renderBoxPlotSvg(ns)}
          </div>
        `;
      } else if (col.categorical_stats) {
        const cs = col.categorical_stats;
        const cardRatio = cs.total_non_missing > 0 ? (cs.unique_count / cs.total_non_missing) * 100 : 0;
        const freqRows = Object.entries(cs.frequency_distribution)
          .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
        bodyHtml = `
          <div class="stat-grid">
            <div class="mini-stat"><div class="lbl">Non-Missing</div><div class="val">${fmtInt(cs.total_non_missing)}</div></div>
            <div class="mini-stat"><div class="lbl">Unique Categories</div><div class="val">${fmtInt(cs.unique_count)}</div></div>
            <div class="mini-stat"><div class="lbl">Cardinality</div><div class="val">${fmtFloat(cardRatio)}%</div></div>
            <div class="mini-stat"><div class="lbl">Most Frequent</div><div class="val" style="font-size:0.95rem;">${cs.most_frequent ? `${escapeHtml(cs.most_frequent.value)} (${fmtInt(cs.most_frequent.count)})` : "—"}</div></div>
            <div class="mini-stat"><div class="lbl">Least Frequent</div><div class="val" style="font-size:0.95rem;">${cs.least_frequent ? `${escapeHtml(cs.least_frequent.value)} (${fmtInt(cs.least_frequent.count)})` : "—"}</div></div>
          </div>
          <div class="chart-box">
            <div class="card-header" style="margin-bottom:8px;">
              <span class="card-title">Top Categories & Cumulative Share</span>
              <span class="card-sub">Top ${Math.min(10, cs.top_values.length)} values</span>
            </div>
            ${renderParetoSvg(cs)}
          </div>
          <div class="table-wrap" style="max-height:300px;overflow-y:auto;">
            <table class="data-table">
              <thead><tr><th>Category Value</th><th>Count</th><th>Share</th></tr></thead>
              <tbody>
                ${freqRows.map(([val, cnt]) => {
                  const pct = cs.total_non_missing > 0 ? (cnt / cs.total_non_missing) * 100 : 0;
                  return `<tr><td>${escapeHtml(val)}</td><td>${fmtInt(cnt)}</td><td>${fmtFloat(pct)}%</td></tr>`;
                }).join("")}
              </tbody>
            </table>
          </div>
        `;
      } else {
        bodyHtml = `<p style="color:var(--muted);">This column contains only missing values.</p>`;
      }

      pane.innerHTML = `
        <div class="card-header">
          <div>
            <h2 class="card-title" style="font-size:1.2rem;">${escapeHtml(col.name)}</h2>
            <div class="card-sub">Column #${col.index + 1} · Missing: ${fmtInt(col.missing_values)} (${fmtFloat(col.missing_percentage)}%) · Type Consistency: ${fmtFloat(col.type_consistency_percentage)}%</div>
          </div>
          <span class="badge type-${escapeHtml(col.detected_type)}">${escapeHtml(col.detected_type)}</span>
        </div>
        ${warnHtml}
        ${bodyHtml}
      `;
      bindChartTooltips();
    }

    function renderHistogramSvg(ns) {
      const bins = ns.histogram || [];
      if (!bins.length) return `<div style="color:var(--muted);font-size:0.85rem;">No histogram data.</div>`;
      const W = 680, H = 200, padL = 38, padR = 14, padT = 14, padB = 34;
      const plotW = W - padL - padR;
      const plotH = H - padT - padB;
      const maxCount = Math.max(1, ...bins.map((b) => b.count));
      const barW = plotW / bins.length;

      const bars = bins.map((b, i) => {
        const h = (b.count / maxCount) * plotH;
        const x = padL + i * barW + 3;
        const y = padT + (plotH - h);
        const bw = Math.max(4, barW - 6);
        const pct = ns.count > 0 ? (b.count / ns.count) * 100 : 0;
        const tip = `[${fmtFloat(b.start)}, ${fmtFloat(b.end)}] — ${fmtInt(b.count)} rows (${fmtFloat(pct)}%)`;
        return `<rect class="has-tip" data-tip="${escapeHtml(tip)}" x="${x}" y="${y}" width="${bw}" height="${h}" rx="4" fill="url(#histGrad)" />`;
      }).join("");

      return `
        <svg viewBox="0 0 ${W} ${H}" style="width:100%;height:auto;display:block;">
          <defs>
            <linearGradient id="histGrad" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stop-color="#fb923c" />
              <stop offset="100%" stop-color="#ea580c" />
            </linearGradient>
          </defs>
          <line x1="${padL}" y1="${padT + plotH}" x2="${W - padR}" y2="${padT + plotH}" stroke="var(--border-strong)" />
          <line x1="${padL}" y1="${padT}" x2="${padL}" y2="${padT + plotH}" stroke="var(--border-strong)" />
          <text x="${padL - 6}" y="${padT + 9}" text-anchor="end" fill="var(--muted)" font-size="10">${maxCount}</text>
          <text x="${padL - 6}" y="${padT + plotH}" text-anchor="end" fill="var(--muted)" font-size="10">0</text>
          ${bars}
          <text x="${padL}" y="${H - 10}" fill="var(--muted)" font-size="10">${fmtFloat(ns.minimum)}</text>
          <text x="${padL + plotW / 2}" y="${H - 10}" text-anchor="middle" fill="var(--muted)" font-size="10">${fmtFloat((ns.minimum + ns.maximum) / 2)}</text>
          <text x="${W - padR}" y="${H - 10}" text-anchor="end" fill="var(--muted)" font-size="10">${fmtFloat(ns.maximum)}</text>
        </svg>
      `;
    }

    function renderBoxPlotSvg(ns) {
      const W = 680, H = 96, padL = 36, padR = 36;
      const span = Math.max(1e-9, ns.maximum - ns.minimum);
      const sx = (v) => padL + ((v - ns.minimum) / span) * (W - padL - padR);
      const xMin = sx(ns.minimum), xQ1 = sx(ns.q1), xMed = sx(ns.median), xQ3 = sx(ns.q3), xMax = sx(ns.maximum), xMean = sx(ns.mean);
      const y = 38;
      return `
        <svg viewBox="0 0 ${W} ${H}" style="width:100%;height:auto;display:block;">
          <line x1="${xMin}" y1="${y}" x2="${xMax}" y2="${y}" stroke="var(--muted)" stroke-width="2" />
          <line x1="${xMin}" y1="${y - 12}" x2="${xMin}" y2="${y + 12}" stroke="var(--muted)" stroke-width="2" />
          <line x1="${xMax}" y1="${y - 12}" x2="${xMax}" y2="${y + 12}" stroke="var(--muted)" stroke-width="2" />
          <rect x="${xQ1}" y="${y - 16}" width="${Math.max(2, xQ3 - xQ1)}" height="32" rx="5" fill="rgba(249,115,22,0.22)" stroke="#f97316" stroke-width="2" />
          <line x1="${xMed}" y1="${y - 16}" x2="${xMed}" y2="${y + 16}" stroke="#fbbf24" stroke-width="3" />
          <polygon class="has-tip" data-tip="Mean: ${fmtFloat(ns.mean)}" points="${xMean},${y - 7} ${xMean + 7},${y} ${xMean},${y + 7} ${xMean - 7},${y}" fill="#22c55e" />
          <text x="${xMin}" y="76" text-anchor="middle" fill="var(--muted)" font-size="10">Min ${fmtFloat(ns.minimum)}</text>
          <text x="${xMed}" y="14" text-anchor="middle" fill="#fbbf24" font-size="10">Med ${fmtFloat(ns.median)}</text>
          <text x="${xMax}" y="76" text-anchor="middle" fill="var(--muted)" font-size="10">Max ${fmtFloat(ns.maximum)}</text>
        </svg>
      `;
    }

    function renderParetoSvg(cs) {
      const items = cs.top_values || [];
      if (!items.length) return "";
      const W = 680, H = 215, padL = 36, padR = 36, padT = 16, padB = 46;
      const plotW = W - padL - padR;
      const plotH = H - padT - padB;
      const maxCnt = Math.max(1, ...items.map((x) => x.count));
      const step = plotW / items.length;
      let cum = 0;
      const pts = [];

      const bars = items.map((item, i) => {
        const h = (item.count / maxCnt) * plotH;
        const x = padL + i * step + 5;
        const bw = Math.max(6, step - 10);
        const y = padT + plotH - h;
        cum += item.percentage;
        const cx = x + bw / 2;
        const cy = padT + plotH - (Math.min(100, cum) / 100) * plotH;
        pts.push(`${cx},${cy}`);
        const label = item.value.length > 9 ? item.value.slice(0, 8) + "…" : item.value;
        const tip = `${item.value}: ${fmtInt(item.count)} (${fmtFloat(item.percentage)}%, cumulative ${fmtFloat(Math.min(100, cum))}%)`;
        return `
          <rect class="has-tip" data-tip="${escapeHtml(tip)}" x="${x}" y="${y}" width="${bw}" height="${h}" rx="4" fill="#f97316" opacity="0.88" />
          <text x="${cx}" y="${H - 22}" text-anchor="middle" fill="var(--muted)" font-size="9">${escapeHtml(label)}</text>
        `;
      }).join("");

      return `
        <svg viewBox="0 0 ${W} ${H}" style="width:100%;height:auto;display:block;">
          <line x1="${padL}" y1="${padT + plotH}" x2="${W - padR}" y2="${padT + plotH}" stroke="var(--border-strong)" />
          ${bars}
          <polyline fill="none" stroke="#fbbf24" stroke-width="2" points="${pts.join(" ")}" />
          ${pts.map((p) => {
            const [cx, cy] = p.split(",");
            return `<circle cx="${cx}" cy="${cy}" r="3.5" fill="#fbbf24" />`;
          }).join("")}
        </svg>
      `;
    }

    function bindChartTooltips() {
      const tip = document.getElementById("tooltip");
      document.querySelectorAll(".has-tip").forEach((el) => {
        el.addEventListener("mousemove", (e) => {
          tip.textContent = el.dataset.tip;
          tip.style.display = "block";
          tip.style.left = `${e.clientX + 12}px`;
          tip.style.top = `${e.clientY - 28}px`;
        });
        el.addEventListener("mouseleave", () => { tip.style.display = "none"; });
      });
    }

    function renderSchemaTab() {
      const r = PAYLOAD.report;
      const types = ["all", ...new Set(r.columns.map((c) => c.detected_type))];
      document.getElementById("schemaTypeFilters").innerHTML = types.map((t) => `
        <button class="chip ${schemaTypeFilter === t ? "active" : ""}" data-stype="${escapeHtml(t)}">${t === "all" ? "All" : escapeHtml(t)}</button>
      `).join("");
      document.querySelectorAll("[data-stype]").forEach((btn) => {
        btn.addEventListener("click", () => {
          schemaTypeFilter = btn.dataset.stype;
          renderSchemaTab();
        });
      });

      const q = document.getElementById("schemaSearch").value.trim().toLowerCase();
      let cols = r.columns.filter((c) =>
        (schemaTypeFilter === "all" || c.detected_type === schemaTypeFilter) &&
        c.name.toLowerCase().includes(q)
      );

      const getVal = (c, key) => {
        if (key === "name") return c.name.toLowerCase();
        if (key === "type") return c.detected_type;
        if (key === "missing") return c.missing_percentage;
        if (key === "consistency") return c.type_consistency_percentage;
        if (key === "unique") return c.numeric_stats ? c.numeric_stats.unique_values : (c.categorical_stats ? c.categorical_stats.unique_count : 0);
        return c.index;
      };

      cols = [...cols].sort((a, b) => {
        const va = getVal(a, schemaSort.key), vb = getVal(b, schemaSort.key);
        if (va < vb) return -1 * schemaSort.dir;
        if (va > vb) return 1 * schemaSort.dir;
        return 0;
      });

      const th = (key, label) => {
        const arrow = schemaSort.key === key ? (schemaSort.dir > 0 ? " ▲" : " ▼") : "";
        return `<th class="sortable" data-sort="${key}">${label}${arrow}</th>`;
      };

      document.getElementById("schemaTableWrap").innerHTML = `
        <table class="data-table">
          <thead>
            <tr>
              ${th("index", "#")}
              ${th("name", "Column")}
              ${th("type", "Type")}
              ${th("missing", "Missing")}
              ${th("consistency", "Consistency")}
              ${th("unique", "Unique")}
              <th>Key Summary</th>
            </tr>
          </thead>
          <tbody>
            ${cols.map((c) => {
              const uniq = c.numeric_stats ? c.numeric_stats.unique_values : (c.categorical_stats ? c.categorical_stats.unique_count : 0);
              const summary = c.numeric_stats
                ? `mean ${fmtFloat(c.numeric_stats.mean)} · med ${fmtFloat(c.numeric_stats.median)} · [${fmtFloat(c.numeric_stats.minimum)}, ${fmtFloat(c.numeric_stats.maximum)}]`
                : (c.categorical_stats && c.categorical_stats.most_frequent
                  ? `top "${escapeHtml(c.categorical_stats.most_frequent.value)}" (${fmtInt(c.categorical_stats.most_frequent.count)})`
                  : "All missing");
              return `
                <tr style="cursor:pointer;" onclick="openColumnDeepDive(${c.index})">
                  <td>${c.index + 1}</td>
                  <td><strong>${escapeHtml(c.name)}</strong></td>
                  <td><span class="badge type-${escapeHtml(c.detected_type)}">${escapeHtml(c.detected_type)}</span></td>
                  <td>${fmtInt(c.missing_values)} (${fmtFloat(c.missing_percentage)}%)</td>
                  <td>${fmtFloat(c.type_consistency_percentage)}%</td>
                  <td>${fmtInt(uniq)}</td>
                  <td style="color:var(--muted);">${summary}</td>
                </tr>
              `;
            }).join("")}
          </tbody>
        </table>
      `;

      document.querySelectorAll("th.sortable").forEach((el) => {
        el.addEventListener("click", () => {
          const k = el.dataset.sort;
          if (schemaSort.key === k) schemaSort.dir *= -1;
          else schemaSort = { key: k, dir: 1 };
          renderSchemaTab();
        });
      });
    }

    function renderExplorerTab() {
      const pv = PAYLOAD.preview;
      const r = PAYLOAD.report;
      const anomaliesOnly = document.getElementById("anomaliesOnly").checked;
      const q = document.getElementById("previewSearch").value.trim().toLowerCase();

      document.getElementById("previewSubtitle").textContent = pv.rows.length
        ? `Displaying ${pv.rows.length}${pv.truncated ? ` of ${fmtInt(r.overview.total_rows)}` : ""} rows · Missing cells (amber), non-conforming types (red), duplicate rows (badged)`
        : "No preview rows loaded.";

      const rows = pv.rows.filter((row) => {
        const hasFlag = row.is_duplicate || row.cells.some((c) => c.is_missing || c.is_inconsistent);
        if (anomaliesOnly && !hasFlag) return false;
        if (!q) return true;
        return row.cells.some((c) => c.value.toLowerCase().includes(q));
      });

      if (!pv.headers.length) {
        document.getElementById("previewTableWrap").innerHTML = `<p style="padding:16px;color:var(--muted);">No columns to preview.</p>`;
        return;
      }

      document.getElementById("previewTableWrap").innerHTML = `
        <table class="data-table">
          <thead>
            <tr>
              <th>Row</th>
              ${pv.headers.map((h) => `<th>${escapeHtml(h)}</th>`).join("")}
            </tr>
          </thead>
          <tbody>
            ${rows.map((row) => `
              <tr class="${row.is_duplicate ? "row-dup" : ""}">
                <td>
                  ${row.row_number}
                  ${row.is_duplicate ? `<span class="badge sev-info" style="margin-left:6px;">dup</span>` : ""}
                </td>
                ${row.cells.map((cell, ci) => {
                  if (cell.is_missing) return `<td class="cell-missing">MISSING</td>`;
                  if (cell.is_inconsistent) {
                    const exp = r.columns[ci] ? r.columns[ci].detected_type : "Text";
                    return `<td class="cell-bad" title="Expected ${escapeHtml(exp)}">${escapeHtml(cell.value)}</td>`;
                  }
                  return `<td>${escapeHtml(cell.value)}</td>`;
                }).join("")}
              </tr>
            `).join("")}
          </tbody>
        </table>
      `;
    }

    function renderJsonTab() {
      const q = document.getElementById("jsonSearch").value.trim().toLowerCase();
      const raw = JSON.stringify(PAYLOAD.report, null, 2);
      if (!q) {
        document.getElementById("jsonView").textContent = raw;
      } else {
        document.getElementById("jsonView").textContent = raw
          .split("\n")
          .filter((line) => line.toLowerCase().includes(q))
          .join("\n");
      }
    }

    async function uploadCsvFile(file) {
      if (!file) return;
      try {
        const text = await file.text();
        showToast(`Profiling ${file.name}…`);
        const resp = await fetch("/api/analyze", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ filename: file.name, csv: text })
        });
        const data = await resp.json();
        if (!resp.ok) {
          showToast(data.error || "Failed to profile CSV", true);
          return;
        }
        PAYLOAD = data;
        selectedColumnIdx = 0;
        renderAll();
        showToast(`Loaded ${file.name} (${fmtInt(PAYLOAD.report.overview.total_rows)} rows)`);
      } catch (err) {
        showToast(`Upload failed: ${err.message}`, true);
      }
    }

    // Event bindings
    document.querySelectorAll(".tab-btn").forEach((btn) => {
      btn.addEventListener("click", () => switchTab(btn.dataset.tab));
    });

    document.querySelectorAll("#warnFilters .chip").forEach((btn) => {
      btn.addEventListener("click", () => {
        warnFilter = btn.dataset.sev;
        document.querySelectorAll("#warnFilters .chip").forEach((b) => b.classList.toggle("active", b === btn));
        renderWarnings();
      });
    });

    document.getElementById("sidebarSearch").addEventListener("input", renderColumnsTab);
    document.getElementById("schemaSearch").addEventListener("input", renderSchemaTab);
    document.getElementById("previewSearch").addEventListener("input", renderExplorerTab);
    document.getElementById("anomaliesOnly").addEventListener("change", renderExplorerTab);
    document.getElementById("jsonSearch").addEventListener("input", renderJsonTab);

    document.getElementById("uploadBtn").addEventListener("click", () => document.getElementById("csvFileInput").click());
    document.getElementById("csvFileInput").addEventListener("change", (e) => {
      uploadCsvFile(e.target.files[0]);
      e.target.value = "";
    });

    document.getElementById("downloadJsonBtn").addEventListener("click", () => {
      const blob = new Blob([JSON.stringify(PAYLOAD.report, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `${PAYLOAD.report.dataset.replace(/\.[^.]+$/, "")}_report.json`;
      a.click();
      URL.revokeObjectURL(url);
    });

    document.getElementById("copyJsonBtn").addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(JSON.stringify(PAYLOAD.report, null, 2));
        showToast("Copied JSON report to clipboard");
      } catch {
        showToast("Clipboard copy unavailable", true);
      }
    });

    document.getElementById("printBtn").addEventListener("click", () => window.print());

    const themeBtn = document.getElementById("themeBtn");
    function applyTheme(t) {
      document.documentElement.setAttribute("data-theme", t);
      themeBtn.textContent = t === "dark" ? "Light Mode" : "Dark Mode";
      localStorage.setItem("rusta_theme", t);
    }
    themeBtn.addEventListener("click", () => {
      const next = document.documentElement.getAttribute("data-theme") === "dark" ? "light" : "dark";
      applyTheme(next);
    });
    const savedTheme = localStorage.getItem("rusta_theme");
    if (savedTheme === "light" || savedTheme === "dark") applyTheme(savedTheme);

    // Drag & drop CSV anywhere
    const overlay = document.getElementById("dropOverlay");
    window.addEventListener("dragover", (e) => { e.preventDefault(); overlay.classList.add("active"); });
    window.addEventListener("dragleave", (e) => { if (e.target === overlay) overlay.classList.remove("active"); });
    window.addEventListener("drop", (e) => {
      e.preventDefault();
      overlay.classList.remove("active");
      if (e.dataTransfer && e.dataTransfer.files.length) uploadCsvFile(e.dataTransfer.files[0]);
    });

    renderAll();
  </script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::analyze_file;

    #[test]
    fn test_render_dashboard_html_escapes_script_close() {
        let mut path = std::env::temp_dir();
        path.push(format!("rusta_srv_{}.csv", std::process::id()));
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(b"name,score\n</script><script>evil(),10\n")
                .unwrap();
        }
        let options = AnalyzeOptions::default();
        let report = analyze_file(&path, &options).unwrap();
        let preview = build_preview(&path, None, &report).unwrap();
        let payload = DashboardPayload { report, preview };
        let html = render_dashboard_html(&payload).unwrap();
        assert!(!html.contains("</script><script>evil()"));
        assert!(html.contains("<\\/script><script>evil()"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_http_server_routes_and_live_upload() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/sample.csv");
        let report = analyze_file(&sample, &AnalyzeOptions::default()).unwrap();
        let preview = build_preview(&sample, None, &report).unwrap();
        let state = Arc::new(RwLock::new(DashboardPayload { report, preview }));
        let server_state = Arc::clone(&state);

        let handle = std::thread::spawn(move || {
            for stream in listener.incoming().take(5) {
                handle_connection(stream.unwrap(), &server_state).unwrap();
            }
        });

        // GET /
        let mut c1 = TcpStream::connect(addr).unwrap();
        c1.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut r1 = String::new();
        c1.read_to_string(&mut r1).unwrap();
        assert!(r1.starts_with("HTTP/1.1 200 OK"));
        assert!(r1.contains("RUSTA Workbench"));

        // GET /api/report
        let mut c2 = TcpStream::connect(addr).unwrap();
        c2.write_all(b"GET /api/report HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut r2 = String::new();
        c2.read_to_string(&mut r2).unwrap();
        assert!(r2.starts_with("HTTP/1.1 200 OK"));
        assert!(r2.contains("\"tool\": \"RUSTA\""));

        // GET /api/dashboard
        let mut c3 = TcpStream::connect(addr).unwrap();
        c3.write_all(b"GET /api/dashboard HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut r3 = String::new();
        c3.read_to_string(&mut r3).unwrap();
        assert!(r3.starts_with("HTTP/1.1 200 OK"));
        assert!(r3.contains("\"preview\""));

        // POST /api/analyze
        let body = serde_json::json!({
            "filename": "mini.csv",
            "csv": "id,val\n1,10\n2,20\n"
        })
        .to_string();
        let req = format!(
            "POST /api/analyze HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let mut c4 = TcpStream::connect(addr).unwrap();
        c4.write_all(req.as_bytes()).unwrap();
        let mut r4 = String::new();
        c4.read_to_string(&mut r4).unwrap();
        assert!(r4.starts_with("HTTP/1.1 200 OK"));
        assert!(r4.contains("\"dataset\": \"mini.csv\""));

        // GET /unknown
        let mut c5 = TcpStream::connect(addr).unwrap();
        c5.write_all(b"GET /unknown HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut r5 = String::new();
        c5.read_to_string(&mut r5).unwrap();
        assert!(r5.starts_with("HTTP/1.1 404 Not Found"));

        handle.join().unwrap();
    }
}
