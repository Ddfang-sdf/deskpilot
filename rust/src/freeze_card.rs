use crate::sentinel_platform::send_unfreeze;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

static HIGH_IL: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_LBUTTONUP => {
                if send_unfreeze() {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if TICKS.fetch_add(1, Ordering::Relaxed) % 4 == 0 {
                    let high = crate::sentinel_platform::high_il_daemon();
                    HIGH_IL.store(high, Ordering::Relaxed);
                    let title = if high {
                        "DeskPilotFreezeCard 保护已失效：daemon 正以高权限运行"
                    } else {
                        "DeskPilotFreezeCard"
                    };
                    let _ = SetWindowTextW(
                        hwnd,
                        PCWSTR(
                            title
                                .encode_utf16()
                                .chain(Some(0))
                                .collect::<Vec<_>>()
                                .as_ptr(),
                        ),
                    );
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                let warning = if HIGH_IL.load(Ordering::Relaxed) {
                    "\n警告：daemon 高权限运行，保护已失效。"
                } else {
                    ""
                };
                let mut text = format!("DeskPilot 通道已冻结\n全部 AI 操作均已拒绝。\n点击此卡立即解冻；人类键鼠始终可用。{warning}")
                    .encode_utf16()
                    .collect::<Vec<_>>();
                let mut rect = RECT {
                    left: 20,
                    top: 20,
                    right: 440,
                    bottom: 155,
                };
                DrawTextW(dc, &mut text, &mut rect, DT_LEFT | DT_TOP | DT_WORDBREAK);
                let _ = EndPaint(hwnd, &paint);
                LRESULT(0)
            }
            WM_CLOSE => LRESULT(0),
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

pub fn run() -> std::result::Result<(), String> {
    unsafe {
        let security = crate::sentinel_platform::security("D:(A;;GA;;;SY)(A;;GA;;;BA)").ok();
        let attributes = security.as_ref().map(|(_, attributes)| attributes);
        let mutex = CreateMutexW(
            attributes.map(|value| value as *const _),
            false,
            w!("Local\\DeskPilotFreezeCard"),
        )
        .unwrap_or_default();
        if !mutex.is_invalid() && GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(mutex);
            return Ok(());
        }
        let instance = HINSTANCE(GetModuleHandleW(None).map_err(|error| error.to_string())?.0);
        let class = WNDCLASSW {
            hCursor: LoadCursorW(None, IDC_ARROW).map_err(|error| error.to_string())?,
            hInstance: instance,
            lpszClassName: w!("DeskPilotNativeFreezeCard"),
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
            w!("DeskPilotNativeFreezeCard"),
            w!("DeskPilotFreezeCard"),
            WS_POPUP | WS_VISIBLE,
            work.right - 476,
            work.bottom - 196,
            460,
            180,
            None,
            None,
            Some(instance),
            None,
        )
        .map_err(|error| error.to_string())?;
        SetTimer(Some(hwnd), 1, 500, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = CloseHandle(mutex);
    }
    Ok(())
}
