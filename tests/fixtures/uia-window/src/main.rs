use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

unsafe extern "system" fn wndproc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_CREATE => {
                let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Button"), w!("R1 Accept"), WS_CHILD | WS_VISIBLE, 40, 70, 180, 42, Some(hwnd), Some(HMENU(1001 as *mut _)), Some(instance), None);
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Button"), w!("R1 Delayed"), WS_CHILD, 40, 140, 180, 42, Some(hwnd), Some(HMENU(1002 as *mut _)), Some(instance), None);
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Edit"), w!(""), WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(ES_MULTILINE as u32), 40, 210, 250, 60, Some(hwnd), Some(HMENU(1003 as *mut _)), Some(instance), None);
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Static"), w!("clicks=0"), WS_CHILD | WS_VISIBLE, 320, 70, 150, 24, Some(hwnd), Some(HMENU(1004 as *mut _)), Some(instance), None);
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Button"), w!("R1 Duplicate"), WS_CHILD | WS_VISIBLE, 240, 140, 110, 42, Some(hwnd), Some(HMENU(1005 as *mut _)), Some(instance), None);
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Button"), w!("R1 Duplicate"), WS_CHILD | WS_VISIBLE, 360, 140, 110, 42, Some(hwnd), Some(HMENU(1006 as *mut _)), Some(instance), None);
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Button"), w!("R1 Disabled"), WS_CHILD | WS_VISIBLE | WS_DISABLED, 320, 30, 150, 32, Some(hwnd), Some(HMENU(1007 as *mut _)), Some(instance), None);
                SetTimer(Some(hwnd), 1, 1500, None);
                let font = CreateFontW(24, 0, 0, 0, 400, 0, 0, 0, FONT_CHARSET(0), FONT_OUTPUT_PRECISION(0), FONT_CLIP_PRECISION(0), FONT_QUALITY(0), 0, w!("Segoe UI"));
                for id in 1001..=1007 {
                    if let Ok(child) = GetDlgItem(Some(hwnd), id) {
                        SendMessageW(child, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
                    }
                }
                let accept_font = CreateFontW(32, 0, 0, 0, 600, 0, 0, 0, FONT_CHARSET(0), FONT_OUTPUT_PRECISION(0), FONT_CLIP_PRECISION(0), FONT_QUALITY(0), 0, w!("Consolas"));
                if let Ok(accept) = GetDlgItem(Some(hwnd), 1001) {
                    SendMessageW(accept, WM_SETFONT, Some(WPARAM(accept_font.0 as usize)), Some(LPARAM(1)));
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if let Ok(button) = GetDlgItem(Some(hwnd), 1002) {
                    let _ = ShowWindow(button, SW_SHOW);
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xffff;
                let event = (wparam.0 >> 16) & 0xffff;
                if matches!(id, 1001 | 1002) && event == BN_CLICKED as usize {
                    let mut buffer = [0u16; 64];
                    let length = GetDlgItemTextW(hwnd, 1004, &mut buffer);
                    let current = String::from_utf16_lossy(&buffer[..length as usize]);
                    let count = current.strip_prefix("clicks=").and_then(|value| value.parse::<u32>().ok()).unwrap_or(0) + 1;
                    let text = text(&format!("clicks={count}"));
                    let _ = SetDlgItemTextW(hwnd, 1004, PCWSTR(text.as_ptr()));
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

fn main() {
    unsafe {
        let class = text("DPReq014Uia");
        let title = text("REQ014 UIA 合成窗口");
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
        let mut class_info = WNDCLASSW::default();
        class_info.hInstance = instance;
        class_info.lpszClassName = PCWSTR(class.as_ptr());
        class_info.lpfnWndProc = Some(wndproc);
        RegisterClassW(&class_info);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(class.as_ptr()), PCWSTR(title.as_ptr()), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 300, 180, 520, 360, None, None, Some(instance), None).unwrap();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).into() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn text(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}
