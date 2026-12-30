use crate::binding::WindowProbe;
use crate::policy::Policy;
use crate::request::CancellationToken;
use crate::{VERSION, tool_result};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType,
    TokenElevationTypeFull,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, GetUserObjectInformationW,
    OpenInputDesktop, USER_OBJECT_INFORMATION_INDEX,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GA_ROOT, GetAncestor, GetClassNameW, GetCursorPos,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible,
};
use windows::core::{BOOL, PWSTR};

const INVALID_PARAMS: &str = "INVALID_PARAMS";
const INTERNAL_ERROR: &str = "INTERNAL_ERROR";
const SECURE_DESKTOP: &str = "SECURE_DESKTOP";
const TIMEOUT: &str = "TIMEOUT";

#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub process: String,
    pub rect: [i32; 4],
    pub visible: bool,
}

impl WindowInfo {
    pub fn to_json(&self) -> Value {
        json!({"hwnd": self.hwnd, "title": self.title, "process": self.process, "rect": self.rect, "visible": self.visible})
    }
}

fn invalid(message: impl Into<String>) -> Value {
    tool_result(false, INVALID_PARAMS, message, Value::Null)
}

fn secure_desktop_active() -> Result<bool, String> {
    unsafe {
        let desktop = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(1))
            .map_err(|error| format!("OpenInputDesktop: {error}"))?;
        let mut needed = 0u32;
        let _ = GetUserObjectInformationW(
            HANDLE(desktop.0),
            USER_OBJECT_INFORMATION_INDEX(2),
            None,
            0,
            Some(&mut needed),
        );
        let result = if needed == 0 {
            Err("desktop name length unavailable".to_string())
        } else {
            let mut buffer = vec![0u16; needed as usize / 2 + 1];
            let call = GetUserObjectInformationW(
                HANDLE(desktop.0),
                USER_OBJECT_INFORMATION_INDEX(2),
                Some(buffer.as_mut_ptr().cast()),
                needed,
                Some(&mut needed),
            );
            if call.is_ok() {
                let end = buffer
                    .iter()
                    .position(|value| *value == 0)
                    .unwrap_or(buffer.len());
                Ok(!String::from_utf16_lossy(&buffer[..end]).eq_ignore_ascii_case("Default"))
            } else {
                Err(format!("GetUserObjectInformationW: {:?}", call.err()))
            }
        };
        CloseDesktop(desktop).map_err(|error| format!("CloseDesktop: {error}"))?;
        result
    }
}

fn reject_secure_desktop() -> Value {
    tool_result(
        false,
        SECURE_DESKTOP,
        "安全桌面激活（锁屏/UAC 裁决中）：人类不可视，一切操作（含截屏/读取）已禁止；人类回到桌面后自动恢复，请稍后重试",
        Value::Null,
    )
}

pub fn pid_of_hwnd(hwnd: isize) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) };
    pid
}

pub fn root_hwnd(hwnd: isize) -> isize {
    unsafe { GetAncestor(HWND(hwnd as *mut _), GA_ROOT).0 as isize }
}

pub fn first_child_by_classes(hwnd: isize, classes: &[&str]) -> Option<isize> {
    struct Search<'a> {
        classes: &'a [&'a str],
        result: Option<isize>,
    }
    unsafe extern "system" fn callback(child: HWND, data: LPARAM) -> BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        let mut class = [0u16; 256];
        let length = unsafe { GetClassNameW(child, &mut class) } as usize;
        let class = String::from_utf16_lossy(&class[..length]);
        if search
            .classes
            .iter()
            .any(|wanted| class.eq_ignore_ascii_case(wanted))
        {
            search.result = Some(child.0 as isize);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut search = Search {
        classes,
        result: None,
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(HWND(hwnd as *mut _)),
            Some(callback),
            LPARAM(&mut search as *mut _ as isize),
        );
    }
    search.result
}

