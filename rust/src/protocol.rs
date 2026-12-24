use crate::app::AppState;
use crate::request::{RequestRegistry, WorkerPool};
use crate::{contract, response, rpc_error};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};

fn write_frame(output: &Arc<Mutex<io::Stdout>>, frame: Value) -> io::Result<()> {
    let mut output = output.lock().unwrap_or_else(|error| error.into_inner());
    writeln!(output, "{frame}")?;
    output.flush()
}

fn cancelled(id: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32800, "message": "Request cancelled"}})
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
                registry.cancel(id);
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
            "initialize" => write_frame(&output, response(id, contract::initialize()))?,
            "ping" => write_frame(&output, response(id, json!({})))?,
            "tools/list" => {
                write_frame(&output, response(id, json!({"tools": contract::tools()})))?
            }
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
                let token = registry.register(&id);
                let registry_worker = registry.clone();
                let output_worker = output.clone();
                let app_worker = app.clone();
                let name = name.to_string();
                let id_worker = id.clone();
                if let Err(message) = pool.execute(move || {
                    let result =
                        (!token.is_cancelled()).then(|| app_worker.call(&name, &params, &token));
                    let frame = match result {
                        None => cancelled(id_worker.clone()),
                        Some(result) if result["error_code"] == "CANCELLED" => {
                            cancelled(id_worker.clone())
                        }
                        Some(result) => {
                            let text = result.to_string();
                            response(
                                id_worker.clone(),
                                json!({"content": [{"type": "text", "text": text}]}),
                            )
                        }
                    };
                    let _ = write_frame(&output_worker, frame);
                    registry_worker.complete(&id_worker);
                }) {
                    registry.complete(&id);
                    write_frame(&output, rpc_error(id, -32000, message))?;
                }
            }
            _ => write_frame(&output, rpc_error(id, -32601, "Method not found"))?,
        }
    }
    app.shutdown();
    Ok(())
}
