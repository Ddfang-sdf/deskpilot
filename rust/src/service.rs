use crate::app::AppState;
use crate::request::{CancellationToken, WorkerPool};
use crate::{native, tool_result};
use serde_json::{Value, json};
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 128 * 1024;

fn write_response(stream: &mut TcpStream, status: u16, body: Value) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Internal Server Error",
    };
    let text = body.to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = stream.flush();
}

struct HttpRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    let mut expected = None;
    while bytes.len() <= MAX_HEADERS + MAX_BODY {
        let mut buffer = [0u8; 4096];
        let size = stream
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if size == 0 {
            return Err("incomplete HTTP request".into());
        }
        bytes.extend_from_slice(&buffer[..size]);
        if expected.is_none() {
            if let Some(header_end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                if header_end > MAX_HEADERS {
                    return Err("HTTP headers too large".into());
                }
                let body_start = header_end + 4;
                let headers = std::str::from_utf8(&bytes[..header_end])
                    .map_err(|_| "HTTP headers must be UTF-8")?;
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("Content-Length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if content_length > MAX_BODY {
                    return Err("HTTP body too large".into());
                }
                expected = Some((body_start, body_start + content_length));
            } else if bytes.len() > MAX_HEADERS {
                return Err("HTTP headers too large".into());
            }
        }
        if expected.is_some_and(|(_, end)| bytes.len() >= end) {
            break;
        }
    }
    let (body_start, end) = expected.ok_or("incomplete HTTP headers")?;
    if bytes.len() < end {
        return Err("incomplete HTTP body".into());
    }
    let headers =
        std::str::from_utf8(&bytes[..body_start]).map_err(|_| "HTTP headers must be UTF-8")?;
    let request_line = headers.lines().next().ok_or("missing HTTP request line")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or("missing HTTP method")?.to_string();
    let path = parts.next().ok_or("missing HTTP path")?.to_string();
    Ok(HttpRequest {
        method,
        path,
        body: bytes[body_start..end].to_vec(),
    })
}

fn handle(mut stream: TcpStream, app: Arc<AppState>) {
    let request = match read_request(&mut stream) {
        Ok(value) => value,
        Err(error) => {
            write_response(
                &mut stream,
                400,
                tool_result(
                    false,
                    "INVALID_PARAMS",
                    format!("请求体非法: {error}"),
                    Value::Null,
                ),
            );
            return;
        }
    };
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/health") => write_response(
            &mut stream,
            200,
            json!({"status": "ok", "dpi_mode": "PMv2"}),
        ),
        ("GET", "/version") => write_response(&mut stream, 200, native::daemon_version()),
        ("GET", "/whitelist") => write_response(&mut stream, 200, app.whitelist_snapshot()),
        ("POST", "/whitelist/remove") => {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
            let process = body.get("process").and_then(Value::as_str).unwrap_or("");
            match app.remove_local(process) {
                Ok(removed) => {
                    write_response(&mut stream, 200, json!({"ok": true, "removed": removed}))
                }
                Err(error) => write_response(
                    &mut stream,
                    400,
                    tool_result(false, "INVALID_PARAMS", error, Value::Null),
                ),
            }
        }
        ("POST", "/call") => {
            let body: Value = match serde_json::from_slice(&request.body) {
                Ok(value) => value,
                Err(error) => {
                    write_response(
                        &mut stream,
                        400,
                        tool_result(
                            false,
                            "INVALID_PARAMS",
                            format!("请求体非法: {error}"),
                            Value::Null,
                        ),
                    );
                    return;
                }
            };
            let Some(tool) = body.get("tool").and_then(Value::as_str) else {
                write_response(
                    &mut stream,
                    400,
                    tool_result(false, "INVALID_PARAMS", "缺少 tool 参数", Value::Null),
                );
                return;
            };
            let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
            let result = app.call(tool, &params, &CancellationToken::default());
            write_response(&mut stream, 200, result);
        }
        ("GET", _) | ("POST", _) => write_response(
            &mut stream,
            404,
            tool_result(false, "NOT_FOUND", "端点不存在", Value::Null),
        ),
        _ => write_response(
            &mut stream,
            405,
            tool_result(false, "INVALID_PARAMS", "HTTP 方法不支持", Value::Null),
        ),
    }
}

fn audit_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("DESKPILOT_AUDIT_DIR") {
        return PathBuf::from(path);
    }
    std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("."))
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("audit")
}

fn write_version_file() {
    let directory = audit_dir();
    if std::fs::create_dir_all(&directory).is_ok() {
        let _ = std::fs::write(
            directory.join("daemon.version"),
            native::daemon_version().to_string(),
        );
    }
}

pub fn run_daemon(port: u16) -> Result<(), String> {
    let app = AppState::load()?;
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))
        .map_err(|error| error.to_string())?;
    socket
        .set_reuse_address(false)
        .map_err(|error| error.to_string())?;
    #[cfg(windows)]
    socket
        .set_exclusive_address(true)
        .map_err(|error| error.to_string())?;
    socket
        .bind(&SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into())
        .map_err(|error| {
            format!("常驻服务端口 127.0.0.1:{port} 已被占用（已有 daemon 在线？）: {error}")
        })?;
    socket.listen(128).map_err(|error| error.to_string())?;
    let listener: TcpListener = socket.into();
    write_version_file();
    if app.policy.idle_timeout_minutes > 0.0 {
        let idle = Arc::downgrade(&app);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let Some(app) = idle.upgrade() else { return };
                app.bindings.reap();
                let inactive = app
                    .last_activity
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .elapsed();
                let expired = inactive.as_secs_f64() >= app.policy.idle_timeout_minutes * 60.0;
                if expired
                    && app.active_writes.load(std::sync::atomic::Ordering::SeqCst) == 0
                    && app.bindings.count() == 0
                    && !app.estop.is_frozen()
                {
                    let _ = app.audit.record_event("服务停止", "idle自停");
                    app.shutdown();
                    std::process::exit(0);
                }
            }
        });
    }
    let pool = WorkerPool::new(4);
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let app = app.clone();
                if pool.execute(move || handle(stream, app)).is_err() {
                    return Err("worker pool stopped".into());
                }
            }
            Err(error) => eprintln!("accept failed: {error}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn http_body_limit_is_fixed() {
        assert_eq!(MAX_HEADERS, 16384);
        assert_eq!(MAX_BODY, 131072);
    }

    #[test]
    fn loopback_binding_uses_real_os_port() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        assert!(listener.local_addr().unwrap().port() > 0);
    }
}