pub fn child_rect_by_class(hwnd: isize, class_name: &str) -> Option<[i32; 4]> {
    struct Search<'a> {
        class_name: &'a str,
        result: Option<[i32; 4]>,
    }
    unsafe extern "system" fn callback(child: HWND, data: LPARAM) -> BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        let mut class = [0u16; 256];
        let length = unsafe { GetClassNameW(child, &mut class) };
        let class = String::from_utf16_lossy(&class[..length as usize]);
        if class == search.class_name {
            let mut rect = RECT::default();
            let _ = unsafe { GetWindowRect(child, &mut rect) };
            search.result = Some([rect.left, rect.top, rect.right, rect.bottom]);
            return false.into();
        }
        true.into()
    }
    let mut search = Search {
        class_name,
        result: None,
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(HWND(hwnd as *mut _)),
            Some(callback),
            LPARAM(&mut search as *mut Search as isize),
        );
    }
    search.result
}

pub fn child_rect_by_class_for_pid(pid: u32, class_name: &str) -> Option<[i32; 4]> {
    struct Search<'a> {
        pid: u32,
        class_name: &'a str,
        result: Option<[i32; 4]>,
    }
    unsafe extern "system" fn callback(hwnd: HWND, data: LPARAM) -> BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        if pid_of_hwnd(hwnd.0 as isize) == search.pid {
            search.result = child_rect_by_class(hwnd.0 as isize, search.class_name);
            if search.result.is_some() {
                return false.into();
            }
        }
        true.into()
    }
    let mut search = Search {
        pid,
        class_name,
        result: None,
    };
    unsafe {
        let _ = EnumWindows(Some(callback), LPARAM(&mut search as *mut Search as isize));
    }
    search.result
}

fn process_name(pid: u32) -> String {
    unsafe {
        let process = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(value) => value,
            Err(_) => return String::new(),
        };
        let mut buffer = vec![0u16; 512];
        let mut length = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(process);
        if result.is_err() {
            return String::new();
        }
        Path::new(&String::from_utf16_lossy(&buffer[..length as usize]))
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    }
}

unsafe extern "system" fn enum_callback(hwnd: HWND, data: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(data.0 as *mut Vec<WindowInfo>) };
    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    if !visible {
        return true.into();
    }
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return true.into();
    }
    let mut title = vec![0u16; length as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut title) };
    if copied <= 0 {
        return true.into();
    }
    let title = String::from_utf16_lossy(&title[..copied as usize]);
    if title.trim().is_empty() {
        return true.into();
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let mut rect = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
    windows.push(WindowInfo {
        hwnd: hwnd.0 as isize,
        title,
        process: process_name(pid),
        rect: [rect.left, rect.top, rect.right, rect.bottom],
        visible,
    });
    true.into()
}

pub fn normalize_process_name(process: &str) -> String {
    process
        .trim()
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_lowercase()
}

pub fn process_matches(actual: &str, query: &str) -> bool {
    let actual = normalize_process_name(actual);
    let query = normalize_process_name(query);
    actual == query || actual.strip_suffix(".exe") == Some(query.as_str())
}

pub fn find_windows(
    title: Option<&str>,
    process: Option<&str>,
    hwnd: Option<i64>,
) -> Result<Vec<WindowInfo>, String> {
    let mut windows: Vec<WindowInfo> = Vec::new();
    unsafe {
        EnumWindows(
            Some(enum_callback),
            LPARAM(&mut windows as *mut Vec<WindowInfo> as isize),
        )
        .map_err(|error| format!("EnumWindows: {error}"))?;
    }
    let title = title.map(str::to_lowercase);
    let process = process.map(|value| value.trim().to_lowercase());
    Ok(windows
        .into_iter()
        .filter(|window| {
            title
                .as_ref()
                .is_none_or(|needle| window.title.to_lowercase().contains(needle))
                && process
                    .as_ref()
                    .is_none_or(|needle| process_matches(&window.process, needle))
                && hwnd.is_none_or(|needle| window.hwnd as i64 == needle)
        })
        .collect())
}

fn get_cursor() -> Result<Value, String> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.map_err(|error| format!("GetCursorPos: {error}"))?;
    Ok(json!({"x": point.x, "y": point.y}))
}

fn object_params(params: &Value) -> Result<&serde_json::Map<String, Value>, Value> {
    params.as_object().ok_or_else(|| invalid("参数必须为映射"))
}

fn string_param<'a>(
    params: &'a serde_json::Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, Value> {
    match params.get(name) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(invalid(format!("参数 {name} 必须为字符串"))),
    }
}

