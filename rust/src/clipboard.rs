use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Result<Self, String> {
        for attempt in 0..5 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Self);
            }
            if attempt < 4 {
                thread::sleep(Duration::from_millis(50));
            }
        }
        Err("OpenClipboard 失败".into())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

pub fn get_text() -> Result<String, String> {
    let _clipboard = ClipboardGuard::open()?;
    unsafe {
        let data = GetClipboardData(CF_UNICODETEXT.0 as u32)
            .map_err(|error| format!("GetClipboardData: {error}"))?;
        let size = GlobalSize(HGLOBAL(data.0));
        if size == 0 {
            return Ok(String::new());
        }
        let pointer = GlobalLock(HGLOBAL(data.0));
        if pointer.is_null() {
            return Err("GlobalLock 失败".into());
        }
        let wide = std::slice::from_raw_parts(pointer as *const u16, size / 2);
        let length = wide
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(wide.len());
        let text = String::from_utf16_lossy(&wide[..length]);
        let _ = GlobalUnlock(HGLOBAL(data.0));
        Ok(text)
    }
}

pub fn set_text(text: &str) -> Result<(), String> {
    let _clipboard = ClipboardGuard::open()?;
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        EmptyClipboard().map_err(|error| format!("EmptyClipboard: {error}"))?;
        let bytes = wide.len() * 2;
        let memory =
            GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|error| format!("GlobalAlloc: {error}"))?;
        let pointer = GlobalLock(memory);
        if pointer.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err("GlobalLock 失败".into());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, pointer as *mut u8, bytes);
        let _ = GlobalUnlock(memory);
        if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))).is_err() {
            let _ = GlobalFree(Some(memory));
            return Err("SetClipboardData 失败".into());
        }
    }
    Ok(())
}
