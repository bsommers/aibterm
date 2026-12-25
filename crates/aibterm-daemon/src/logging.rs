//! Structured rotating daemon log file (zero extra dependencies).

use aibterm_core::ensure_private_dir;
use chrono::Utc;
use serde_json::{Map, Value};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

pub const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum LogFormat {
    Json,
    Text,
}

impl std::str::FromStr for LogFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "text" => Ok(Self::Text),
            other => Err(format!(
                "unknown log format `{other}` (expected json or text)"
            )),
        }
    }
}

pub struct RotatingLogFile {
    path: PathBuf,
    max_bytes: u64,
    file: File,
    len: u64,
}

impl RotatingLogFile {
    pub fn open(path: &Path, max_bytes: u64) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_private_dir(parent)?;
            }
        }
        let file = open_private_append(path)?;
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path: path.to_path_buf(),
            max_bytes,
            file,
            len,
        })
    }

    pub fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let bytes = line.as_bytes();
        let need_nl = !bytes.ends_with(b"\n");
        let add = bytes.len() as u64 + u64::from(need_nl);
        if self.len > 0 && self.len.saturating_add(add) > self.max_bytes {
            self.rotate()?;
        }
        self.file.write_all(bytes)?;
        if need_nl {
            self.file.write_all(b"\n")?;
        }
        let _ = self.file.flush();
        self.len = self.len.saturating_add(add);
        Ok(())
    }

    fn rotate(&mut self) -> std::io::Result<()> {
        let mut rotated = self.path.as_os_str().to_os_string();
        rotated.push(".1");
        let rotated_path = PathBuf::from(rotated);
        let _ = fs::rename(&self.path, &rotated_path);
        self.file = open_private_append(&self.path)?;
        self.len = 0;
        Ok(())
    }
}

fn open_private_append(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

#[derive(Default)]
struct FieldVisitor {
    message: Option<String>,
    fields: Map<String, Value>,
}

impl Visit for FieldVisitor {
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.fields
            .insert(field.name().to_string(), Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.fields
            .insert(field.name().to_string(), Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.fields
            .insert(field.name().to_string(), Value::from(value));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields
                .insert(field.name().to_string(), Value::from(value));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let rendered = format!("{value:?}");
        if field.name() == "message" {
            self.message = Some(rendered);
        } else {
            self.fields
                .insert(field.name().to_string(), Value::from(rendered));
        }
    }
}

fn format_event(level: &str, target: &str, visitor: FieldVisitor, format: LogFormat) -> String {
    let ts = Utc::now().to_rfc3339();
    let msg = visitor.message.unwrap_or_default();
    match format {
        LogFormat::Json => {
            let mut obj = Map::new();
            obj.insert("ts".into(), Value::String(ts));
            obj.insert("level".into(), Value::String(level.to_string()));
            obj.insert("target".into(), Value::String(target.to_string()));
            obj.insert("message".into(), Value::String(msg));
            for (k, v) in visitor.fields {
                obj.entry(k).or_insert(v);
            }
            serde_json::to_string(&Value::Object(obj)).unwrap_or_else(|_| {
                format!(
                    "{{\"ts\":\"{}\",\"level\":\"{level}\",\"target\":\"{target}\",\"message\":\"formatting error\"}}",
                    Utc::now().to_rfc3339()
                )
            })
        }
        LogFormat::Text => {
            if visitor.fields.is_empty() {
                format!("{ts} {level} {target}: {msg}")
            } else {
                let extra: Vec<String> = visitor
                    .fields
                    .into_iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect();
                format!("{ts} {level} {target}: {msg} {}", extra.join(" "))
            }
        }
    }
}

struct FileLogLayer {
    file: Arc<Mutex<RotatingLogFile>>,
    format: LogFormat,
}

impl<S: Subscriber> Layer<S> for FileLogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = FieldVisitor::default();
        event.record(&mut visitor);
        let meta = event.metadata();
        let line = format_event(meta.level().as_str(), meta.target(), visitor, self.format);
        if let Ok(mut f) = self.file.lock() {
            let _ = f.write_line(&line);
        }
    }
}

/// Initialize stderr tracing and an optional rotating structured log file.
/// Returns the active log file path when file logging was opened successfully.
pub fn init_logging(filter: &str, log_file: Option<&Path>, format: LogFormat) -> Option<PathBuf> {
    let env_filter = EnvFilter::try_new(filter).unwrap_or_else(|_| EnvFilter::new("info"));
    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(false);

    let (file_layer, active_path) = match log_file {
        Some(path) => match RotatingLogFile::open(path, MAX_LOG_BYTES) {
            Ok(rot) => (
                Some(FileLogLayer {
                    file: Arc::new(Mutex::new(rot)),
                    format,
                }),
                Some(path.to_path_buf()),
            ),
            Err(e) => {
                eprintln!(
                    "aibtermd: warning: could not open log file {}: {e}",
                    path.display()
                );
                (None, None)
            }
        },
        None => (None, None),
    };

    tracing_subscriber::registry()
        .with(env_filter)
        .with(stderr_layer)
        .with(file_layer)
        .init();

    active_path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_format_emits_structured_fields() {
        let mut v = FieldVisitor {
            message: Some("started".into()),
            fields: Map::new(),
        };
        v.fields.insert("restored".into(), Value::from(2));
        let line = format_event("INFO", "aibtermd", v, LogFormat::Json);
        let parsed: Value = serde_json::from_str(&line).expect("valid json line");
        assert!(parsed["ts"].is_string());
        assert_eq!(parsed["level"], "INFO");
        assert_eq!(parsed["target"], "aibtermd");
        assert_eq!(parsed["message"], "started");
        assert_eq!(parsed["restored"], 2);
    }

    #[test]
    fn text_format_emits_readable_line() {
        let mut v = FieldVisitor {
            message: Some("started".into()),
            fields: Map::new(),
        };
        v.fields.insert("pid".into(), Value::from(123));
        let line = format_event("INFO", "aibtermd", v, LogFormat::Text);
        assert!(line.contains("INFO aibtermd: started pid=123"), "{line}");
    }

    #[test]
    fn rotating_log_file_rotates_and_sets_0600() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aibtermd.log");
        let rotated = dir.path().join("aibtermd.log.1");
        let mut log = RotatingLogFile::open(&path, 40).unwrap();

        log.write_line("first line that is twenty-five").unwrap();
        log.write_line("second line that pushes over limit")
            .unwrap();

        assert!(rotated.exists(), "expected rotated .1 file");
        assert!(path.exists(), "expected fresh active log file");
        let active_text = fs::read_to_string(&path).unwrap();
        let old_text = fs::read_to_string(&rotated).unwrap();
        assert!(old_text.contains("first line"));
        assert!(active_text.contains("second line"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&rotated).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
