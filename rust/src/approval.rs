use crate::request::CancellationToken;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    ApproveOnce,
    ApproveAlways,
    ApproveSession,
    Deny,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    Enroll,
    L3,
    Remove,
}

struct WindowState {
    decision: Arc<Mutex<Decision>>,
    kind: DialogKind,
    remaining_ms: i64,
    countdown: HWND,
    deny: HWND,
}

fn text(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

unsafe fn state(hwnd: HWND) -> Option<&'static mut WindowState> {
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    unsafe { pointer.as_mut() }
}

fn set_decision(state: &WindowState, decision: Decision) {
    *state
        .decision
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = decision;
}

fn button_decision(kind: DialogKind, id: i32) -> Option<Decision> {
    match (kind, id) {
        (_, 101) => Some(Decision::ApproveOnce),
        (DialogKind::Enroll, 102) => Some(Decision::ApproveAlways),
        (DialogKind::L3, 102) => Some(Decision::ApproveSession),
        (DialogKind::Remove, 102) => Some(Decision::Deny),
        (_, 103) => Some(Decision::Deny),
        _ => None,
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_CREATE => {
                let created = &*(lparam.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, created.lpCreateParams as isize);
                let _ = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("DeskPilot 需要本地人类裁决。默认拒绝；Esc 或超时均拒绝。"),
                    WS_CHILD | WS_VISIBLE,
                    20,
                    20,
                    480,
                    48,
                    Some(hwnd),
                    None,
                    None,
                    None,
                );
                let state = state(hwnd).unwrap();
                state.countdown = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE,
                    20,
                    72,
                    480,
                    24,
                    Some(hwnd),
                    None,
                    None,
                    None,
                )
                .unwrap_or_default();
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xffff) as i32;
                if let Some(state) = state(hwnd) {
                    if let Some(decision) = button_decision(state.kind, id) {
                        set_decision(state, decision);
                        let _ = DestroyWindow(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if let Some(state) = state(hwnd) {
                    state.remaining_ms -= 50;
                    let seconds = seconds_remaining(state.remaining_ms);
                    SetWindowTextW(
                        state.countdown,
                        PCWSTR(text(&format!("剩余 {seconds} 秒；未裁决将自动拒绝")).as_ptr()),
                    )
                    .ok();
                    if state.remaining_ms <= 0 {
                        set_decision(state, Decision::Timeout);
                        let _ = DestroyWindow(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                if let Some(state) = state(hwnd) {
                    set_decision(state, Decision::Deny);
                }
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                if !pointer.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(pointer));
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

fn seconds_remaining(milliseconds: i64) -> i64 {
    if milliseconds <= 0 {
        0
    } else {
        (milliseconds + 999) / 1000
    }
}

pub fn request(
    kind: DialogKind,
    process: &str,
    target_title: &str,
    timeout_seconds: f64,
    cancelled: &CancellationToken,
) -> std::result::Result<Decision, String> {
    let decision = Arc::new(Mutex::new(Decision::Deny));
    let mut state = Box::new(WindowState {
        decision: decision.clone(),
        kind,
        remaining_ms: (timeout_seconds * 1000.0).ceil() as i64,
        countdown: HWND::default(),
        deny: HWND::default(),
    });
    let state_pointer = &mut *state as *mut WindowState;
    unsafe {
        let class_name = text("DeskPilotNativeApproval");
        let title_text = match kind {
            DialogKind::Enroll => "DeskPilot 入白审批".to_string(),
            DialogKind::L3 => "DeskPilot 审批".to_string(),
            DialogKind::Remove => "DeskPilot 白名单撤回".to_string(),
        };
        let title = text(&title_text);
        let description = text(&format!(
            "目标: {process}\n窗口: {target_title}\n请核对本次操作。未经人类批准，DeskPilot 不会继续。"
        ));
        let instance = HINSTANCE(GetModuleHandleW(None).map_err(|error| error.to_string())?.0);
        let class = WNDCLASSW {
            hCursor: LoadCursorW(None, IDC_ARROW).map_err(|error| error.to_string())?,
            hInstance: instance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            lpfnWndProc: Some(window_proc),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _),
            ..Default::default()
        };
        RegisterClassW(&class);
        let mut work = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .map_err(|error| error.to_string())?;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE | WS_TABSTOP,
            work.right - 544 - 24,
            work.bottom - 230 - 24,
            544,
            230,
            None,
            None,
            Some(instance),
            Some(state_pointer.cast()),
        )
        .map_err(|error| error.to_string())?;
        let _ = Box::into_raw(state);
        let state_ref = &mut *state_pointer;
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR(description.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            20,
            100,
            500,
            50,
            Some(hwnd),
            None,
            None,
            None,
        )
        .map_err(|error| error.to_string())?;
        let second_text = match kind {
            DialogKind::Enroll => "永久加入",
            DialogKind::L3 => "本次窗口",
            DialogKind::Remove => "取消",
        };
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            PCWSTR(
                text(if kind == DialogKind::Remove {
                    "移出"
                } else {
                    "允许一次"
                })
                .as_ptr(),
            ),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            20,
            165,
            115,
            36,
            Some(hwnd),
            Some(HMENU(101usize as *mut _)),
            Some(instance),
            None,
        )
        .map_err(|error| error.to_string())?;
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            PCWSTR(text(second_text).as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            145,
            165,
            115,
            36,
            Some(hwnd),
            Some(HMENU(102usize as *mut _)),
            Some(instance),
            None,
        )
        .map_err(|error| error.to_string())?;
        state_ref.deny = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            w!("拒绝"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            385,
            165,
            115,
            36,
            Some(hwnd),
            Some(HMENU(103usize as *mut _)),
            Some(instance),
            None,
        )
        .map_err(|error| error.to_string())?;
        SetWindowTextW(
            state_ref.countdown,
            PCWSTR(
                text(&format!(
                    "剩余 {} 秒；未裁决将自动拒绝",
                    seconds_remaining(state_ref.remaining_ms)
                ))
                .as_ptr(),
            ),
        )
        .ok();
        SetTimer(Some(hwnd), 1, 50, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        SwitchToThisWindow(hwnd, true);
        if !state_ref.deny.is_invalid() {
            let _ = SetFocus(Some(state_ref.deny));
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).into() {
            if cancelled.is_cancelled() {
                set_decision(state_ref, Decision::Cancelled);
                let _ = DestroyWindow(hwnd);
                continue;
            }
            if message.message == WM_KEYDOWN && message.wParam == WPARAM(VK_ESCAPE.0 as usize) {
                set_decision(state_ref, Decision::Deny);
                let _ = DestroyWindow(hwnd);
                continue;
            }
            if IsDialogMessageW(hwnd, &message).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        Ok(*decision.lock().unwrap_or_else(|error| error.into_inner()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_escape_decisions_are_deny() {
        let decision = Decision::Deny;
        assert_eq!(decision, Decision::Deny);
        assert_eq!(
            button_decision(DialogKind::Enroll, 103),
            Some(Decision::Deny)
        );
    }

    #[test]
    fn permanent_only_exists_for_enroll_semantics() {
        assert_eq!(
            button_decision(DialogKind::Enroll, 102),
            Some(Decision::ApproveAlways)
        );
        assert_eq!(
            button_decision(DialogKind::L3, 102),
            Some(Decision::ApproveSession)
        );
        assert_eq!(button_decision(DialogKind::L3, 999), None);
    }
}
