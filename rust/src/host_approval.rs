use crate::approval::Decision;
use crate::request::CancellationToken;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct HostApprovalConfig {
    url: String,
    token: String,
}

impl HostApprovalConfig {
    pub fn from_env() -> Result<Option<Self>, String> {
        let url = std::env::var("DESKPILOT_AAW_APPROVAL_URL").unwrap_or_default();
        let token = std::env::var("DESKPILOT_AAW_APPROVAL_TOKEN").unwrap_or_default();
        if url.is_empty() && token.is_empty() {
            return Ok(None);
        }
        if url.is_empty() || token.is_empty() {
            return Err("宿主审批 URL 与 token 必须同时配置".into());
        }
        let endpoint = url
            .strip_prefix("http://")
            .ok_or_else(|| "宿主审批仅支持回环 HTTP".to_string())?;
        let (authority, _) = endpoint.split_once('/').unwrap_or((endpoint, ""));
        let host = authority
            .rsplit_once(':')
            .map(|(host, _)| host)
            .unwrap_or(authority);
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Err("宿主审批 URL 必须指向回环地址".into());
        }
        Ok(Some(Self { url, token }))
    }

    fn endpoint(&self) -> Result<(String, u16, String), String> {
        let endpoint = self.url.trim_start_matches("http://");
        let (authority, path) = endpoint.split_once('/').unwrap_or((endpoint, ""));
        let (host, port) = authority
            .rsplit_once(':')
            .map(|(host, port)| (host, port.parse::<u16>().unwrap_or(80)))
            .unwrap_or((authority, 80));
        Ok((host.to_string(), port, format!("/{path}")))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &self,
        session_id: Option<&str>,
        tool: &str,
        process: &str,
        title: &str,
        level: &str,
        ttl_seconds: f64,
        cancelled: &CancellationToken,
    ) -> Result<Decision, String> {
        if session_id.is_none_or(str::is_empty) {
            return Err("宿主审批缺少可信会话标识".into());
        }
        let (host, port, path) = self.endpoint()?;
        let mut stream = TcpStream::connect_timeout(
            &format!("{host}:{port}")
                .parse()
                .map_err(|error| format!("宿主审批地址非法: {error}"))?,
            Duration::from_millis(500),
        )
        .map_err(|error| format!("宿主审批连接失败: {error}"))?;
        stream
            .set_read_timeout(Some(Duration::from_millis(250)))
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let body = json!({
            "session_id": session_id.unwrap_or(""),
            "tool": tool,
            "process": process,
            "window_title": title,
            "level": level,
            "ttl_seconds": ttl_seconds,
        })
        .to_string();
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nX-DeskPilot-Host-Token: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.token,
            body.len()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| format!("宿主审批发送失败: {error}"))?;
        let deadline = Instant::now() + Duration::from_secs_f64(ttl_seconds.max(1.0));
        let mut response = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            if cancelled.is_cancelled() {
                return Err("CANCELLED".into());
            }
            if Instant::now() >= deadline {
                return Err("宿主审批超时".into());
            }
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => response.extend_from_slice(&chunk[..read]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => return Err(format!("宿主审批读取失败: {error}")),
            }
            if response.len() > 64 * 1024 {
                return Err("宿主审批响应过大".into());
            }
        }
        let text = String::from_utf8(response).map_err(|error| error.to_string())?;
        let (head, body) = text.split_once("\r\n\r\n").ok_or("宿主审批响应不完整")?;
        if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
            return Err(format!(
                "宿主审批 HTTP 状态异常: {}",
                head.lines().next().unwrap_or("")
            ));
        }
        let value: Value =
            serde_json::from_str(body).map_err(|error| format!("宿主审批 JSON 非法: {error}"))?;
        match value["decision"].as_str().unwrap_or("") {
            "approve_once" => Ok(Decision::ApproveOnce),
            "approve_session" => Ok(Decision::ApproveSession),
            "approve_always" => Ok(Decision::ApproveAlways),
            "timeout" => Ok(Decision::Timeout),
            "cancelled" => Ok(Decision::Cancelled),
            "deny" => Ok(Decision::Deny),
            _ => Err("宿主审批返回未知决定".into()),
        }
    }
}
