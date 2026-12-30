use crate::app::AppState;
use crate::native;
use crate::request::CancellationToken;
use crate::tool_result;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct BrowserInstance {
    pub hwnd: isize,
    pub port: u16,
    pub ws_path: String,
    pub pid: u32,
    pub owned: bool,
}

fn error(code: &str, message: impl Into<String>) -> Value {
    tool_result(false, code, message, Value::Null)
}

fn binary() -> Result<PathBuf, Value> {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ];
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .ok_or_else(|| {
            error(
                "WINDOW_GONE",
                "未找到可共管的浏览器(Edge/Chrome 均无);请安装 Microsoft Edge 后重试",
            )
        })
}

fn port_alive(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().unwrap(),
        Duration::from_millis(300),
    )
    .is_ok()
}

fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut exit_code = 0u32;
        let alive = GetExitCodeProcess(process, &mut exit_code).is_ok() && exit_code == 259;
        let _ = CloseHandle(process);
        alive
    }
}

pub struct OwnedJob(windows::Win32::Foundation::HANDLE);

unsafe impl Send for OwnedJob {}

impl Drop for OwnedJob {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

impl OwnedJob {
    fn for_process(pid: u32) -> Result<Self, Value> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };
        unsafe {
            let job = CreateJobObjectW(None, None).map_err(|os_error| {
                error("WINDOW_GONE", format!("浏览器回收守卫创建失败: {os_error}"))
            })?;
            let guard = Self(job);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .map_err(|os_error| {
                error("WINDOW_GONE", format!("浏览器回收策略设置失败: {os_error}"))
            })?;
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid).map_err(
                |os_error| error("WINDOW_GONE", format!("浏览器进程接管失败: {os_error}")),
            )?;
            let assigned = AssignProcessToJobObject(job, process);
            let _ = CloseHandle(process);
            assigned.map_err(|os_error| {
                error("WINDOW_GONE", format!("浏览器回收守卫绑定失败: {os_error}"))
            })?;
            Ok(guard)
        }
    }
}

pub fn cleanup_profile(profile: &Path) -> Result<(), String> {
    let script = r#"
$profilePath = $env:DESKPILOT_GUARDIAN_PROFILE
$targets = @(Get-CimInstance Win32_Process | Where-Object {
    ($_.Name -eq 'msedge.exe' -or $_.Name -eq 'chrome.exe') -and
    $_.CommandLine -and
    $_.CommandLine.IndexOf($profilePath, [System.StringComparison]::OrdinalIgnoreCase) -ge 0
})
$roots = @($targets | Where-Object { $_.CommandLine -notlike '*--type=*' })
foreach ($root in $roots) {
    & taskkill.exe /PID $root.ProcessId /T /F | Out-Null
}
if ($roots.Count -eq 0) {
    foreach ($target in $targets) {
        Stop-Process -Id $target.ProcessId -Force -ErrorAction SilentlyContinue
    }
}
"#;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("DESKPILOT_GUARDIAN_PROFILE", profile)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("浏览器清理进程启动失败: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "浏览器清理失败: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

pub fn run_guardian(owner_pid: u32, profile: &Path) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    unsafe {
        if let Ok(owner) = OpenProcess(PROCESS_SYNCHRONIZE, false, owner_pid) {
            WaitForSingleObject(owner, u32::MAX);
            let _ = CloseHandle(owner);
        }
    }
    cleanup_profile(profile)
}

fn spawn_guardian(profile: &Path) -> Result<std::process::Child, Value> {
    use std::os::windows::process::CommandExt;
    let executable = std::env::current_exe()
        .map_err(|os_error| error("WINDOW_GONE", format!("浏览器守护路径不可得: {os_error}")))?;
    Command::new(executable)
        .arg("--browser-guardian")
        .arg(std::process::id().to_string())
        .arg(profile)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x00000008)
        .spawn()
        .map_err(|os_error| error("WINDOW_GONE", format!("浏览器退出守护启动失败: {os_error}")))
}

fn hwnd_of_pid(pid: u32) -> isize {
    native::find_windows(None, None, None)
        .ok()
        .and_then(|windows| {
            windows
                .into_iter()
                .find(|window| native::pid_of_hwnd(window.hwnd) == pid)
                .map(|window| window.hwnd)
        })
        .unwrap_or(0)
}

pub(crate) fn profile() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("DeskPilot")
        .join("browser-profile")
}

fn pid_from_profile(profile: &Path) -> Option<u32> {
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "Get-CimInstance Win32_Process | Where-Object {{ $_.Name -eq 'msedge.exe' -and $_.CommandLine -like '*{}*' }} | Select-Object ProcessId,CommandLine | ConvertTo-Json -Depth 2",
                profile.display()
            ),
        ])
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let candidates: Vec<&Value> = if value.is_array() {
        value.as_array()?.iter().collect()
    } else {
        vec![&value]
    };
    candidates.iter().find_map(|candidate| {
        let command = candidate["CommandLine"].as_str().unwrap_or("");
        if command.contains("--type=") {
            return None;
        }
        candidate["ProcessId"].as_u64().map(|pid| pid as u32)
    })
}

