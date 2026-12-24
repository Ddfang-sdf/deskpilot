use crate::app::AppState;
use crate::sentinel::{
    ClientState, ConnectFailure, FlagMachine, FrameEffect, MAX_MESSAGE, PIPE_PUBLIC, PIPE_UNFREEZE,
    SentinelClient, handle_message, parse_message,
};
use chrono::Local;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, *};
use windows::Win32::Security::{
    self, GetSidSubAuthority, GetSidSubAuthorityCount, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    ReadFile, WriteFile,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
    NAMED_PIPE_MODE, PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    SetNamedPipeHandleState,
};
use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};
use windows::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, OpenProcess, OpenProcessToken,
    PROCESS_INFORMATION, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, STARTUPINFOW,
};
use windows::core::{PCWSTR, PWSTR};

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

pub struct PipeSession {
    handle: OwnedHandle,
    write_lock: Mutex<()>,
}

impl PipeSession {
    fn new(handle: HANDLE) -> Arc<Self> {
        Arc::new(Self {
            handle: OwnedHandle(handle),
            write_lock: Mutex::new(()),
        })
    }

    pub fn send(&self, message: &Value) -> Result<(), String> {
        let payload = serde_json::to_vec(message).map_err(|error| error.to_string())?;
        self.send_bytes(&payload)
    }

    fn send_bytes(&self, payload: &[u8]) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut written = 0u32;
        unsafe {
            WriteFile(self.handle.raw(), Some(payload), Some(&mut written), None)
                .map_err(|error| format!("WriteFile: {error}"))?;
        }
        if written as usize != payload.len() {
            return Err("管道短写".into());
        }
        Ok(())
    }

    pub fn recv(&self) -> Result<Value, String> {
        let data = self.recv_bytes()?;
        serde_json::from_slice(&data).map_err(|error| format!("管道 JSON 无效: {error}"))
    }

    fn recv_bytes(&self) -> Result<Vec<u8>, String> {
        let mut result = Vec::new();
        loop {
            let mut buffer = vec![0u8; MAX_MESSAGE];
            let mut read = 0u32;
            match unsafe { ReadFile(self.handle.raw(), Some(&mut buffer), Some(&mut read), None) } {
                Ok(()) => {
                    if read == 0 {
                        return Err("管道已关闭".into());
                    }
                    result.extend_from_slice(&buffer[..read as usize]);
                    return Ok(result);
                }
                Err(error) if win32_code(&error) == ERROR_MORE_DATA.0 => {
                    result.extend_from_slice(&buffer[..read as usize]);
                    if result.len() > MAX_MESSAGE * 16 {
                        return Err("管道消息过长".into());
                    }
                }
                Err(error) => return Err(format!("ReadFile: {error}")),
            }
        }
    }
}

fn win32_code(error: &windows::core::Error) -> u32 {
    error.code().0 as u32 & 0xffff
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

pub fn connect_pipe(name: &str, write_only: bool) -> Result<Arc<PipeSession>, ConnectFailure> {
    let access = if write_only {
        GENERIC_WRITE.0
    } else {
        GENERIC_READ.0 | GENERIC_WRITE.0
    };
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide(name).as_ptr()),
            access,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    };
    match handle {
        Ok(handle) => {
            if !write_only {
                let mode = PIPE_READMODE_MESSAGE;
                unsafe { SetNamedPipeHandleState(handle, Some(&mode), None, None) }
                    .map_err(|_| ConnectFailure::Unreachable)?;
            }
            Ok(PipeSession::new(handle))
        }
        Err(error) if win32_code(&error) == ERROR_FILE_NOT_FOUND.0 => Err(ConnectFailure::NotFound),
        Err(_) => Err(ConnectFailure::Unreachable),
    }
}

pub struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
        }
    }
}

