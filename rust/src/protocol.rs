use crate::app::AppState;
use crate::audit::AuditLogger;
use crate::request::{CancellationToken, RequestRegistry, RequestState, WorkerPool};
use crate::{contract, response, rpc_error};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};

fn write_frame<W: Write>(output: &Arc<Mutex<W>>, frame: Value) -> io::Result<()> {
    let mut output = output.lock().unwrap_or_else(|error| error.into_inner());
    writeln!(output, "{frame}")?;
    output.flush()
}

fn cancelled(id: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32800, "message": "Request cancelled"}})
}

pub fn execute_tool<W, F>(
    registry: &RequestRegistry,
    pool: &WorkerPool,
    output: &Arc<Mutex<W>>,
    audit: Option<AuditLogger>,
    id: Value,
    call: F,
) -> Result<(), String>
where
    W: Write + Send + 'static,
    F: FnOnce(&CancellationToken) -> Value + Send + 'static,
{
    let token = registry.register(&id);
    if token.is_cancelled()
        && registry
            .last_diagnostic()
            .is_some_and(|message| message.contains("容量"))
    {
        if let Some(audit) = &audit {
            let _ = audit.record_event("请求注册表容量", "fail_closed");
        }
    }
    let completion_token = token.clone();
    let registry_worker = registry.clone();
    let output_worker = output.clone();
    let audit_worker = audit.clone();
    let id_worker = id.clone();
    if let Err(message) = pool.execute(move || {
        let result = (!token.is_cancelled()).then(|| call(&token));
        let frame = match result {
            None => cancelled(id_worker.clone()),
            Some(result) if result["error_code"] == "CANCELLED" => cancelled(id_worker.clone()),
            Some(result) => {
                let text = result.to_string();
                response(
                    id_worker.clone(),
                    json!({"content": [{"type": "text", "text": text}]}),
                )
            }
        };
        if let Err(error) = write_frame(&output_worker, frame) {
            eprintln!("DeskPilot 响应写入失败: {error}");
            if let Some(audit) = &audit_worker {
                let _ = audit.record_event("响应写入失败", "write_frame");
            }
        }
        registry_worker.complete(&id_worker, &token);
    }) {
        registry.complete(&id, &completion_token);
        write_frame(output, rpc_error(id, -32000, message)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn run_stdio() -> io::Result<()> {
    let app = AppState::load().map_err(io::Error::other)?;
    let output = Arc::new(Mutex::new(io::stdout()));
    let registry = RequestRegistry::default();
    let pool = WorkerPool::new(4);
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line?;
        let request: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(error) => {
                write_frame(
                    &output,
                    rpc_error(Value::Null, -32700, format!("Parse error: {error}")),
                )?;
                continue;
            }
        };
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "notifications/cancelled" {
            if let Some(id) = request.pointer("/params/requestId") {
                let previous = registry.state(id);
                let retained = registry.cancel(id);
                let detail = match previous {
                    RequestState::Missing => "before_register",
                    RequestState::PendingCancelled
                    | RequestState::Active
                    | RequestState::ActiveCancelled => "active",
                    RequestState::Completed => "completed",
                };
                let _ = app
                    .audit
                    .record_event("请求取消", if retained { detail } else { "ignored" });
            }
            continue;
        }
        if method == "notifications/initialized" || method.starts_with("notifications/") {
            continue;
        }
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        match method {
            "initialize" => write_frame(
                &output,
                response(id, contract::initialize_for(&request["params"])),
            )?,
            "ping" => write_frame(&output, response(id, json!({})))?,
            "tools/list" => {
                write_frame(&output, response(id, json!({"tools": contract::tools()})))?
            }
            "host/resume" if app.host_approval.is_some() => {
                app.estop.resume_user_input();
                write_frame(&output, response(id, json!({"status": "ok"})))?
            }
            "host/pause" if app.host_approval.is_some() => {
                app.estop.pause_user_input();
                write_frame(&output, response(id, json!({"status": "ok"})))?
            }
            "host/status" if app.host_approval.is_some() => write_frame(
                &output,
                response(id, json!({"user_paused": app.estop.is_user_paused()})),
            )?,
            "tools/call" => {
                let name = request
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !contract::is_implemented(name) {
                    write_frame(
                        &output,
                        rpc_error(id, -32602, format!("Unknown tool: {name}")),
                    )?;
                    continue;
                }
                let params = request
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let app_worker = app.clone();
                let name = name.to_string();
                execute_tool(
                    &registry,
                    &pool,
                    &output,
                    Some(app.audit.clone()),
                    id,
                    move |token| app_worker.call(&name, &params, token),
                )
                .map_err(io::Error::other)?;
            }
            _ => write_frame(&output, rpc_error(id, -32601, "Method not found"))?,
        }
    }
    app.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::RequestState;
    use crate::tool_result;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn wait_for_response(output: &Arc<Mutex<Vec<u8>>>, id: &Value) -> Value {
        for _ in 0..200 {
            let text = String::from_utf8(output.lock().unwrap().clone()).unwrap();
            for line in text.lines() {
                let value: Value = serde_json::from_str(line).unwrap();
                if &value["id"] == id {
                    return value;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("请求未响应：{id}");
    }

    #[test]
    fn tc126_a01_protocol_early_cancel_returns_without_business_call() {
        let registry = RequestRegistry::default();
        let pool = WorkerPool::new(1);
        let output = Arc::new(Mutex::new(Vec::new()));
        let id = json!("a01");
        assert!(registry.cancel(&id));
        let calls = Arc::new(AtomicUsize::new(0));
        let worker_calls = calls.clone();
        execute_tool(&registry, &pool, &output, None, id.clone(), move |_| {
            worker_calls.fetch_add(1, Ordering::AcqRel);
            tool_result(true, "", "ok", Value::Null)
        })
        .unwrap();
        let response = wait_for_response(&output, &id);
        assert_eq!(response["error"]["code"], json!(-32800));
        assert_eq!(calls.load(Ordering::Acquire), 0);
        assert_eq!(registry.state(&id), RequestState::Completed);
    }

    #[test]
    fn tc126_a02_active_cancel_has_one_terminal_response_and_completed_state() {
        let registry = RequestRegistry::default();
        let pool = WorkerPool::new(1);
        let output = Arc::new(Mutex::new(Vec::new()));
        let id = json!("a02");
        let (started_sender, started_receiver) = mpsc::channel();
        execute_tool(&registry, &pool, &output, None, id.clone(), move |token| {
            started_sender.send(()).unwrap();
            if token.sleep(Duration::from_secs(5)) {
                tool_result(false, "CANCELLED", "cancelled", Value::Null)
            } else {
                tool_result(true, "", "ok", Value::Null)
            }
        })
        .unwrap();
        started_receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert!(registry.cancel(&id));
        assert!(registry.cancel(&id));
        let response = wait_for_response(&output, &id);
        assert_eq!(response["error"]["code"], json!(-32800));
        assert_eq!(registry.state(&id), RequestState::Completed);
        assert!(!registry.cancel(&id));
        let current = registry.register(&id);
        assert!(!current.is_cancelled());
        assert!(registry.complete(&id, &current));
    }

    struct FailingWriter {
        attempted: Arc<AtomicBool>,
    }

    impl Write for FailingWriter {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            self.attempted.store(true, Ordering::Release);
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "fixture"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "fixture"))
        }
    }

    #[test]
    fn tc126_a04_response_write_failure_still_completes_request() {
        let registry = RequestRegistry::default();
        let pool = WorkerPool::new(1);
        let attempted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(Mutex::new(FailingWriter {
            attempted: attempted.clone(),
        }));
        let id = json!("a04");
        execute_tool(&registry, &pool, &output, None, id.clone(), |_| {
            tool_result(true, "", "ok", Value::Null)
        })
        .unwrap();
        for _ in 0..200 {
            if attempted.load(Ordering::Acquire) && registry.state(&id) == RequestState::Completed {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(attempted.load(Ordering::Acquire));
        assert_eq!(registry.state(&id), RequestState::Completed);
        let next = registry.register(&json!("next"));
        assert!(!next.is_cancelled());
    }

    #[test]
    fn tc126_u14_protocol_backpressure_returns_error_and_completed_state() {
        let registry = RequestRegistry::default();
        let pool = WorkerPool::new(1);
        let output = Arc::new(Mutex::new(Vec::new()));
        let (started_sender, started_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        execute_tool(&registry, &pool, &output, None, json!(0), move |_| {
            started_sender.send(()).unwrap();
            release_receiver.recv().unwrap();
            tool_result(true, "", "ok", Value::Null)
        })
        .unwrap();
        started_receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        for index in 1..=32 {
            execute_tool(&registry, &pool, &output, None, json!(index), |_| {
                tool_result(true, "", "ok", Value::Null)
            })
            .unwrap();
        }
        let overflow = json!("overflow");
        execute_tool(&registry, &pool, &output, None, overflow.clone(), |_| {
            tool_result(true, "", "must-not-run", Value::Null)
        })
        .unwrap();
        let response = wait_for_response(&output, &overflow);
        release_sender.send(()).unwrap();
        assert_eq!(response["error"]["code"], json!(-32000));
        assert_eq!(response["error"]["message"], json!("BACKPRESSURE"));
        assert_eq!(registry.state(&overflow), RequestState::Completed);
    }
}
