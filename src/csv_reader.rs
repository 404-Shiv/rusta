use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use log::debug;

use crate::errors::{Result, RustaError};

/// Candidate delimiters considered during automatic delimiter detection.
const CANDIDATE_DELIMITERS: [u8; 4] = *b",;\t|";

/// Maximum bytes inspected during delimiter auto-detection.
const SNIFF_MAX_BYTES: usize = 16 * 1024;

/// Maximum non-empty lines inspected during delimiter auto-detection.
const SNIFF_MAX_LINES: usize = 16;

/// Metadata extracted when opening and validating a CSV dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvMetadata {
    pub file_name: String,
    pub delimiter: u8,
    pub headers: Vec<String>,
}

/// An opened, validated streaming CSV reader along with its metadata.
pub struct OpenedCsv {
    pub metadata: CsvMetadata,
    pub reader: csv::Reader<BufReader<File>>,
}

/// Parses a user-supplied delimiter string into a single ASCII byte.
///
/// Accepts single ASCII characters (e.g. `","`, `";"`, `"|"`) as well as
/// common escape/alias forms (`"\\t"`, `"tab"`).
pub fn parse_delimiter(raw: &str) -> Result<u8> {
    match raw {
        "\\t" | "tab" | "TAB" => Ok(b'\t'),
        _ => {
            let bytes = raw.as_bytes();
            if bytes.len() == 1 && bytes[0].is_ascii() {
                Ok(bytes[0])
            } else {
                Err(RustaError::InvalidDelimiter(raw.to_string()))
            }
        }
    }
}

/// Validates the input path and opens a streaming `csv::Reader` positioned at the first data record.
///
/// Handles UTF-8 BOM stripping, empty-file detection, delimiter auto-detection (unless overridden),
/// and header validation.
pub fn open_csv(path: &Path, delimiter_override: Option<u8>) -> Result<OpenedCsv> {
    let display_path = path.display().to_string();

    if !path.exists() {
        return Err(RustaError::FileNotFound(display_path));
    }

    let metadata = std::fs::metadata(path).map_err(|source| RustaError::IoError {
        path: display_path.clone(),
        source,
    })?;

    if !metadata.is_file() {
        return Err(RustaError::NotAFile(display_path));
    }

    if metadata.len() == 0 {
        return Err(RustaError::EmptyFile(display_path));
    }

    let file = File::open(path).map_err(|source| RustaError::IoError {
        path: display_path.clone(),
        source,
    })?;

    let mut buf_reader = BufReader::new(file);

    // Strip UTF-8 BOM if present before sniffing or parsing headers.
    let bom_offset = detect_utf8_bom(&mut buf_reader, &display_path)?;

    let delimiter = match delimiter_override {
        Some(d) => d,
        None => {
            let detected = sniff_delimiter(&mut buf_reader, bom_offset, &display_path)?;
            debug!(
                "Detected delimiter {:?} for '{}'",
                detected as char, display_path
            );
            detected
        }
    };

    buf_reader
        .seek(SeekFrom::Start(bom_offset))
        .map_err(|source| RustaError::IoError {
            path: display_path.clone(),
            source,
        })?;

    // Check if the remaining content is only whitespace/newlines.
    if is_effectively_empty(&mut buf_reader, bom_offset, &display_path)? {
        return Err(RustaError::EmptyFile(display_path));
    }

    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(true)
        .flexible(false)
        .from_reader(buf_reader);

    let raw_headers = reader
        .headers()
        .map_err(|source| RustaError::CsvReadError {
            path: display_path.clone(),
            source,
        })?;

    if raw_headers.is_empty() {
        return Err(RustaError::NoColumns(display_path));
    }

    let headers: Vec<String> = raw_headers
        .iter()
        .enumerate()
        .map(|(idx, h)| {
            let trimmed = h.trim();
            if trimmed.is_empty() {
                format!("column_{}", idx + 1)
            } else {
                trimmed.to_string()
            }
        })
        .collect();

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&display_path)
        .to_string();

    Ok(OpenedCsv {
        metadata: CsvMetadata {
            file_name,
            delimiter,
            headers,
        },
        reader,
    })
}

/// Checks for a leading UTF-8 BOM (`0xEF, 0xBB, 0xBF`) and returns the byte offset after it.
fn detect_utf8_bom(reader: &mut BufReader<File>, path: &str) -> Result<u64> {
    let mut bom = [0u8; 3];
    let n = reader
        .read(&mut bom)
        .map_err(|source| RustaError::IoError {
            path: path.to_string(),
            source,
        })?;
    let offset = if n == 3 && bom == [0xEF, 0xBB, 0xBF] {
        3
    } else {
        0
    };
    reader
        .seek(SeekFrom::Start(offset))
        .map_err(|source| RustaError::IoError {
            path: path.to_string(),
            source,
        })?;
    Ok(offset)
}

/// Returns true if the stream from `start_offset` contains only whitespace characters.
fn is_effectively_empty(
    reader: &mut BufReader<File>,
    start_offset: u64,
    path: &str,
) -> Result<bool> {
    let mut chunk = [0u8; 4096];
    let mut all_whitespace = true;

    loop {
        let n = reader
            .read(&mut chunk)
            .map_err(|source| RustaError::IoError {
                path: path.to_string(),
                source,
            })?;
        if n == 0 {
            break;
        }
        if chunk[..n].iter().any(|b| !b.is_ascii_whitespace()) {
            all_whitespace = false;
            break;
        }
    }

    reader
        .seek(SeekFrom::Start(start_offset))
        .map_err(|source| RustaError::IoError {
            path: path.to_string(),
            source,
        })?;

    Ok(all_whitespace)
}