pub fn security(sddl: &str) -> Result<(SecurityDescriptor, SECURITY_ATTRIBUTES), String> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(wide(sddl).as_ptr()),
            1,
            &mut descriptor,
            None,
        )
        .map_err(|error| format!("安全描述符创建失败: {error}"))?;
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    Ok((SecurityDescriptor(descriptor), attributes))
}

fn make_pipe(name: &str, unfreeze: bool) -> Result<HANDLE, String> {
    let sddl = if unfreeze {
        "D:(A;;GA;;;SY)(A;;GA;;;BA)"
    } else {
        "D:(A;;GA;;;AU)"
    };
    let (_descriptor, attributes) = security(sddl)?;
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide(name).as_ptr()),
            PIPE_ACCESS_DUPLEX,
            NAMED_PIPE_MODE(PIPE_TYPE_MESSAGE.0 | PIPE_READMODE_MESSAGE.0 | PIPE_WAIT.0),
            PIPE_UNLIMITED_INSTANCES,
            MAX_MESSAGE as u32,
            MAX_MESSAGE as u32,
            0,
            Some(&attributes),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(format!(
            "CreateNamedPipeW: {:?}",
            windows::core::Error::from_thread()
        ))
    } else {
        Ok(handle)
    }
}

fn accept(name: &str, unfreeze: bool) -> Result<Arc<PipeSession>, String> {
    let handle = make_pipe(name, unfreeze)?;
    let session = PipeSession::new(handle);
    if let Err(error) = unsafe { ConnectNamedPipe(handle, None) } {
        if win32_code(&error) != ERROR_PIPE_CONNECTED.0 {
            let _ = unsafe { DisconnectNamedPipe(handle) };
            return Err(format!("ConnectNamedPipe: {error}"));
        }
    }
    Ok(session)
}

#[derive(Default)]
struct Subscribers(Mutex<Vec<Weak<PipeSession>>>);

impl Subscribers {
    fn add(&self, session: &Arc<PipeSession>) {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(Arc::downgrade(session));
    }

    fn broadcast(&self, frame: &Value) {
        let mut sessions = self.0.lock().unwrap_or_else(|error| error.into_inner());
        sessions.retain(|weak| {
            let Some(session) = weak.upgrade() else {
                return false;
            };
            session.send(frame).is_ok()
        });
    }
}

fn record_sentinel_audit(event: &str, detail: &str) {
    let directory = std::env::var_os("ProgramFiles")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Program Files"))
        .join("DeskPilot")
        .join("sentinel-audit");
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("sentinel.jsonl"))
    {
        use std::io::Write;
        let _ = writeln!(
            file,
            "{}",
            json!({"timestamp": Local::now().to_rfc3339(), "event": event, "detail": detail})
        );
    }
}

pub fn serve_public_once(name: &str, machine: Arc<FlagMachine>) -> Result<(), String> {
    let session = accept(name, false)?;
    session.send(&machine.frame())?;
    loop {
        let data = session.recv_bytes()?;
        if let Some(reply) = handle_message(&machine, &data) {
            session.send(&reply)?;
        }
    }
}

