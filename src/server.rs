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

/// Maximum number of data rows captured for the interactive sample table.
pub const PREVIEW_ROW_LIMIT: usize = 50;

/// Maximum request body size accepted by `POST /api/analyze` (25 MiB).
const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

const EMBEDDED_INDEX_HTML: &str = include_str!("../web/index.html");
const EMBEDDED_STYLES_CSS: &str = include_str!("../web/styles.css");
const EMBEDDED_APP_JS: &str = include_str!("../web/app.js");

static UPLOAD_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Single cell in the sample data table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreviewCell {
    pub value: String,
    pub is_missing: bool,
    pub is_inconsistent: bool,
}

/// Single row in the sample data table.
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

/// Complete payload served to the RUSTA web report UI.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DashboardPayload {
    pub report: AnalysisReport,
    pub preview: DatasetPreview,
}

/// Runtime options for the local HTTP server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub dev_mode: bool,
    pub web_dir: PathBuf,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            dev_mode: false,
            web_dir: PathBuf::from("web"),
        }
    }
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
/// editable editorial report UI and live JSON/upload API endpoints.
pub fn serve_dataset(
    path: &Path,
    options: &AnalyzeOptions,
    host: &str,
    port: u16,
    dev_mode: bool,
) -> Result<()> {
    let report = analyze_file(path, options)?;
    let preview = build_preview(path, options.delimiter, &report)?;
    let payload = DashboardPayload { report, preview };
    let config = ServerConfig {
        dev_mode,
        web_dir: PathBuf::from("web"),
    };
    serve_payload(payload, host, port, config)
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
        ServerConfig::default(),
    )
}

fn serve_payload(
    initial_payload: DashboardPayload,
    host: &str,
    port: u16,
    config: ServerConfig,
) -> Result<()> {
    let addr = format!("{host}:{port}");
    let listener = TcpListener::bind(&addr).map_err(|source| RustaError::IoError {
        path: addr.clone(),
        source,
    })?;

    info!(
        "RUSTA report server listening on http://{addr} (dev_mode={})",
        config.dev_mode
    );
    println!("RUSTA report running at http://{addr}");
    println!("Dashboard API available at http://{addr}/api/dashboard");
    println!("JSON report API available at http://{addr}/api/report");
    if config.dev_mode {
        println!(
            "Live dev mode enabled: serving assets from {}/",
            config.web_dir.display()
        );
    }
    println!("Press Ctrl+C to stop the server.");

    let state = Arc::new(RwLock::new(initial_payload));
    let shared_cfg = Arc::new(config);

    for stream_res in listener.incoming() {
        match stream_res {
            Ok(stream) => {
                let shared_state = Arc::clone(&state);
                let cfg = Arc::clone(&shared_cfg);
                std::thread::spawn(move || {
                    if let Err(err) = handle_connection(stream, &shared_state, &cfg) {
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
    config: &ServerConfig,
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

    match path {
        "/" | "/index.html" => {
            let html = load_web_asset(config, "index.html", EMBEDDED_INDEX_HTML);
            write_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                &html,
                head_only,
            )
        }
        "/styles.css" => {
            let css = load_web_asset(config, "styles.css", EMBEDDED_STYLES_CSS);
            write_response(
                &mut stream,
                "200 OK",
                "text/css; charset=utf-8",
                &css,
                head_only,
            )
        }
        "/app.js" => {
            let js = load_web_asset(config, "app.js", EMBEDDED_APP_JS);
            write_response(
                &mut stream,
                "200 OK",
                "application/javascript; charset=utf-8",
                &js,
                head_only,
            )
        }
        "/api/report" => {
            let snapshot = state
                .read()
                .map_err(|_| std::io::Error::other("state lock poisoned"))?
                .clone();
            match snapshot.report.to_json_pretty() {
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
            }
        }
        "/api/dashboard" => {
            let snapshot = state
                .read()
                .map_err(|_| std::io::Error::other("state lock poisoned"))?
                .clone();
            match serde_json::to_string_pretty(&snapshot) {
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
            }
        }
        _ => write_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            "Not Found\n",
            head_only,
        ),
    }
}

/// Loads a frontend asset from disk when `dev_mode` is active, falling back
/// to the embedded compile-time asset if not found or in release mode.
fn load_web_asset(config: &ServerConfig, file_name: &str, embedded_fallback: &str) -> String {
    if config.dev_mode {
        let candidate = config.web_dir.join(file_name);
        if let Ok(contents) = fs::read_to_string(&candidate) {
            return contents;
        }
    }
    embedded_fallback.to_string()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::analyze_file;

    #[test]
    fn test_http_server_routes_assets_and_live_upload() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/sample.csv");
        let report = analyze_file(&sample, &AnalyzeOptions::default()).unwrap();
        let preview = build_preview(&sample, None, &report).unwrap();
        let state = Arc::new(RwLock::new(DashboardPayload { report, preview }));
        let server_state = Arc::clone(&state);
        let cfg = Arc::new(ServerConfig::default());

        let handle = std::thread::spawn(move || {
            for stream in listener.incoming().take(7) {
                handle_connection(stream.unwrap(), &server_state, &cfg).unwrap();
            }
        });

        let send_req = |req: &str| {
            let mut client = TcpStream::connect(addr).unwrap();
            client.write_all(req.as_bytes()).unwrap();
            let mut resp = String::new();
            client.read_to_string(&mut resp).unwrap();
            resp
        };

        let r_html = send_req("GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_html.starts_with("HTTP/1.1 200 OK"));
        assert!(r_html.contains("RUSTA — Data Profiling Report"));

        let r_css = send_req("GET /styles.css HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_css.starts_with("HTTP/1.1 200 OK"));
        assert!(r_css.contains("--paper:"));

        let r_js = send_req("GET /app.js HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_js.starts_with("HTTP/1.1 200 OK"));
        assert!(r_js.contains("loadInitialDashboard"));

        let r_report = send_req("GET /api/report HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_report.starts_with("HTTP/1.1 200 OK"));
        assert!(r_report.contains("\"tool\": \"RUSTA\""));

        let r_dash = send_req("GET /api/dashboard HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_dash.starts_with("HTTP/1.1 200 OK"));
        assert!(r_dash.contains("\"preview\""));

        let body = serde_json::json!({
            "filename": "mini.csv",
            "csv": "id,val\n1,10\n2,20\n"
        })
        .to_string();
        let upload_req = format!(
            "POST /api/analyze HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let r_upload = send_req(&upload_req);
        assert!(r_upload.starts_with("HTTP/1.1 200 OK"));
        assert!(r_upload.contains("\"dataset\": \"mini.csv\""));

        let r_404 = send_req("GET /unknown HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_404.starts_with("HTTP/1.1 404 Not Found"));

        handle.join().unwrap();
    }

    #[test]
    fn test_dev_mode_reads_web_dir_from_disk() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("rusta_web_dev_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("styles.css"), "/* custom dev css */").unwrap();

        let cfg = ServerConfig {
            dev_mode: true,
            web_dir: dir.clone(),
        };
        let loaded = load_web_asset(&cfg, "styles.css", "fallback");
        assert_eq!(loaded, "/* custom dev css */");

        let _ = fs::remove_dir_all(dir);
    }
}