fn adopt(profile: &Path, owned: bool, pid: Option<u32>) -> Option<BrowserInstance> {
    let lines = std::fs::read_to_string(profile.join("DevToolsActivePort")).ok()?;
    let mut lines = lines.lines();
    let port = lines.next()?.trim().parse().ok()?;
    let ws_path = lines.next()?.trim().to_string();
    if !port_alive(port) {
        return None;
    }
    let pid = pid
        .filter(|candidate| hwnd_of_pid(*candidate) != 0)
        .or_else(|| pid_from_profile(profile))
        .or_else(|| {
            native::find_windows(None, Some("msedge.exe"), None)
                .ok()
                .and_then(|windows| {
                    windows
                        .first()
                        .map(|window| native::pid_of_hwnd(window.hwnd))
                })
        })?;
    Some(BrowserInstance {
        hwnd: hwnd_of_pid(pid),
        port,
        ws_path,
        pid,
        owned,
    })
}

fn resolve_hwnd(mut instance: BrowserInstance) -> Result<BrowserInstance, Value> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while instance.hwnd == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        instance.hwnd = hwnd_of_pid(instance.pid);
    }
    if instance.hwnd == 0 {
        Err(error("WINDOW_GONE", "共管浏览器主窗口未就绪"))
    } else {
        Ok(instance)
    }
}