pub fn run_server() -> Result<(), String> {
    let machine = Arc::new(FlagMachine::new());
    let subscribers = Arc::new(Subscribers::default());
    let private_machine = machine.clone();
    let private_subscribers = subscribers.clone();
    let guardian = machine.clone();
    thread::spawn(move || {
        let mut attempt = 0usize;
        loop {
            thread::sleep(Duration::from_secs(1));
            if !guardian.frozen()
                || crate::native::find_windows(Some("DeskPilotFreezeCard"), None, None)
                    .is_ok_and(|windows| !windows.is_empty())
            {
                attempt = 0;
                continue;
            }
            if spawn_card() {
                record_sentinel_audit("哨兵卡拉起", "guardian");
                attempt = 0;
            } else {
                thread::sleep(Duration::from_secs([1, 2, 5][attempt.min(2)]));
                attempt += 1;
            }
        }
    });
    thread::spawn(move || {
        loop {
            match accept(PIPE_UNFREEZE, true) {
                Ok(session) => match session.recv_bytes() {
                    Ok(data)
                        if parse_message(&data)
                            .is_some_and(|message| message["cmd"] == "unfreeze")
                            && private_machine.unfreeze() =>
                    {
                        private_subscribers.broadcast(&private_machine.frame());
                        record_sentinel_audit("哨兵落旗", "frozen=false(card)");
                    }
                    _ => record_sentinel_audit("哨兵消息丢弃", "unfreeze-pipe"),
                },
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    });
    loop {
        let session = accept(PIPE_PUBLIC, false)?;
        let machine = machine.clone();
        let subscribers = subscribers.clone();
        thread::spawn(move || {
            subscribers.add(&session);
            if session.send(&machine.frame()).is_err() {
                return;
            }
            loop {
                let Ok(data) = session.recv_bytes() else {
                    return;
                };
                let was_frozen = machine.frozen();
                let changed = match handle_message(&machine, &data) {
                    Some(reply) => {
                        if session.send(&reply).is_err() {
                            return;
                        }
                        was_frozen != machine.frozen()
                    }
                    None => {
                        record_sentinel_audit("哨兵消息丢弃", "public");
                        false
                    }
                };
                if changed {
                    subscribers.broadcast(&machine.frame());
                    record_sentinel_audit("哨兵落旗", "frozen=true");
                }
            }
        });
    }
}

fn task_present() -> bool {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::TaskScheduler::{ITaskService, TaskScheduler};
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::BSTR;
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let empty = VARIANT::default();
            service.Connect(&empty, &empty, &empty, &empty)?;
            service
                .GetFolder(&BSTR::from("\\"))?
                .GetTask(&BSTR::from("\\DeskPilotSentinel"))
        })();
        if initialized.is_ok() {
            CoUninitialize();
        }
        result.is_ok()
    }
}

pub fn start_client(app: &Arc<AppState>) {
    if matches!(
        connect_pipe(PIPE_PUBLIC, false),
        Err(ConnectFailure::NotFound)
    ) && !task_present()
    {
        let _ = app
            .audit
            .record_event("哨兵缺失降级", "管道名不存在且计划任务缺失,降级 ISS-0120");
        return;
    }
    let state = Arc::new(Mutex::new(SentinelClient::new()));
    let session: Arc<Mutex<Option<Arc<PipeSession>>>> = Arc::new(Mutex::new(None));
    let query_state = state.clone();
    app.estop.set_external(Some(Arc::new(move || {
        query_state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .frozen_effective()
    })));
    let report_state = session.clone();
    app.estop
        .add_state_listener(Arc::new(move |frozen, source| {
            if !frozen {
                return;
            }
            let session = report_state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            if let Some(session) = session {
                let _ = session.send(&json!({
                    "cmd": "report", "frozen": true, "source": source,
                    "ts": Local::now().to_rfc3339(),
                }));
            }
        }));
    let app = app.clone();
    thread::spawn(move || {
        let mut retries = 0usize;
        loop {
            match connect_pipe(PIPE_PUBLIC, false) {
                Ok(pipe) => {
                    if !verify_server(&pipe) {
                        let _ = app.audit.record_event(
                            "哨兵身份核验失败",
                            "PID/镜像/完整性级任一不符,按冻结处理",
                        );
                        state
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .apply_connection_result(Err(ConnectFailure::VerifyFailed), true);
                    } else {
                        match pipe.recv() {
                            Ok(frame) => {
                                {
                                    let mut client =
                                        state.lock().unwrap_or_else(|error| error.into_inner());
                                    client.connect(frame);
                                    let reconcile = client
                                        .reconcile_report(app.estop.frozen_local())
                                        .map(str::to_string);
                                    drop(client);
                                    if let Some(source) = reconcile {
                                        let _ = pipe.send(&json!({
                                            "cmd": "report", "frozen": true, "source": source,
                                            "ts": Local::now().to_rfc3339(),
                                        }));
                                    }
                                }
                                *session.lock().unwrap_or_else(|error| error.into_inner()) =
                                    Some(pipe.clone());
                                retries = 0;
                                while let Ok(frame) = pipe.recv() {
                                    let effect = state
                                        .lock()
                                        .unwrap_or_else(|error| error.into_inner())
                                        .apply_frame(frame);
                                    if effect == Some(FrameEffect::Unfreeze) {
                                        let _ =
                                            app.audit.record_event("哨兵推送复位", "哨兵推送解冻");
                                        app.estop.dialog_reset();
                                    }
                                }
                                *session.lock().unwrap_or_else(|error| error.into_inner()) = None;
                                state
                                    .lock()
                                    .unwrap_or_else(|error| error.into_inner())
                                    .disconnect();
                                let _ = app.audit.record_event("哨兵不可达", "连接中断");
                            }
                            Err(_) => {
                                state
                                    .lock()
                                    .unwrap_or_else(|error| error.into_inner())
                                    .disconnect();
                            }
                        }
                    }
                }
                Err(ConnectFailure::NotFound) if !task_present() => {
                    state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .apply_connection_result(Err(ConnectFailure::NotFound), false);
                    let _ = app
                        .audit
                        .record_event("哨兵缺失降级", "管道名不存在且计划任务缺失,降级 ISS-0120");
                    return;
                }
                Err(failure) => {
                    state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .apply_connection_result(Err(failure), true);
                    let _ = app.audit.record_event("哨兵不可达", "连接失败");
                }
            }
            retries += 1;
            let delay = [1.0, 2.0, 5.0][(retries - 1).min(2)];
            thread::sleep(Duration::from_secs_f64(delay));
        }
    });
}

