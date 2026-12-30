use chrono::Local;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

struct RetainedAuditFile {
    day: String,
    file: std::fs::File,
}

#[derive(Clone)]
pub struct AuditLogger {
    directory: PathBuf,
    sequence: Arc<Mutex<u64>>,
    file: Arc<Mutex<Option<RetainedAuditFile>>>,
}

impl AuditLogger {
    pub fn new(directory: &Path) -> Self {
        Self {
            directory: directory.to_path_buf(),
            sequence: Arc::new(Mutex::new(0)),
            file: Arc::new(Mutex::new(None)),
        }
    }

    pub fn record(
        &self,
        tool: &str,
        params: &Value,
        level: &str,
        result: &Value,
        started: Instant,
        binding_token: &str,
    ) -> Result<(), String> {
        self.record_with_evidence(
            tool,
            params,
            level,
            result,
            started,
            binding_token,
            "",
            "",
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_session(
        &self,
        tool: &str,
        params: &Value,
        level: &str,
        result: &Value,
        started: Instant,
        binding_token: &str,
        session_id: Option<&str>,
    ) -> Result<(), String> {
        self.record_with_evidence(
            tool,
            params,
            level,
            result,
            started,
            binding_token,
            "",
            "",
            session_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_with_evidence(
        &self,
        tool: &str,
        params: &Value,
        level: &str,
        result: &Value,
        started: Instant,
        binding_token: &str,
        before_shot: &str,
        after_shot: &str,
        aaw_session_id: Option<&str>,
    ) -> Result<(), String> {
        let params_digest = params
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                if sensitive_key(key) {
                    let length = value
                        .as_str()
                        .map(|text| text.chars().count())
                        .unwrap_or_default();
                    format!("{key}=<redacted:length={length}>")
                } else {
                    format!("{key}={}", display_value(value))
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let params_digest: String = params_digest.chars().take(200).collect();
        let params_full = if matches!(
            tool,
            "type_text" | "type_element" | "set_clipboard" | "click_text"
        ) {
            let length = params
                .get("text")
                .and_then(Value::as_str)
                .map(|text| text.chars().count())
                .unwrap_or_default();
            format!("<redacted:length={length}>")
        } else {
            String::new()
        };
        let ok = result["ok"].as_bool().unwrap_or(false);
        let record = json!({
            "seq": 0,
            "timestamp": Local::now().to_rfc3339(),
            "tool": tool,
            "params_digest": params_digest,
            "params_full": params_full,
            "level": level,
            "decision": if ok { "放行" } else { "拒绝" },
            "reason_code": result["error_code"].as_str().unwrap_or(""),
            "result": result["message"].as_str().unwrap_or(""),
            "duration_ms": started.elapsed().as_millis() as u64,
            "before_shot": before_shot,
            "after_shot": after_shot,
            "binding_token": token_digest(binding_token),
            "aaw_session_id": aaw_session_id,
        });
        self.write_line(record)
    }

    pub fn record_event(&self, event: &str, detail: &str) -> Result<(), String> {
        self.write_lines(vec![json!({"event": event, "detail": detail})])
    }

    pub fn record_events(&self, events: &[(&str, &str)]) -> Result<(), String> {
        self.write_lines(
            events
                .iter()
                .map(|(event, detail)| json!({"event": event, "detail": detail}))
                .collect(),
        )
    }

    fn write_line(&self, record: Value) -> Result<(), String> {
        self.write_lines(vec![record])
    }

    fn write_lines(&self, mut records: Vec<Value>) -> Result<(), String> {
        let mut sequence = self
            .sequence
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for record in &mut records {
            *sequence += 1;
            record["seq"] = Value::from(*sequence);
            record["timestamp"] = Value::from(Local::now().to_rfc3339());
        }
        let day = Local::now().format("%Y%m%d").to_string();
        let directory = self.directory.join("logs");
        let path = directory.join(format!("audit-{day}.jsonl"));
        let mut retained = self.file.lock().unwrap_or_else(|error| error.into_inner());
        use std::os::windows::fs::OpenOptionsExt;
        let needs_open = retained
            .as_ref()
            .is_none_or(|current| current.day != day || !path.is_file());
        if needs_open {
            std::fs::create_dir_all(&directory)
                .map_err(|error| format!("审计目录创建失败: {error}"))?;
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .share_mode(0x7)
                .open(&path)
                .map_err(|error| format!("审计文件打开失败: {error}"))?;
            *retained = Some(RetainedAuditFile { day, file });
        }
        let file = &mut retained.as_mut().unwrap().file;
        use std::io::Write;
        records
            .iter()
            .try_for_each(|record| writeln!(file, "{record}"))
            .and_then(|_| file.flush())
            .and_then(|_| file.sync_all())
            .map_err(|error| format!("审计落盘失败: {error}"))
    }
}

fn sensitive_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "text"
            | "cookie"
            | "token"
            | "binding_token"
            | "password"
            | "secret"
            | "clipboard"
            | "content"
            | "url"
    )
}

fn token_digest(token: &str) -> String {
    if token.is_empty() {
        return String::new();
    }
    let digest = Sha256::digest(token.as_bytes());
    format!("{:x}", digest)[..12].to_string()
}

fn display_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_result;

    #[test]
    fn jsonl_is_flushed_and_has_public_fields() {
        let root = std::env::temp_dir().join(format!("dp-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let audit = AuditLogger::new(&root);
        let result = tool_result(true, "", "ok", json!({"x": 1}));
        audit
            .record("get_cursor", &json!({}), "L0", &result, Instant::now(), "")
            .unwrap();
        let files: Vec<_> = std::fs::read_dir(root.join("logs")).unwrap().collect();
        assert_eq!(files.len(), 1);
        let text = std::fs::read_to_string(files[0].as_ref().unwrap().path()).unwrap();
        let record: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(record["tool"], "get_cursor");
        assert_eq!(record["decision"], "放行");
        assert_eq!(record["seq"], 1);
        assert!(record["timestamp"].as_str().unwrap().contains('+'));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn digest_is_bounded_and_text_is_full() {
        let root = std::env::temp_dir().join(format!("dp-audit-text-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let audit = AuditLogger::new(&root);
        let text = "x".repeat(500);
        let result = tool_result(true, "", "ok", Value::Null);
        audit
            .record(
                "type_text",
                &json!({"text": text}),
                "L2",
                &result,
                Instant::now(),
                "token",
            )
            .unwrap();
        let entry = std::fs::read_dir(root.join("logs"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let record: Value =
            serde_json::from_str(std::fs::read_to_string(entry).unwrap().trim()).unwrap();
        assert!(
            record["params_digest"]
                .as_str()
                .unwrap()
                .contains("<redacted:length=500>")
        );
        assert_eq!(record["params_full"], "<redacted:length=500>");
        assert_eq!(record["binding_token"], token_digest("token"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn special_events_share_sequence_and_timestamp() {
        let root = std::env::temp_dir().join(format!("dp-audit-event-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let audit = AuditLogger::new(&root);
        audit.record_event("服务启动", "test").unwrap();
        let entry = std::fs::read_dir(root.join("logs"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let record: Value =
            serde_json::from_str(std::fs::read_to_string(entry).unwrap().trim()).unwrap();
        assert_eq!(record["event"], "服务启动");
        assert_eq!(record["detail"], "test");
        assert_eq!(record["seq"], 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
