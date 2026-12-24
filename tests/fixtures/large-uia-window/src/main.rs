use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const COUNT_ID: usize = 9000;
const EDIT_ID: usize = 9001;

unsafe extern "system" fn wndproc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_CREATE => {
                let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
                for index in 0..300 {
                    let x = 10 + (index % 10) * 78;
                    let y = 45 + (index / 10) * 17;
                    let title = text(&format!("Item {index:03}"));
                    let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Button"), PCWSTR(title.as_ptr()), WS_CHILD | WS_VISIBLE, x, y, 72, 16, Some(hwnd), Some(HMENU((1000 + index) as *mut _)), Some(instance), None);
                }
                for (index, x) in [(10, 250), (200, 250)] {
                    let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Button"), w!("Duplicate"), WS_CHILD | WS_VISIBLE, x, 550, 150, 28, Some(hwnd), Some(HMENU((2000 + index) as *mut _)), Some(instance), None);
                }
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Static"), w!("clicks=0"), WS_CHILD | WS_VISIBLE, 400, 550, 150, 28, Some(hwnd), Some(HMENU(COUNT_ID as *mut _)), Some(instance), None);
                let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Edit"), w!(""), WS_CHILD | WS_VISIBLE | WS_BORDER, 10, 10, 400, 28, Some(hwnd), Some(HMENU(EDIT_ID as *mut _)), Some(instance), None);
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xffff;
                let event = (wparam.0 >> 16) & 0xffff;
                if (1000..2000).contains(&id) && event == BN_CLICKED as usize {
                    let mut buffer = [0u16; 64];
                    let length = GetDlgItemTextW(hwnd, COUNT_ID as i32, &mut buffer);
                    let current = String::from_utf16_lossy(&buffer[..length as usize]);
                    let count = current.strip_prefix("clicks=").and_then(|v| v.parse::<u32>().ok()).unwrap_or(0) + 1;
                    let value = text(&format!("clicks={count}"));
                    let _ = SetDlgItemTextW(hwnd, COUNT_ID as i32, PCWSTR(value.as_ptr()));
                }
                LRESULT(0)
            }
            WM_CLOSE => { let _ = DestroyWindow(hwnd); LRESULT(0) }
            WM_DESTROY => { PostQuitMessage(0); LRESULT(0) }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

fn main() {
    unsafe {
        let holder = std::env::args().any(|argument| argument == "--holder");
        let class = text("Req015LargeUia");
        let title = if holder { text("REQ015 Holder") } else { text("REQ015 Large UIA") };
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
        let mut info = WNDCLASSW::default();
        info.hInstance = instance;
        info.lpszClassName = PCWSTR(class.as_ptr());
        info.lpfnWndProc = Some(wndproc);
        RegisterClassW(&info);
        let _ = CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(class.as_ptr()), PCWSTR(title.as_ptr()), WS_OVERLAPPEDWINDOW | WS_VISIBLE, if holder { 1000 } else { 100 }, 80, 800, 640, None, None, Some(instance), None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).into() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn text(value: &str) -> Vec<u16> { value.encode_utf16().chain(Some(0)).collect() }