/// Infers the most likely CSV delimiter by sampling early lines while respecting quoted fields.
fn sniff_delimiter(reader: &mut BufReader<File>, start_offset: u64, path: &str) -> Result<u8> {
    reader
        .seek(SeekFrom::Start(start_offset))
        .map_err(|source| RustaError::IoError {
            path: path.to_string(),
            source,
        })?;

    let mut lines = Vec::new();
    let mut bytes_read = 0usize;
    let mut line = String::new();

    while lines.len() < SNIFF_MAX_LINES && bytes_read < SNIFF_MAX_BYTES {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|source| RustaError::IoError {
                path: path.to_string(),
                source,
            })?;
        if n == 0 {
            break;
        }
        bytes_read += n;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if !trimmed.trim().is_empty() {
            lines.push(trimmed.to_string());
        }
    }

    if lines.is_empty() {
        return Ok(b',');
    }

    let mut best_delimiter = b',';
    let mut best_score = (0usize, 0usize, 0usize); // (consistent_lines, first_line_fields, total_fields)

    for &candidate in &CANDIDATE_DELIMITERS {
        let counts: Vec<usize> = lines
            .iter()
            .map(|l| count_fields_outside_quotes(l.as_bytes(), candidate))
            .collect();

        let first = counts[0];
        if first < 2 {
            continue;
        }

        let consistent = counts.iter().filter(|&&c| c == first).count();
        // Require every sampled line to match the header's column count when possible.
        let all_match = consistent == counts.len();
        let total_fields: usize = counts.iter().sum();

        let score = (
            usize::from(all_match) * 1000 + consistent,
            first,
            total_fields,
        );

        if score > best_score {
            best_score = score;
            best_delimiter = candidate;
        }
    }

    Ok(best_delimiter)
}

/// Counts fields separated by `delimiter` on a single line while ignoring delimiters inside quotes.
fn count_fields_outside_quotes(bytes: &[u8], delimiter: u8) -> usize {
    let mut fields = 1usize;
    let mut in_quotes = false;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            if in_quotes && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                i += 2;
                continue;
            }
            in_quotes = !in_quotes;
        } else if b == delimiter && !in_quotes {
            fields += 1;
        }
        i += 1;
    }

    fields
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_temp_csv(name: &str, content: &[u8]) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("rusta_unit_{}_{}", std::process::id(), name));
        let mut f = File::create(&path).expect("create temp file");
        f.write_all(content).expect("write temp file");
        path
    }

    #[test]
    fn test_parse_delimiter_variants() {
        assert_eq!(parse_delimiter(",").unwrap(), b',');
        assert_eq!(parse_delimiter(";").unwrap(), b';');
        assert_eq!(parse_delimiter("|").unwrap(), b'|');
        assert_eq!(parse_delimiter("\\t").unwrap(), b'\t');
        assert_eq!(parse_delimiter("tab").unwrap(), b'\t');
        assert!(parse_delimiter("abc").is_err());
        assert!(parse_delimiter("").is_err());
    }

    #[test]
    fn test_open_csv_missing_and_empty() {
        let missing = Path::new("nonexistent_rusta_dataset_12345.csv");
        assert!(matches!(
            open_csv(missing, None),
            Err(RustaError::FileNotFound(_))
        ));

        let empty_path = write_temp_csv("empty.csv", b"");
        assert!(matches!(
            open_csv(&empty_path, None),
            Err(RustaError::EmptyFile(_))
        ));
        let _ = std::fs::remove_file(empty_path);

        let ws_path = write_temp_csv("ws.csv", b"   \n  \r\n");
        assert!(matches!(
            open_csv(&ws_path, None),
            Err(RustaError::EmptyFile(_))
        ));
        let _ = std::fs::remove_file(ws_path);
    }

    #[test]
    fn test_open_csv_with_bom_and_semicolon_sniffing() {
        let mut content = vec![0xEF, 0xBB, 0xBF];
        content.extend_from_slice(b"id;name;city\n1;\"Alice; Bob\";Chennai\n2;Charlie;Bengaluru\n");
        let path = write_temp_csv("bom_semi.csv", &content);

        let opened = open_csv(&path, None).expect("open valid semicolon csv");
        assert_eq!(opened.metadata.delimiter, b';');
        assert_eq!(opened.metadata.headers, vec!["id", "name", "city"]);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_open_csv_tab_delimiter_and_quoted_commas() {
        let content = b"id\tnotes\tscore\n1\t\"a,b,c\"\t95\n2\t\"d\te\"\t88\n";
        let path = write_temp_csv("tab.tsv", content);

        let mut opened = open_csv(&path, None).expect("open valid tsv");
        assert_eq!(opened.metadata.delimiter, b'\t');
        assert_eq!(opened.metadata.headers, vec!["id", "notes", "score"]);

        let mut rec = csv::StringRecord::new();
        assert!(opened.reader.read_record(&mut rec).unwrap());
        assert_eq!(rec.get(1), Some("a,b,c"));

        let _ = std::fs::remove_file(path);
    }
}
