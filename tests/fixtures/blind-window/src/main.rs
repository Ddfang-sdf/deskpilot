use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn wndproc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let background = CreateSolidBrush(COLORREF(0x00f8f8f8));
                let _ = FillRect(dc, &client, background);
                let accent = CreateSolidBrush(COLORREF(0x007cf42c));
                let mut rect = RECT { left: 40, top: 40, right: 180, bottom: 100 };
                let _ = FillRect(dc, &rect, accent);
                let _ = DeleteObject(accent.into());
                let _ = DeleteObject(background.into());
                EndPaint(hwnd, &paint);
                LRESULT(0)
            }
            WM_TIMER => {
                PostQuitMessage(0);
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
        let class = text("DPReq014Blind");
        let title = text("REQ014 全盲合成窗口");
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
        let mut class_info = WNDCLASSW::default();
        class_info.hInstance = instance;
        class_info.lpszClassName = PCWSTR(class.as_ptr());
        class_info.lpfnWndProc = Some(wndproc);
        RegisterClassW(&class_info);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(class.as_ptr()), PCWSTR(title.as_ptr()), WS_POPUP | WS_VISIBLE, 200, 160, 520, 360, None, None, Some(instance), None).unwrap();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        SetTimer(Some(hwnd), 1, 60_000, None);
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
