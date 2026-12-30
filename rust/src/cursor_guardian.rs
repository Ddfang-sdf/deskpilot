use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_EVENT, WAIT_OBJECT_0};
#[cfg(test)]
use windows::Win32::Graphics::Gdi::{DeleteObject, GetBitmapBits, HGDIOBJ};
#[cfg(test)]
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Threading::{
    EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_SYNCHRONIZE,
    SYNCHRONIZATION_ACCESS_RIGHTS, SetEvent, WaitForMultipleObjects,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

const SYNCHRONIZE_RIGHTS: SYNCHRONIZATION_ACCESS_RIGHTS =
    SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000);

const STANDARD_CURSOR_IDS: &[SYSTEM_CURSOR_ID] = &[
    OCR_NORMAL,
    OCR_IBEAM,
    OCR_WAIT,
    OCR_CROSS,
    OCR_UP,
    // 32640/32641 是图标标识，LoadCursorW 不提供对应光标。
    OCR_SIZENWSE,
    OCR_SIZENESW,
    OCR_SIZEWE,
    OCR_SIZENS,
    OCR_SIZEALL,
    OCR_NO,
    OCR_HAND,
    OCR_APPSTARTING,
    OCR_HELP,
];

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn transparent_cursor() -> Result<HCURSOR, String> {
    let and_bits = [0xFFu8; 128];
    let xor_bits = [0u8; 128];
    unsafe {
        CreateCursor(
            None,
            1,
            1,
            32,
            32,
            and_bits.as_ptr().cast(),
            xor_bits.as_ptr().cast(),
        )
        .map_err(|error| format!("创建透明光标失败: {error}"))
    }
}

fn load_system_cursor(id: SYSTEM_CURSOR_ID) -> windows::core::Result<HCURSOR> {
    unsafe { LoadCursorW(None, PCWSTR(id.0 as usize as *const u16)) }
}

struct CursorImages {
    previous: HCURSOR,
    current: HCURSOR,
    replacements: Vec<(SYSTEM_CURSOR_ID, HCURSOR)>,
}

impl CursorImages {
    fn hide() -> Result<Self, String> {
        unsafe {
            let previous = GetCursor();
            let current = transparent_cursor()?;
            SetCursor(Some(current));
            let mut images = Self {
                previous,
                current,
                replacements: Vec::new(),
            };
            for id in STANDARD_CURSOR_IDS {
                let shared = match load_system_cursor(*id) {
                    Ok(cursor) => cursor,
                    Err(error) => {
                        let _ = images.restore();
                        return Err(format!("读取标准光标失败: {error}"));
                    }
                };
                let original = match CopyIcon(HICON(shared.0)) {
                    Ok(cursor) => HCURSOR(cursor.0),
                    Err(error) => {
                        let _ = images.restore();
                        return Err(format!("保存标准光标独立副本失败: {error}"));
                    }
                };
                let replacement = match transparent_cursor() {
                    Ok(cursor) => cursor,
                    Err(error) => {
                        let _ = DestroyCursor(original);
                        let _ = images.restore();
                        return Err(error);
                    }
                };
                if let Err(error) = SetSystemCursor(replacement, *id) {
                    let _ = DestroyCursor(original);
                    let _ = images.restore();
                    return Err(format!("替换标准光标失败: {error}"));
                }
                images.replacements.push((*id, original));
            }
            Ok(images)
        }
    }

    fn restore(&mut self) -> Result<(), String> {
        let mut failed = false;
        unsafe {
            for (id, original) in std::mem::take(&mut self.replacements) {
                if SetSystemCursor(original, id).is_err() {
                    failed = true;
                }
            }
            SetCursor(Some(self.previous));
            if !self.current.0.is_null() {
                let _ = DestroyCursor(self.current);
                self.current = HCURSOR::default();
            }
            if failed {
                let _ = SystemParametersInfoW(
                    SPI_SETCURSORS,
                    0,
                    None,
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                );
                if let Ok(cursor) = LoadCursorW(None, IDC_ARROW) {
                    SetCursor(Some(cursor));
                }
                return Err("部分系统光标恢复失败，已从用户配置重载".into());
            }
        }
        Ok(())
    }
}