fn number_param(
    params: &serde_json::Map<String, Value>,
    name: &str,
    default: f64,
) -> Result<f64, Value> {
    match params.get(name) {
        None => Ok(default),
        Some(value) if value.is_number() => Ok(value.as_f64().unwrap_or(default)),
        Some(_) => Err(invalid(format!("参数 {name} 必须为数值"))),
    }
}

fn find_window_tool(params: &Value) -> Value {
    let params = match object_params(params) {
        Ok(value) => value,
        Err(error) => return error,
    };
    let title = match string_param(params, "title") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let process = match string_param(params, "process") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let hwnd = match params.get("hwnd") {
        None => None,
        Some(value) => match value.as_i64() {
            Some(value) => Some(value),
            None => return invalid("参数 hwnd 必须为整数"),
        },
    };
    if title.is_none() && process.is_none() && hwnd.is_none() {
        return invalid("参数 title/process/hwnd 至少提供一个");
    }
    match find_windows(title, process, hwnd) {
        Ok(windows) => {
            if windows.is_empty() {
                tool_result(
                    true,
                    "",
                    "未找到目标窗口，可改按进程名(process)或句柄(hwnd)查找",
                    json!({"windows": []}),
                )
            } else {
                tool_result(
                    true,
                    "",
                    "ok",
                    json!({"windows": windows.iter().map(WindowInfo::to_json).collect::<Vec<_>>()}),
                )
            }
        }
        Err(error) => tool_result(
            false,
            INTERNAL_ERROR,
            format!("服务内部异常: {error}"),
            Value::Null,
        ),
    }
}

fn wait_for_window_tool(params: &Value, cancelled: &CancellationToken, policy: &Policy) -> Value {
    let params = match object_params(params) {
        Ok(value) => value,
        Err(error) => return error,
    };
    if !params.contains_key("target") {
        return invalid("缺少必填参数: target");
    }
    let target = match string_param(params, "target") {
        Ok(Some(value)) => value,
        Ok(None) => unreachable!(),
        Err(error) => return error,
    };
    let timeout = match number_param(params, "timeout", 10.0) {
        Ok(value) => value,
        Err(error) => return error,
    };
    let limit = if timeout == 0.0 { 10.0 } else { timeout }.min(policy.wait_timeout_max);
    let started = Instant::now();
    let deadline = started + Duration::from_secs_f64(limit.max(0.0));
    let mut next_poll = Instant::now();
    loop {
        if cancelled.is_cancelled() {
            return tool_result(false, "CANCELLED", "Request cancelled", Value::Null);
        }
        if Instant::now() >= next_poll {
            match find_windows(Some(target), None, None) {
                Ok(found) if !found.is_empty() => {
                    return tool_result(
                        true,
                        "",
                        "ok",
                        json!({"window": found[0].to_json(), "elapsed": started.elapsed().as_secs_f64()}),
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    return tool_result(
                        false,
                        INTERNAL_ERROR,
                        format!("服务内部异常: {error}"),
                        Value::Null,
                    );
                }
            }
            match find_windows(None, Some(target), None) {
                Ok(found) if !found.is_empty() => {
                    return tool_result(
                        true,
                        "",
                        "ok",
                        json!({"window": found[0].to_json(), "elapsed": started.elapsed().as_secs_f64()}),
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    return tool_result(
                        false,
                        INTERNAL_ERROR,
                        format!("服务内部异常: {error}"),
                        Value::Null,
                    );
                }
            }
            next_poll = Instant::now() + Duration::from_secs_f64(policy.wait_poll_interval);
        }
        if Instant::now() >= deadline {
            return tool_result(
                false,
                TIMEOUT,
                format!("等待超时：未发现标题或进程含 {target:?} 的窗口"),
                Value::Null,
            );
        }
        cancelled.sleep(Duration::from_millis(25));
    }
}

pub fn secure_desktop_error() -> Option<Value> {
    match secure_desktop_active() {
        Ok(true) | Err(_) => Some(reject_secure_desktop()),
        Ok(false) => None,
    }
}

pub fn call(tool: &str, params: &Value, cancelled: &CancellationToken, policy: &Policy) -> Value {
    if cancelled.is_cancelled() {
        return tool_result(false, "CANCELLED", "Request cancelled", Value::Null);
    }
    if let Some(error) = secure_desktop_error() {
        return error;
    }
    match tool {
        "get_cursor" => match object_params(params) {
            Ok(_) => match get_cursor() {
                Ok(data) => tool_result(true, "", "ok", data),
                Err(error) => tool_result(
                    false,
                    INTERNAL_ERROR,
                    format!("服务内部异常: {error}"),
                    Value::Null,
                ),
            },
            Err(error) => error,
        },
        "find_window" => find_window_tool(params),
        "wait_for_window" => wait_for_window_tool(params, cancelled, policy),
        _ => invalid(format!("未知工具: {tool}")),
    }
}

fn process_is_fully_elevated(process: HANDLE) -> Result<bool, String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)
            .map_err(|error| format!("OpenProcessToken: {error}"))?;
        let mut elevation = TOKEN_ELEVATION_TYPE::default();
        let mut needed = 0u32;
        let result = GetTokenInformation(
            token,
            TokenElevationType,
            Some(&mut elevation as *mut TOKEN_ELEVATION_TYPE as *mut _),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut needed,
        );
        let _ = CloseHandle(token);
        result.map_err(|error| format!("GetTokenInformation: {error}"))?;
        Ok(elevation == TokenElevationTypeFull)
    }
}

