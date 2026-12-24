use crate::estop::EstopMonitor;
use std::sync::{Arc, Mutex};
use std::thread;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const DISMISS: u32 = WM_APP + 2;
static CURRENT: Mutex<Option<isize>> = Mutex::new(None);

struct WindowState {
    estop: Arc<EstopMonitor>,
    remind_ms: u32,
}

unsafe fn state(hwnd: HWND) -> Option<&'static mut WindowState> {
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    unsafe { pointer.as_mut() }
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
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xffff;
                if let Some(state) = state(hwnd) {
                    match id {
                        101 => state.estop.dialog_reset(),
                        102 => {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                            SetTimer(Some(hwnd), 1, state.remind_ms, None);
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                LRESULT(0)
            }
            WM_CLOSE => {
                if let Some(state) = state(hwnd) {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    SetTimer(Some(hwnd), 1, state.remind_ms, None);
                }
                LRESULT(0)
            }
            value if value == DISMISS => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                if !pointer.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(pointer));
                }
                *CURRENT.lock().unwrap_or_else(|error| error.into_inner()) = None;
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

pub fn show(source: &str, estop: Arc<EstopMonitor>) {
    {
        let current = CURRENT.lock().unwrap_or_else(|error| error.into_inner());
        if current.is_some() {
            return;
        }
    }
    let source = source.to_string();
    thread::spawn(move || {
        let mut state = Box::new(WindowState {
            estop,
            remind_ms: 180_000,
        });
        let state_pointer = &mut *state as *mut WindowState;
        unsafe {
            let class_name = w!("DeskPilotNativeFreezeNotice");
            let instance = match GetModuleHandleW(None) {
                Ok(value) => HINSTANCE(value.0),
                Err(_) => return,
            };
            let class = WNDCLASSW {
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hInstance: instance,
                lpszClassName: class_name,
                lpfnWndProc: Some(window_proc),
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _),
                ..Default::default()
            };
            RegisterClassW(&class);
            let mut work = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let hwnd = match CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name,
                w!("DeskPilot 冻结提示"),
                WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                work.right - 484,
                work.bottom - 244,
                460,
                220,
                None,
                None,
                Some(instance),
                Some(state_pointer.cast()),
            ) {
                Ok(value) => value,
                Err(_) => return,
            };
            *CURRENT.lock().unwrap_or_else(|error| error.into_inner()) = Some(hwnd.0 as isize);
            let _ = Box::into_raw(state);
            let description =
                format!("急停已冻结全部 AI 操作\n来源: {source}\n人类键鼠不受影响，可立即解冻。");
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR(
                    description
                        .encode_utf16()
                        .chain(Some(0))
                        .collect::<Vec<_>>()
                        .as_ptr(),
                ),
                WS_CHILD | WS_VISIBLE,
                20,
                20,
                420,
                72,
                Some(hwnd),
                None,
                Some(instance),
                None,
            )
            .ok();
            for (id, label, x) in [(101, "立即解冻", 20), (102, "稍后提醒", 140)] {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("BUTTON"),
                    PCWSTR(
                        label
                            .encode_utf16()
                            .chain(Some(0))
                            .collect::<Vec<_>>()
                            .as_ptr(),
                    ),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                    x,
                    125,
                    110,
                    36,
                    Some(hwnd),
                    Some(HMENU(id as usize as *mut _)),
                    Some(instance),
                    None,
                )
                .ok();
            }
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    });
}

pub fn dismiss() {
    let hwnd = *CURRENT.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(hwnd) = hwnd {
        let _ = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), DISMISS, WPARAM(0), LPARAM(0)) };
    }
}