impl Drop for CursorImages {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

pub fn run_cursor_guardian(
    owner_pid: u32,
    ready_event: &str,
    stop_event: &str,
) -> Result<(), String> {
    unsafe {
        let owner = OwnedHandle(
            OpenProcess(PROCESS_SYNCHRONIZE, false, owner_pid)
                .map_err(|error| format!("打开光标守护宿主进程失败: {error}"))?,
        );
        let ready_name = wide(ready_event);
        let stop_name = wide(stop_event);
        let ready = OwnedHandle(
            OpenEventW(
                EVENT_MODIFY_STATE | SYNCHRONIZE_RIGHTS,
                false,
                PCWSTR(ready_name.as_ptr()),
            )
            .map_err(|error| format!("打开光标 ready 事件失败: {error}"))?,
        );
        let stop = OwnedHandle(
            OpenEventW(
                EVENT_MODIFY_STATE | SYNCHRONIZE_RIGHTS,
                false,
                PCWSTR(stop_name.as_ptr()),
            )
            .map_err(|error| format!("打开光标 stop 事件失败: {error}"))?,
        );
        let mut images = CursorImages::hide()?;
        SetEvent(ready.raw()).map_err(|error| format!("通知光标守护就绪失败: {error}"))?;
        let wait = WaitForMultipleObjects(&[owner.raw(), stop.raw()], false, u32::MAX);
        if wait != WAIT_OBJECT_0 && wait != WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
            return Err(format!("等待光标守护退出事件失败: {wait:?}"));
        }
        images.restore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    static ENVIRONMENT: Mutex<()> = Mutex::new(());

    struct Recovery;

    impl Drop for Recovery {
        fn drop(&mut self) {
            unsafe {
                let _ = SystemParametersInfoW(
                    SPI_SETCURSORS,
                    0,
                    None,
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                );
                if let Ok(cursor) = LoadCursorW(None, IDC_ARROW) {
                    SetCursor(Some(cursor));
                }
            }
        }
    }

    fn event_names() -> (String, String) {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        (
            format!(
                "Local\\DeskPilotCursorReady-{}-{unique}",
                std::process::id()
            ),
            format!("Local\\DeskPilotCursorStop-{}-{unique}", std::process::id()),
        )
    }

    fn create_events() -> (OwnedHandle, OwnedHandle, String, String) {
        let (ready_name, stop_name) = event_names();
        unsafe {
            let ready = CreateEventW(None, true, false, PCWSTR(wide(&ready_name).as_ptr()))
                .expect("创建 ready 事件");
            let stop = CreateEventW(None, true, false, PCWSTR(wide(&stop_name).as_ptr()))
                .expect("创建 stop 事件");
            (OwnedHandle(ready), OwnedHandle(stop), ready_name, stop_name)
        }
    }

    fn cursor_bits(id: SYSTEM_CURSOR_ID) -> Vec<u8> {
        unsafe {
            let cursor = load_system_cursor(id).unwrap();
            let mut info = ICONINFO::default();
            GetIconInfo(HICON(cursor.0), &mut info).unwrap();
            let mut bits = vec![0u8; 256];
            if !info.hbmMask.0.is_null() {
                GetBitmapBits(info.hbmMask, 256, bits.as_mut_ptr().cast());
            }
            if !info.hbmColor.0.is_null() {
                let mut color = vec![0u8; 256];
                GetBitmapBits(info.hbmColor, 256, color.as_mut_ptr().cast());
                bits.extend_from_slice(&color);
            }
            if !info.hbmMask.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            }
            if !info.hbmColor.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
            }
            bits
        }
    }

    fn snapshot() -> Vec<(SYSTEM_CURSOR_ID, Vec<u8>)> {
        STANDARD_CURSOR_IDS
            .iter()
            .filter_map(|id| {
                load_system_cursor(*id)
                    .ok()
                    .map(|_| (*id, cursor_bits(*id)))
            })
            .collect()
    }

    fn assert_transparent() {
        for (id, bits) in snapshot() {
            assert!(
                bits[..128].iter().all(|value| *value == 0xFF)
                    && bits[128..256].iter().all(|value| *value == 0),
                "标准光标 {id:?} 未透明"
            );
        }
    }

    #[test]
    fn stop_event_restores_all_cursor_bitmaps() {
        let _environment = ENVIRONMENT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _recovery = Recovery;
        let before = snapshot();
        let (_ready, stop, ready_name, stop_name) = create_events();
        let guardian = std::thread::spawn(move || {
            run_cursor_guardian(std::process::id(), &ready_name, &stop_name)
        });
        let wait = unsafe { WaitForSingleObject(_ready.raw(), 3000) };
        if wait != WAIT_OBJECT_0 {
            let outcome = guardian.join().unwrap();
            panic!("光标守护未就绪 {wait:?}: {outcome:?}");
        }
        assert_transparent();
        unsafe { SetEvent(stop.raw()).unwrap() };
        guardian.join().unwrap().unwrap();
        assert_eq!(snapshot(), before);
    }

    #[test]
    fn owner_force_kill_restores_all_cursor_bitmaps() {
        let _environment = ENVIRONMENT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _recovery = Recovery;
        let before = snapshot();
        let (_ready, _stop, ready_name, stop_name) = create_events();
        let mut owner = std::process::Command::new("cmd.exe")
            .args(["/c", "ping 127.0.0.1 -n 60 >nul"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let owner_pid = owner.id();
        let guardian =
            std::thread::spawn(move || run_cursor_guardian(owner_pid, &ready_name, &stop_name));
        let wait = unsafe { WaitForSingleObject(_ready.raw(), 3000) };
        if wait != WAIT_OBJECT_0 {
            let outcome = guardian.join().unwrap();
            panic!("光标守护未就绪 {wait:?}: {outcome:?}");
        }
        assert_transparent();
        owner.kill().unwrap();
        owner.wait().unwrap();
        guardian.join().unwrap().unwrap();
        assert_eq!(snapshot(), before);
    }

    #[test]
    fn invalid_owner_fails_without_changing_cursor_bitmaps() {
        let _environment = ENVIRONMENT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _recovery = Recovery;
        let before = snapshot();
        let (_ready, _stop, ready_name, stop_name) = create_events();
        let error = run_cursor_guardian(u32::MAX, &ready_name, &stop_name).unwrap_err();
        assert!(error.contains("宿主进程"), "{error}");
        assert_eq!(snapshot(), before);
    }
}
