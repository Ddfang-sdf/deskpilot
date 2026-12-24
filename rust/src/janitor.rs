use crate::app::AppState;
use crate::audit::AuditLogger;
use crate::policy::Policy;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

fn age(path: &Path) -> Duration {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .unwrap_or_default()
}

fn files(directory: PathBuf) -> Vec<PathBuf> {
    let mut output = Vec::new();
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            if entry.path().is_file() {
                output.push(entry.path());
            } else if entry.path().is_dir() {
                output.extend(files(entry.path()));
            }
        }
    }
    output
}

pub fn run_once(policy: &Policy, audit: &AuditLogger) {
    let mut logs_removed = 0usize;
    for path in files(policy.audit_dir.join("logs")) {
        if age(&path).as_secs_f64() > policy.logs_max_age_days * 86_400.0
            && std::fs::remove_file(path).is_ok()
        {
            logs_removed += 1;
        }
    }
    let mut shots = files(policy.audit_dir.join("shots"));
    let mut shots_removed = 0usize;
    for path in &shots {
        if age(path).as_secs_f64() > policy.shots_max_age_days * 86_400.0
            && std::fs::remove_file(path).is_ok()
        {
            shots_removed += 1;
        }
    }
    shots.retain(|path| path.exists());
    shots.sort_by_key(|path| std::cmp::Reverse(age(path)));
    let mut total = 0u64;
    for path in shots {
        let size = path.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        if total + size > policy.shots_max_bytes
            && age(&path).as_secs_f64() >= policy.cleanup_grace_seconds
            && std::fs::remove_file(&path).is_ok()
        {
            shots_removed += 1;
        } else {
            total += size;
        }
    }
    if logs_removed > 0 {
        let _ = audit.record_event("审计日志清理", &format!("count={logs_removed}"));
    }
    if shots_removed > 0 {
        let _ = audit.record_event("截图清理", &format!("count={shots_removed}"));
    }
}

pub fn start(app: &Arc<AppState>) {
    let app = app.clone();
    std::thread::spawn(move || {
        run_once(&app.policy, &app.audit);
        if app.policy.cleanup_interval_seconds <= 0.0 {
            return;
        }
        loop {
            std::thread::sleep(Duration::from_secs_f64(app.policy.cleanup_interval_seconds));
            run_once(&app.policy, &app.audit);
        }
    });
}