pub fn verify_server(session: &PipeSession) -> bool {
    verify_server_with(session, true)
}

fn verify_server_with(session: &PipeSession, verify_identity: bool) -> bool {
    if !verify_identity {
        return true;
    }
    unsafe {
        let mut pid = 0u32;
        if GetNamedPipeServerProcessId(session.handle.raw(), &mut pid).is_err() {
            return false;
        }
        let process = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(value) => OwnedHandle(value),
            Err(_) => return false,
        };
        let mut buffer = vec![0u16; 512];
        let mut length = buffer.len() as u32;
        if QueryFullProcessImageNameW(
            process.raw(),
            PROCESS_NAME_FORMAT(0),
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
        .is_err()
        {
            return false;
        }
        let image = String::from_utf16_lossy(&buffer[..length as usize]);
        let current = match std::env::current_exe() {
            Ok(value) => value,
            Err(_) => return false,
        };
        if !paths_equal(Path::new(&image), &current) {
            return false;
        }
        let mut token = HANDLE::default();
        if OpenProcessToken(process.raw(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let token = OwnedHandle(token);
        let mut needed = 0u32;
        let _ =
            Security::GetTokenInformation(token.raw(), TokenIntegrityLevel, None, 0, &mut needed);
        if needed == 0 {
            return false;
        }
        let mut information = vec![0u8; needed as usize];
        if Security::GetTokenInformation(
            token.raw(),
            TokenIntegrityLevel,
            Some(information.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .is_err()
        {
            return false;
        }
        let label = &*(information.as_ptr() as *const Security::TOKEN_MANDATORY_LABEL);
        let count = *GetSidSubAuthorityCount(label.Label.Sid) as u32;
        if count == 0 {
            return false;
        }
        *GetSidSubAuthority(label.Label.Sid, count - 1) == 16_384
    }
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .replace('/', "\\")
        .eq_ignore_ascii_case(&right.to_string_lossy().replace('/', "\\"))
}

pub fn spawn_card() -> bool {
    unsafe {
        let mut user_token = HANDLE::default();
        if WTSQueryUserToken(WTSGetActiveConsoleSessionId(), &mut user_token).is_err() {
            return false;
        }
        let user_token = OwnedHandle(user_token);
        let mut linked = Security::TOKEN_LINKED_TOKEN::default();
        let mut needed = 0u32;
        let elevated = Security::GetTokenInformation(
            user_token.raw(),
            Security::TokenLinkedToken,
            Some(&mut linked as *mut Security::TOKEN_LINKED_TOKEN as *mut _),
            size_of::<Security::TOKEN_LINKED_TOKEN>() as u32,
            &mut needed,
        );
        let linked = if elevated.is_ok() {
            Some(OwnedHandle(linked.LinkedToken))
        } else {
            None
        };
        let token = linked.as_ref().map_or(user_token.raw(), OwnedHandle::raw);
        let executable = match std::env::current_exe() {
            Ok(value) => value,
            Err(_) => return false,
        };
        let application = wide(&executable.to_string_lossy());
        let mut command = wide(&format!("\"{}\" --freeze-card", executable.display()));
        let mut desktop = wide("winsta0\\default");
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        let result = CreateProcessAsUserW(
            Some(token),
            PCWSTR(application.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT,
            None,
            PCWSTR::null(),
            &startup,
            &mut process,
        );
        if result.is_ok() {
            let _ = CloseHandle(process.hProcess);
            let _ = CloseHandle(process.hThread);
        }
        result.is_ok()
    }
}

pub fn send_unfreeze() -> bool {
    connect_pipe(PIPE_UNFREEZE, true)
        .is_ok_and(|session| session.send(&json!({"cmd": "unfreeze"})).is_ok())
}

fn integrity_of_process(pid: u32) -> Option<u32> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let process = OwnedHandle(process);
        let mut token = HANDLE::default();
        OpenProcessToken(process.raw(), TOKEN_QUERY, &mut token).ok()?;
        let token = OwnedHandle(token);
        let mut needed = 0u32;
        let _ =
            Security::GetTokenInformation(token.raw(), TokenIntegrityLevel, None, 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut information = vec![0u8; needed as usize];
        Security::GetTokenInformation(
            token.raw(),
            TokenIntegrityLevel,
            Some(information.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .ok()?;
        let label = &*(information.as_ptr() as *const Security::TOKEN_MANDATORY_LABEL);
        let count = *GetSidSubAuthorityCount(label.Label.Sid) as u32;
        (count > 0).then(|| *GetSidSubAuthority(label.Label.Sid, count - 1))
    }
}

pub fn high_il_daemon() -> bool {
    unsafe {
        let sentinel_pid = connect_pipe(PIPE_PUBLIC, true).ok().and_then(|session| {
            let mut pid = 0u32;
            GetNamedPipeServerProcessId(session.handle.raw(), &mut pid)
                .ok()
                .map(|_| pid)
        });
        let snapshot = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(value) => OwnedHandle(value),
            Err(_) => return false,
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let current = std::process::id();
        let mut ok = Process32FirstW(snapshot.raw(), &mut entry).is_ok();
        while ok {
            let length = entry
                .szExeFile
                .iter()
                .position(|value| *value == 0)
                .unwrap_or(entry.szExeFile.len());
            let image = String::from_utf16_lossy(&entry.szExeFile[..length]);
            if image.eq_ignore_ascii_case("deskpilot.exe")
                && entry.th32ProcessID != current
                && Some(entry.th32ProcessID) != sentinel_pid
                && integrity_of_process(entry.th32ProcessID).is_some_and(|level| level >= 12_288)
            {
                return true;
            }
            ok = Process32NextW(snapshot.raw(), &mut entry).is_ok();
        }
    }
    false
}

pub fn client_state_name(state: ClientState) -> &'static str {
    match state {
        ClientState::Unknown => "unknown",
        ClientState::Connected => "connected",
        ClientState::Unreachable => "unreachable",
        ClientState::Degraded => "degraded",
    }
}