pub fn ensure_instance(app: &AppState) -> Result<BrowserInstance, Value> {
    if let Some(instance) = app
        .browser_instance
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
    {
        if port_alive(instance.port) && process_alive(instance.pid) {
            return Ok(instance);
        }
        *app.browser_client
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        let _ = app.audit.record_event(
            "共管实例死亡",
            &format!("hwnd={} port={}", instance.hwnd, instance.port),
        );
    }
    let profile = profile();
    std::fs::create_dir_all(&profile)
        .map_err(|os_error| error("INTERNAL_ERROR", os_error.to_string()))?;
    if let Some(instance) = adopt(&profile, false, None) {
        *app.browser_instance
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(instance.clone());
        return Ok(instance);
    }
    let binary = binary()?;
    let _ = std::fs::remove_file(profile.join("DevToolsActivePort"));
    let child = Command::new(&binary)
        .arg("--remote-debugging-port=0")
        .arg("--force-renderer-accessibility")
        .arg(format!("--user-data-dir={}", profile.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|os_error| error("WINDOW_GONE", format!("共管浏览器拉起失败: {os_error}")))?;
    let pid = child.id();
    let job = match OwnedJob::for_process(pid) {
        Ok(job) => job,
        Err(result) => {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .output();
            return Err(result);
        }
    };
    *app.browser_job
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(job);
    match spawn_guardian(&profile) {
        Ok(guardian) => {
            *app.browser_guardian
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(guardian);
        }
        Err(result) => {
            app.shutdown();
            return Err(result);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    let instance = loop {
        if let Some(instance) = adopt(&profile, true, Some(pid)) {
            break instance;
        }
        if Instant::now() >= deadline {
            app.shutdown();
            return Err(error(
                "WINDOW_GONE",
                format!(
                    "共管浏览器拉起后 DevToolsActivePort 不可读({})",
                    profile.display()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    *app.browser_instance
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(instance.clone());
    let instance = app
        .browser_instance
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
        .unwrap();
    let _ = app.audit.record_event(
        "共管实例拉起",
        &format!(
            "pid={} port={} binary={}",
            instance.pid,
            instance.port,
            binary.display()
        ),
    );
    Ok(instance)
}

pub struct WebSocket {
    stream: TcpStream,
    buffer: Vec<u8>,
    next_id: u64,
    session_id: Option<String>,
    context_id: Option<i64>,
    target_key: String,
    target_id: Option<String>,
    cancelled: CancellationToken,
    read_deadline: Instant,
}

impl WebSocket {
    fn connect(instance: &BrowserInstance, cancelled: &CancellationToken) -> Result<Self, String> {
        let mut stream = TcpStream::connect_timeout(
            &format!("127.0.0.1:{}", instance.port).parse().unwrap(),
            Duration::from_millis(100),
        )
        .map_err(|error| error.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: AAECAwQFBgcICQoLDA0ODw==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            instance.ws_path, instance.port
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| error.to_string())?;
        let mut response = Vec::new();
        let mut chunk = [0u8; 1024];
        let deadline = Instant::now() + Duration::from_secs(5);
        while !response.windows(4).any(|window| window == b"\r\n\r\n") {
            if cancelled.is_cancelled() {
                return Err("CANCELLED".into());
            }
            if Instant::now() >= deadline {
                return Err("CDP_TIMEOUT".into());
            }
            match stream.read(&mut chunk) {
                Ok(0) => return Err("WebSocket 握手提前关闭".into()),
                Ok(read) => response.extend_from_slice(&chunk[..read]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => return Err(error.to_string()),
            }
            if response.len() > 16384 {
                return Err("WebSocket 握手过大".into());
            }
        }
        if !response.starts_with(b"HTTP/1.1 101") {
            return Err(format!(
                "WebSocket 握手失败: {}",
                String::from_utf8_lossy(&response[..response.len().min(200)])
            ));
        }
        let body = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|index| response[index + 4..].to_vec())
            .unwrap_or_default();
        Ok(Self {
            stream,
            buffer: body,
            next_id: 0,
            session_id: None,
            context_id: None,
            target_key: String::new(),
            target_id: None,
            cancelled: cancelled.clone(),
            read_deadline: deadline,
        })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut frame = vec![0x80 | opcode];
        match payload.len() {
            length @ 0..=125 => frame.push(0x80 | length as u8),
            length @ 126..=65535 => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(length as u16).to_be_bytes());
            }
            length => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(length as u64).to_be_bytes());
            }
        }
        let mask = [0x13, 0x37, 0x42, 0x59];
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );
        self.stream
            .write_all(&frame)
            .map_err(|error| error.to_string())
    }

    fn read_exact(&mut self, length: usize) -> Result<Vec<u8>, String> {
        while self.buffer.len() < length {
            if self.cancelled.is_cancelled() {
                return Err("CANCELLED".into());
            }
            if Instant::now() >= self.read_deadline {
                return Err("CDP_TIMEOUT".into());
            }
            let mut chunk = [0u8; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err("WebSocket 已关闭".into()),
                Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(self.buffer.drain(..length).collect())
    }

    fn recv_frame(&mut self) -> Result<(u8, Vec<u8>), String> {
        let header = self.read_exact(2)?;
        let opcode = header[0] & 0x0f;
        let masked = header[1] & 0x80 != 0;
        let mut length = (header[1] & 0x7f) as usize;
        if length == 126 {
            length = u16::from_be_bytes(self.read_exact(2)?.try_into().unwrap()) as usize;
        } else if length == 127 {
            length = usize::try_from(u64::from_be_bytes(self.read_exact(8)?.try_into().unwrap()))
                .map_err(|_| "帧过长")?;
        }
        if length > 16 * 1024 * 1024 {
            return Err("WebSocket 帧超过 16 MiB".into());
        }
        let mask = if masked {
            Some(self.read_exact(4)?)
        } else {
            None
        };
        let mut payload = self.read_exact(length)?;
        if let Some(mask) = mask {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        Ok((opcode, payload))
    }

    fn recv_json(&mut self) -> Result<Value, String> {
        loop {
            let (opcode, payload) = self.recv_frame()?;
            match opcode {
                1 => return serde_json::from_slice(&payload).map_err(|error| error.to_string()),
                9 => self.send_frame(10, &payload)?,
                8 => return Err("WebSocket 关闭帧".into()),
                _ => {}
            }
        }
    }

    fn command(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.read_deadline = Instant::now() + Duration::from_secs(5);
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({"id": id, "method": method});
        if !params.is_null() {
            message["params"] = params;
        }
        if let Some(session) = &self.session_id {
            message["sessionId"] = json!(session);
        }
        self.send_frame(
            1,
            &serde_json::to_vec(&message).map_err(|error| error.to_string())?,
        )
        .map_err(|os_error| error("WINDOW_GONE", format!("CDP 发送失败: {os_error}")))?;
        loop {
            let frame = self.recv_json().map_err(|os_error| {
                if os_error == "CANCELLED" {
                    error("CANCELLED", "Request cancelled")
                } else {
                    error("WINDOW_GONE", format!("CDP 接收失败: {os_error}"))
                }
            })?;
            if frame["id"] == id {
                if frame["error"].is_object() {
                    return Err(error(
                        "INTERNAL_ERROR",
                        format!("CDP {method} 失败: {}", frame["error"]),
                    ));
                }
                return Ok(frame["result"].clone());
            }
        }
    }

    fn attach(&mut self, target_id: Option<&str>, frame_id: Option<&str>) -> Result<(), Value> {
        let targets = self.command("Target.getTargets", Value::Null)?;
        let page = targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|target| {
                target["type"] == "page"
                    && (target_id.is_none()
                        || target["targetId"].as_str() == target_id
                        || target["targetId"].as_str() == frame_id)
            })
            .or_else(|| {
                targets["targetInfos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|target| target["type"] == "page" && target_id.is_none())
            })
            .ok_or_else(|| error("ELEMENT_NOT_FOUND", "共管实例无匹配的页面或 frame 目标"))?;
        let result = self.command(
            "Target.attachToTarget",
            json!({"targetId": page["targetId"], "flatten": true}),
        )?;
        self.session_id = result["sessionId"].as_str().map(str::to_string);
        if self.session_id.is_none() {
            return Err(error("INTERNAL_ERROR", "CDP attach 未返回 sessionId"));
        }
        if let Some(frame_id) = frame_id {
            if page["targetId"].as_str() != Some(frame_id) {
                let world = self.command(
                    "Page.createIsolatedWorld",
                    json!({"frameId": frame_id, "worldName": "deskpilot-aaw"}),
                )?;
                self.context_id = world["executionContextId"].as_i64();
                if self.context_id.is_none() {
                    return Err(error("ELEMENT_NOT_FOUND", "frame 隔离 world 创建失败"));
                }
            }
        }
        self.target_key = format!("{}:{}", target_id.unwrap_or(""), frame_id.unwrap_or(""));
        self.target_id = page["targetId"].as_str().map(str::to_string);
        Ok(())
    }

    fn eval(&mut self, expression: &str) -> Result<Value, Value> {
        let mut message = json!({"expression": expression, "returnByValue": true});
        if let Some(context_id) = self.context_id {
            message["contextId"] = json!(context_id);
        }
        let result = self.command("Runtime.evaluate", message)?;
        Ok(result["result"]["value"].clone())
    }

    fn call_function_on(
        &mut self,
        object_id: &str,
        declaration: &str,
        arguments: Vec<Value>,
    ) -> Result<Value, Value> {
        let message = json!({
            "objectId": object_id,
            "functionDeclaration": declaration,
            "arguments": arguments,
            "returnByValue": true,
            "awaitPromise": true,
        });
        let result = self.command("Runtime.callFunctionOn", message)?;
        if result["exceptionDetails"].is_object() {
            return Err(error(
                "INTERNAL_ERROR",
                format!("页面语义动作失败: {}", result["exceptionDetails"]),
            ));
        }
        Ok(result["result"]["value"].clone())
    }
}

fn client(
    app: &AppState,
    instance: &BrowserInstance,
    target_id: Option<&str>,
    frame_id: Option<&str>,
    cancelled: &CancellationToken,
) -> Result<WebSocket, Value> {
    if let Some(mut client) = app
        .browser_client
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
    {
        if client.target_key == format!("{}:{}", target_id.unwrap_or(""), frame_id.unwrap_or("")) {
            client.cancelled = cancelled.clone();
            return Ok(client);
        }
    }
    let mut client = WebSocket::connect(instance, cancelled).map_err(|os_error| {
        if os_error == "CANCELLED" {
            error("CANCELLED", "Request cancelled")
        } else {
            error("WINDOW_GONE", os_error)
        }
    })?;
    client.attach(target_id, frame_id)?;
    Ok(client)
}

fn ax_prop(node: &Value, name: &str) -> Value {
    node["properties"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|property| property["name"] == name)
        .map(|property| property["value"]["value"].clone())
        .unwrap_or(Value::Null)
}

fn role_control(role: &str) -> Option<&'static str> {
    match role {
        "button" => Some("ButtonControl"),
        "link" => Some("HyperlinkControl"),
        "textbox" | "searchbox" => Some("EditControl"),
        "checkbox" => Some("CheckBoxControl"),
        "combobox" => Some("ComboBoxControl"),
        "StaticText" => Some("TextControl"),
        "image" => Some("ImageControl"),
        "list" => Some("ListControl"),
        "listitem" => Some("ListItemControl"),
        "heading" => Some("TextControl"),
        "dialog" => Some("WindowControl"),
        _ => None,
    }
}

fn ax_nodes(client: &mut WebSocket) -> Result<Vec<Value>, Value> {
    client.command("Accessibility.enable", Value::Null)?;
    let result = client.command("Accessibility.getFullAXTree", Value::Null)?;
    Ok(result["nodes"].as_array().cloned().unwrap_or_default())
}

fn normalize_ax(nodes: &[Value], truncated: &mut bool) -> Vec<Value> {
    *truncated = nodes.len() > 800;
    nodes.iter().take(800).map(|node| {
        let role = node["role"]["value"].as_str().unwrap_or("").to_string();
        let control = role_control(&role).map(str::to_string);
        let mut element = json!({
            "name": node["name"]["value"].as_str().unwrap_or(""),
            "rect": Value::Null,
            "interactable": ax_prop(node, "focusable").as_bool().unwrap_or(false),
            "state": {"checked": ax_prop(node, "checked"), "expanded": ax_prop(node, "expanded")},
            "control_type": control.clone().unwrap_or_else(|| role.clone()),
        });
        if control.is_none() { element["raw_role"] = json!(role); }
        if role == "heading" { element["state"]["heading"] = json!(true); }
        element
    }).collect()
}

fn frame_metadata(tree: &Value) -> Vec<Value> {
    let mut frames = vec![json!({
        "frame_id": tree["frame"]["id"],
        "parent_id": tree["frame"]["parentId"],
        "url": tree["frame"]["url"],
    })];
    for child in tree["childFrames"].as_array().into_iter().flatten() {
        frames.extend(frame_metadata(child));
    }
    frames
}

fn cdp_snapshot(
    app: &AppState,
    instance: &BrowserInstance,
    params: &Value,
    cancelled: &CancellationToken,
) -> Result<Value, Value> {
    let result = (|| {
        let target_id = params.get("target_id").and_then(Value::as_str);
        let frame_id = params.get("frame_id").and_then(Value::as_str);
        let mut client = client(app, instance, target_id, frame_id, cancelled)?;
        if params.get("detail").and_then(Value::as_str) == Some("targets") {
            let target_result = client.command("Target.getTargets", Value::Null)?;
            let targets: Vec<Value> = target_result["targetInfos"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|target| target["type"] == "page")
                .map(|target| {
                    json!({
                        "target_id": target["targetId"],
                        "title": target["title"],
                        "url": target["url"],
                    })
                })
                .collect();
            let active_target_id = client.target_id.clone();
            let (url, title) = target_result["targetInfos"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|target| target["targetId"].as_str() == active_target_id.as_deref())
                .map(|target| {
                    (
                        target["url"].as_str().unwrap_or("").to_string(),
                        target["title"].as_str().unwrap_or("").to_string(),
                    )
                })
                .unwrap_or_default();
            let frames: Vec<Value> = Vec::new();
            *app.browser_client
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(client);
            return Ok(json!({
                "title": title,
                "url": url,
                "active_tab": title,
                "target_id": active_target_id,
                "frame_id": frame_id,
                "targets": targets,
                "frames": frames,
                "source": "cdp",
                "observation_scope": "target-list",
                "truncated": false,
                "elements": [],
            }));
        }
        let nodes = ax_nodes(&mut client)?;
        let mut truncated = false;
        let mut elements = normalize_ax(&nodes, &mut truncated);
        for element in &mut elements {
            element["target_id"] = json!(client.target_id);
            if let Some(frame_id) = frame_id {
                element["frame_id"] = frame_id.into();
            }
        }
        let url = client
            .eval("location.href")?
            .as_str()
            .unwrap_or("")
            .to_string();
        let title = client
            .eval("document.title")?
            .as_str()
            .unwrap_or("")
            .to_string();
        let target_result = client.command("Target.getTargets", Value::Null)?;
        let targets: Vec<Value> = target_result["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|target| target["type"] == "page")
            .map(|target| {
                json!({
                    "target_id": target["targetId"],
                    "title": target["title"],
                    "url": target["url"],
                })
            })
            .collect();
        let frame_tree = client.command("Page.getFrameTree", Value::Null)?;
        let frames = frame_metadata(&frame_tree["frameTree"]);
        let active_target_id = client.target_id.clone();
        *app.browser_client
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(client);
        Ok(json!({
            "title": title,
            "url": url,
            "active_tab": title,
            "target_id": active_target_id,
            "frame_id": frame_id,
            "targets": targets,
            "frames": frames,
            "source": "cdp",
            "observation_scope": "target-frame",
            "truncated": truncated,
            "elements": elements,
        }))
    })();
    if result.is_err() {
        *app.browser_client
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }
    result
}

fn uia_snapshot(
    hwnd: isize,
    cancelled: &CancellationToken,
    bindings: &crate::binding::BindingManager,
) -> Result<Value, Value> {
    let result = crate::uia::get_ui_tree(&json!({"window": hwnd}), cancelled, bindings);
    if !result["ok"].as_bool().unwrap_or(false) {
        return Err(result);
    }
    let elements = result["data"]["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|element| !element["name"].as_str().unwrap_or("").is_empty())
        .map(|element| {
            json!({
                "name": element["name"], "control_type": element["control_type"],
                "rect": element["rect"], "interactable": element["interactable"], "state": {},
            })
        })
        .collect::<Vec<_>>();
    let title = native::find_windows(None, None, Some(hwnd as i64))
        .ok()
        .and_then(|windows| windows.first().map(|window| window.title.clone()))
        .unwrap_or_default();
    let tabs = result["data"]["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|element| element["control_type"] == "TabItemControl")
        .map(|element| element["name"].as_str().unwrap_or("").to_string())
        .collect::<Vec<_>>();
    let url = crate::uia::read_edit_channels(hwnd, cancelled)
        .ok()
        .and_then(|(_, value)| value)
        .unwrap_or_default();
    Ok(
        json!({"title": title, "url": url, "active_tab": tabs.first().cloned().unwrap_or_default(),
        "tabs": tabs, "source": "uia", "truncated": result["data"]["truncated"], "elements": elements}),
    )
}

fn ocr_snapshot(hwnd: isize, cancelled: &CancellationToken) -> Result<Value, Value> {
    let [left, top, right, bottom] =
        crate::binding::WindowProbe::rect_of(&native::RealWindowProbe, hwnd);
    let image = crate::screenshot::capture(crate::screenshot::Region {
        left,
        top,
        width: right - left,
        height: bottom - top,
    })
    .map_err(|os_error| error("INTERNAL_ERROR", os_error))?;
    let items = crate::ocr::recognize_items(&image, cancelled)
        .map_err(|os_error| error("INTERNAL_ERROR", os_error))?;
    let elements: Vec<Value> = items.into_iter().map(|item| {
        let position = item["position"].as_array().cloned().unwrap_or_default();
        let rect = [left + position[0].as_i64().unwrap() as i32, top + position[1].as_i64().unwrap() as i32,
            left + position[2].as_i64().unwrap() as i32, top + position[3].as_i64().unwrap() as i32];
        json!({"name": item["text"], "control_type": "Text", "rect": rect, "interactable": false, "state": {}})
    }).collect();
    Ok(
        json!({"title": "", "url": "", "active_tab": "", "source": "ocr", "truncated": false, "elements": elements}),
    )
}

pub fn snapshot(app: &AppState, params: &Value, cancelled: &CancellationToken) -> Value {
    match params.get("window") {
        None => match ensure_instance(app)
            .and_then(|instance| cdp_snapshot(app, &instance, params, cancelled))
        {
            Ok(data) => tool_result(true, "", "ok", data),
            Err(error) => error,
        },
        Some(value) => match value.as_i64() {
            Some(hwnd) => {
                let first = uia_snapshot(hwnd as isize, cancelled, &app.bindings);
                match first {
                    Ok(mut data) => {
                        if data["elements"].as_array().is_none_or(Vec::is_empty) {
                            cancelled.sleep(Duration::from_secs(3));
                            match uia_snapshot(hwnd as isize, cancelled, &app.bindings) {
                                Ok(second) => data = second,
                                Err(error) => return error,
                            }
                        }
                        if data["elements"].as_array().is_none_or(Vec::is_empty) {
                            match ocr_snapshot(hwnd as isize, cancelled) {
                                Ok(data) => tool_result(true, "", "ok", data),
                                Err(error) => error,
                            }
                        } else {
                            tool_result(true, "", "ok", data)
                        }
                    }
                    Err(error) => error,
                }
            }
            None => error("INVALID_PARAMS", "参数 window 必须为整数"),
        },
    }
}

fn model_box(model: &Value) -> Result<[f64; 4], Value> {
    let content = model["model"]["content"]
        .as_array()
        .ok_or_else(|| error("INTERNAL_ERROR", "DOM.getBoxModel content 缺失"))?;
    let xs: Vec<f64> = content
        .iter()
        .step_by(2)
        .filter_map(Value::as_f64)
        .collect();
    let ys: Vec<f64> = content
        .iter()
        .skip(1)
        .step_by(2)
        .filter_map(Value::as_f64)
        .collect();
    if xs.is_empty() || ys.is_empty() {
        return Err(error("ELEMENT_NOT_FOUND", "元素盒模型为空"));
    }
    Ok([
        xs.iter().copied().fold(f64::INFINITY, f64::min),
        ys.iter().copied().fold(f64::INFINITY, f64::min),
        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    ])
}

fn partial_element_box(
    client: &mut WebSocket,
    name: &str,
    control_type: &str,
    index: Option<i64>,
) -> Result<Option<([f64; 4], i64)>, Value> {
    client.command("DOM.getDocument", json!({"depth": 0}))?;
    let search = client.command("DOM.performSearch", json!({"query": name}))?;
    let search_id = search["searchId"]
        .as_str()
        .ok_or_else(|| error("INTERNAL_ERROR", "DOM.performSearch 缺 searchId"))?;
    let result_count = search["resultCount"].as_u64().unwrap_or(0);
    if result_count == 0 || result_count > 512 {
        client.command("DOM.discardSearchResults", json!({"searchId": search_id}))?;
        return Ok(None);
    }
    let results = client.command(
        "DOM.getSearchResults",
        json!({"searchId": search_id, "fromIndex": 0, "toIndex": result_count}),
    );
    client.command("DOM.discardSearchResults", json!({"searchId": search_id}))?;
    let results = results?;
    let mut found = Vec::new();
    for node_id in results["nodeIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
    {
        let tree = client.command(
            "Accessibility.getPartialAXTree",
            json!({"nodeId": node_id, "fetchRelatives": false}),
        )?;
        let mut candidate = tree["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|node| {
                (node["name"]["value"].as_str().unwrap_or("").contains(name)
                    && (control_type.is_empty()
                        || node["role"]["value"]
                            .as_str()
                            .and_then(role_control)
                            .is_some_and(|role| role == control_type)))
                .then(|| node["backendDOMNodeId"].as_i64())
                .flatten()
            });
        if candidate.is_none() && !control_type.is_empty() {
            if let Some(backend) = tree["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|node| node["backendDOMNodeId"].as_i64())
            {
                if let Ok(model) =
                    client.command("DOM.getBoxModel", json!({"backendNodeId": backend}))
                {
                    if let Ok([left, top, right, bottom]) = model_box(&model) {
                        let hit = client.command(
                            "DOM.getNodeForLocation",
                            json!({
                                "x": ((left + right) / 2.0).round() as i32,
                                "y": ((top + bottom) / 2.0).round() as i32,
                                "pierce": true
                            }),
                        )?;
                        if let Some(hit_node) = hit["nodeId"].as_i64() {
                            let hit_tree = client.command(
                                "Accessibility.getPartialAXTree",
                                json!({"nodeId": hit_node, "fetchRelatives": false}),
                            )?;
                            candidate = hit_tree["nodes"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .find_map(|node| {
                                    (node["name"]["value"].as_str().unwrap_or("").contains(name)
                                        && node["role"]["value"]
                                            .as_str()
                                            .and_then(role_control)
                                            .is_some_and(|role| role == control_type))
                                    .then(|| node["backendDOMNodeId"].as_i64())
                                    .flatten()
                                });
                        }
                    }
                }
            }
        }
        if let Some(backend) = candidate {
            found.push(backend);
        }
    }
    if found.is_empty() {
        return Ok(None);
    }
    if found.len() > 1 && index.is_none() {
        return Err(error(
            "ELEMENT_NOT_FOUND",
            format!("元素命中 {} 处,请用 index 指定", found.len()),
        ));
    }
    let node_id = found
        .get(index.unwrap_or(0).max(0) as usize)
        .ok_or_else(|| error("ELEMENT_NOT_FOUND", "元素 index 越界"))?;
    let model = client.command("DOM.getBoxModel", json!({"backendNodeId": node_id}))?;
    Ok(Some((model_box(&model)?, *node_id)))
}

fn element_box(
    client: &mut WebSocket,
    name: Option<&str>,
    control_type: &str,
    index: Option<i64>,
) -> Result<([f64; 4], i64, &'static str), Value> {
    if let Some(name) = name {
        if let Some((bounds, backend)) = partial_element_box(client, name, control_type, index)? {
            return Ok((bounds, backend, "cdp-partial-axtree"));
        }
    }
    let nodes = ax_nodes(client)?;
    let found: Vec<_> = nodes
        .iter()
        .filter(|node| {
            name.is_some_and(|name| node["name"]["value"].as_str().unwrap_or("").contains(name))
                && (control_type.is_empty()
                    || node["role"]["value"]
                        .as_str()
                        .and_then(role_control)
                        .is_some_and(|role| role == control_type))
        })
        .collect();
    if found.is_empty() {
        return Err(error(
            "ELEMENT_NOT_FOUND",
            format!("页面未找到元素: {name:?}"),
        ));
    }
    if found.len() > 1 && index.is_none() {
        return Err(error(
            "ELEMENT_NOT_FOUND",
            format!("元素命中 {} 处,请用 index 指定", found.len()),
        ));
    }
    let node = found
        .get(index.unwrap_or(0).max(0) as usize)
        .ok_or_else(|| error("ELEMENT_NOT_FOUND", "元素 index 越界"))?;
    let backend = node["backendDOMNodeId"]
        .as_i64()
        .ok_or_else(|| error("ELEMENT_NOT_FOUND", "元素缺 backendDOMNodeId"))?;
    let model = client.command("DOM.getBoxModel", json!({"backendNodeId": backend}))?;
    Ok((model_box(&model)?, backend, "cdp-full-axtree"))
}

fn occluder(x: i32, y: i32, target: isize) -> String {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    if target == 0 {
        return String::new();
    }
    let hit = unsafe { WindowFromPoint(POINT { x, y }) }.0 as isize;
    if hit == 0 || native::root_hwnd(hit) == native::root_hwnd(target) {
        return String::new();
    }
    native::find_windows(None, None, Some(native::root_hwnd(hit) as i64))
        .ok()
        .and_then(|windows| windows.first().map(|window| window.title.clone()))
        .unwrap_or_else(|| "(无标题窗口)".into())
}

pub fn get_rect(app: &AppState, params: &Value, cancelled: &CancellationToken) -> Value {
    let name = params.get("name").and_then(Value::as_str);
    let index = params.get("index").and_then(Value::as_i64);
    let control_type = params
        .get("control_type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let window = params.get("window").and_then(Value::as_i64);
    let result = (|| {
        let (rect, element, target) = if let Some(hwnd) = window {
            let snapshot = uia_snapshot(hwnd as isize, cancelled, &app.bindings)?;
            let found: Vec<_> = snapshot["elements"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|element| {
                    name.is_some_and(|name| element["name"].as_str().unwrap_or("").contains(name))
                        && (control_type.is_empty() || element["control_type"] == control_type)
                })
                .collect();
            if found.is_empty() {
                return Err(error("ELEMENT_NOT_FOUND", format!("未找到元素: {name:?}")));
            }
            if found.len() > 1 && index.is_none() {
                return Err(error("INVALID_PARAMS", "元素多处命中,请用 index 指定"));
            }
            let element = found[index.unwrap_or(0).max(0) as usize];
            let rect: [i32; 4] = serde_json::from_value(element["rect"].clone())
                .map_err(|_| error("ELEMENT_NOT_FOUND", "元素矩形不可得"))?;
            (
                rect,
                json!({"name": element["name"], "control_type": element["control_type"]}),
                hwnd as isize,
            )
        } else {
            let instance = resolve_hwnd(ensure_instance(app)?)?;
            let mut client = client(
                app,
                &instance,
                params.get("target_id").and_then(Value::as_str),
                params.get("frame_id").and_then(Value::as_str),
                cancelled,
            )?;
            let (bounds, _backend, observation_scope) =
                element_box(&mut client, name, control_type, index)?;
            let dpr = client
                .eval("window.devicePixelRatio")?
                .as_f64()
                .unwrap_or(1.0);
            let mut origin = None;
            for _ in 0..20 {
                origin = native::child_rect_by_class(instance.hwnd, "Chrome_RenderWidgetHostHWND")
                    .or_else(|| {
                        native::child_rect_by_class_for_pid(
                            instance.pid,
                            "Chrome_RenderWidgetHostHWND",
                        )
                    });
                if origin.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let origin = origin.ok_or_else(|| error("WINDOW_GONE", "共管实例渲染件子窗口缺失"))?;
            *app.browser_client
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(client);
            (
                [
                    (origin[0] as f64 + bounds[0] * dpr).round() as i32,
                    (origin[1] as f64 + bounds[1] * dpr).round() as i32,
                    (origin[0] as f64 + bounds[2] * dpr).round() as i32,
                    (origin[1] as f64 + bounds[3] * dpr).round() as i32,
                ],
                json!({"name": name.unwrap_or(""), "control_type": control_type, "observation_scope": observation_scope}),
                instance.hwnd,
            )
        };
        let x = (rect[0] + rect[2]) / 2;
        let y = (rect[1] + rect[3]) / 2;
        let monitors =
            crate::screenshot::monitors().map_err(|os_error| error("INTERNAL_ERROR", os_error))?;
        if !monitors.iter().any(|monitor| {
            let [left, top, right, bottom] = monitor.rect;
            left <= x && x < right && top <= y && y < bottom
        }) {
            return Err(error(
                "OUT_OF_BOUNDS",
                format!("元素中心越出渲染窗: {rect:?}"),
            ));
        }
        let top = occluder(x, y, target);
        Ok(
            json!({"rect": rect, "element": element, "occluded": !top.is_empty(), "top_element": top}),
        )
    })();
    match result {
        Ok(data) => tool_result(true, "", "ok", data),
        Err(error) => error,
    }
}

pub fn click(
    app: &AppState,
    params: &Value,
    cancelled: &CancellationToken,
) -> Result<Value, Value> {
    browser_write(app, params, cancelled, true)
}

pub fn type_text(
    app: &AppState,
    params: &Value,
    cancelled: &CancellationToken,
) -> Result<Value, Value> {
    browser_write(app, params, cancelled, false)
}

fn browser_write(
    app: &AppState,
    params: &Value,
    cancelled: &CancellationToken,
    is_click: bool,
) -> Result<Value, Value> {
    let result = (|| {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let control_type = params
            .get("control_type")
            .and_then(Value::as_str)
            .unwrap_or(if is_click {
                "ButtonControl"
            } else {
                "EditControl"
            });
        let index = params.get("index").and_then(Value::as_i64);
        let instance = ensure_instance(app)?;
        let target_id = params.get("target_id").and_then(Value::as_str);
        let frame_id = params.get("frame_id").and_then(Value::as_str);
        let mut client = client(app, &instance, target_id, frame_id, cancelled)?;
        let (_bounds, backend, scope) = element_box(&mut client, Some(name), control_type, index)?;
        let object = client.command("DOM.resolveNode", json!({"backendNodeId": backend}))?;
        let object_id = object["object"]["objectId"]
            .as_str()
            .ok_or_else(|| error("ELEMENT_NOT_FOUND", "元素对象句柄缺失"))?;
        let before = if is_click {
            Some(client.eval("document.body ? document.body.innerText : ''")?)
        } else {
            None
        };
        let value = if is_click {
            client.call_function_on(
                object_id,
                "function() { this.click(); return true; }",
                vec![],
            )?
        } else {
            let text = params
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| error("INVALID_PARAMS", "参数 text 必须为字符串"))?;
            client.call_function_on(
                object_id,
                "function(value) { this.focus(); this.value = value; this.dispatchEvent(new Event('input', { bubbles: true })); this.dispatchEvent(new Event('change', { bubbles: true })); return this.value; }",
                vec![json!({"value": text})],
            )?
        };
        let confirmation = if is_click {
            let after = client.eval("document.body ? document.body.innerText : ''")?;
            json!({
                "status": if before != Some(after) { "confirmed" } else { "unconfirmed" },
                "source": "CDP target text readback",
                "business_time": chrono::Local::now().to_rfc3339(),
            })
        } else {
            let expected = params["text"].as_str().unwrap_or_default();
            let confirmed = value.as_str().is_some_and(|actual| actual == expected);
            if !confirmed {
                return Err(error("TYPE_MISMATCH", "CDP 填值读回不一致"));
            }
            json!({
                "status": "confirmed",
                "source": "CDP value readback",
                "business_time": chrono::Local::now().to_rfc3339(),
            })
        };
        *app.browser_client
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(client);
        Ok(json!({
            "status": "ok",
            "element": {"name": name, "control_type": control_type},
            "target_id": target_id,
            "frame_id": frame_id,
            "observation_scope": scope,
            "confirmation": confirmation,
        }))
    })();
    match result {
        Ok(data) => Ok(data),
        Err(error) => {
            *app.browser_client
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
            Err(error)
        }
    }
}