pub fn elevation_required(hwnd: isize) -> Result<bool, String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid));
        if pid == 0 {
            return Err("目标窗口进程不可得".into());
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .map_err(|error| format!("OpenProcess: {error}"))?;
        let target = process_is_fully_elevated(process);
        let _ = CloseHandle(process);
        if target? && !process_is_fully_elevated(GetCurrentProcess())? {
            return Ok(true);
        }
        Ok(false)
    }
}

pub struct RealWindowProbe;

impl WindowProbe for RealWindowProbe {
    fn hwnd_alive(&self, hwnd: isize) -> bool {
        unsafe { IsWindow(Some(HWND(hwnd as *mut _))) }.as_bool()
    }

    fn process_of(&self, hwnd: isize) -> String {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) };
        if pid == 0 {
            String::new()
        } else {
            process_name(pid)
        }
    }

    fn rect_of(&self, hwnd: isize) -> [i32; 4] {
        let mut rect = RECT::default();
        let _ = unsafe { GetWindowRect(HWND(hwnd as *mut _), &mut rect) };
        [rect.left, rect.top, rect.right, rect.bottom]
    }
}

pub fn daemon_version() -> Value {
    json!({"version": VERSION})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc129_u05_process_name_normalizes_short_path_and_case() {
        assert_eq!(normalize_process_name(" MsPaInT "), "mspaint");
        assert_eq!(
            normalize_process_name("C:/Windows/System32/MSPAINT.EXE"),
            "mspaint.exe"
        );
        assert_eq!(
            normalize_process_name(r"C:\Windows\System32\mspaint.exe"),
            "mspaint.exe"
        );
        assert!(process_matches("mspaint.exe", "mspaint"));
        assert!(process_matches(
            "C:/Windows/System32/MSPAINT.EXE",
            "mspaint.exe"
        ));
    }

    #[test]
    fn tc129_u06_similar_processes_do_not_match() {
        assert!(!process_matches("mspaint.exe", "paint"));
        assert!(!process_matches("mspaint.exe", "mspaint.exe.bak"));
        assert!(!process_matches("mspaint.exe", "notepad.exe"));
    }

    #[test]
    fn window_json_preserves_public_shape() {
        let window = WindowInfo {
            hwnd: 42,
            title: "标题".into(),
            process: "notepad.exe".into(),
            rect: [-10, 1, 20, 30],
            visible: true,
        };
        assert_eq!(
            window.to_json(),
            json!({"hwnd": 42, "title": "标题", "process": "notepad.exe", "rect": [-10, 1, 20, 30], "visible": true})
        );
    }

    #[test]
    fn invalid_find_window_has_no_os_call_requirement() {
        let result = find_window_tool(&json!({}));
        assert_eq!(result["error_code"], INVALID_PARAMS);
        assert_eq!(result["ok"], false);
    }

    #[test]
    fn invalid_timeout_is_rejected() {
        let result = wait_for_window_tool(
            &json!({"target": "x", "timeout": true}),
            &CancellationToken::default(),
            &Policy::default(),
        );
        assert_eq!(result["error_code"], INVALID_PARAMS);
    }
}
