use crate::binding::WindowProbe;
use crate::native::{RealWindowProbe, find_windows};
use crate::tool_result;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, KEYBDINPUT, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::*;

fn error(code: &str, message: impl Into<String>) -> Value {
    tool_result(false, code, message, Value::Null)
}

pub fn activate(hwnd: isize) -> bool {
    unsafe {
        let hwnd = HWND(hwnd as *mut _);
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        if GetForegroundWindow() == hwnd && !IsIconic(hwnd).as_bool() {
            return true;
        }
        let command = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else if IsZoomed(hwnd).as_bool() {
            SW_SHOWMAXIMIZED
        } else {
            SW_SHOW
        };
        for attempt in 0..3 {
            let _ = ShowWindow(hwnd, command);
            let foreground = GetForegroundWindow();
            let current = GetCurrentThreadId();
            let foreground_thread = GetWindowThreadProcessId(foreground, None);
            let attached = foreground_thread != current;
            if attached {
                let _ = AttachThreadInput(current, foreground_thread, true);
            }
            let _ = SetForegroundWindow(hwnd);
            let _ = BringWindowToTop(hwnd);
            if attached {
                let _ = AttachThreadInput(current, foreground_thread, false);
            }
            if GetForegroundWindow() == hwnd {
                return true;
            }
            if attempt < 2 {
                thread::sleep(Duration::from_millis(80));
            }
        }
        false
    }
}

pub fn check_point(hwnd: isize, x: i32, y: i32) -> Result<(), Value> {
    let [left, top, right, bottom] = RealWindowProbe.rect_of(hwnd);
    if x < left || x > right || y < top || y > bottom {
        Err(error("OUT_OF_BOUNDS", "落点在绑定窗口矩形外"))
    } else {
        Ok(())
    }
}

pub fn check_occlusion(hwnd: isize, x: i32, y: i32) -> Result<(), Value> {
    unsafe {
        let target = HWND(hwnd as *mut _);
        let hit = WindowFromPoint(POINT { x, y });
        if hit != target && !IsChild(target, hit).as_bool() {
            let process = RealWindowProbe.process_of(hit.0 as isize);
            let title = find_windows(None, None, Some(hit.0 as i64))
                .ok()
                .and_then(|windows| windows.first().map(|window| window.title.clone()))
                .unwrap_or_default();
            return Err(error(
                "WINDOW_OCCLUDED",
                format!(
                    "落点被 {}({}) 遮挡,请先前置目标窗口或请人类处理遮挡程序；诊断: hwnd={}",
                    if process.is_empty() {
                        "未知进程"
                    } else {
                        &process
                    },
                    title,
                    hit.0 as isize
                ),
            ));
        }
    }
    Ok(())
}

pub fn prepare_point(hwnd: isize, x: i32, y: i32) -> Result<(), Value> {
    check_point(hwnd, x, y)?;
    if !activate(hwnd) {
        return Err(error("WINDOW_GONE", "窗口无法前置，输入中止（防误射）"));
    }
    check_occlusion(hwnd, x, y)
}

pub const INPUT_MARKER: usize = 0x44501506;

fn send_mouse_input(dx: i32, dy: i32, flags: MOUSE_EVENT_FLAGS) -> Result<(), Value> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INPUT_MARKER,
            },
        },
    };
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    if sent == 1 {
        Ok(())
    } else {
        Err(error("INTERNAL_ERROR", "SendInput 鼠标事件发送失败"))
    }
}

fn send_mouse_flags(flags: MOUSE_EVENT_FLAGS) -> Result<(), Value> {
    send_mouse_input(0, 0, flags)
}

pub fn move_point(x: i32, y: i32) -> Result<(), Value> {
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 1 || height <= 1 {
            return Err(error("INTERNAL_ERROR", "虚拟桌面尺寸非法"));
        }
        let dx = ((x - left) as i64 * 65_535 / (width - 1) as i64) as i32;
        let dy = ((y - top) as i64 * 65_535 / (height - 1) as i64) as i32;
        send_mouse_input(
            dx,
            dy,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        )
    }
}

pub fn is_extended_key(key: u8) -> bool {
    matches!(key, 33 | 34 | 35 | 36 | 37 | 38 | 39 | 40 | 45 | 46 | 91)
}

pub fn send_key(vk: u8, down: bool, extended: bool) -> Result<(), Value> {
    let input = INPUT {
        r#type: windows::Win32::UI::Input::KeyboardAndMouse::INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(vk as u16),
                wScan: 0,
                dwFlags: (if down {
                    Default::default()
                } else {
                    windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_KEYUP
                }) | if extended {
                    windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_EXTENDEDKEY
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: INPUT_MARKER,
            },
        },
    };
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    if sent == 1 {
        Ok(())
    } else {
        Err(error("INTERNAL_ERROR", "SendInput 键盘事件发送失败"))
    }
}

pub fn click_point(x: i32, y: i32, button: &str, clicks: u8) -> Result<(), Value> {
    let (down, up) = match button {
        "left" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => return Err(error("INVALID_PARAMS", format!("button 非法: {button}"))),
    };
    if !(1..=3).contains(&clicks) {
        return Err(error(
            "INVALID_PARAMS",
            format!("clicks 非法(1/2/3): {clicks}"),
        ));
    }
    unsafe {
        SetCursorPos(x, y)
            .map_err(|os_error| error("INTERNAL_ERROR", format!("SetCursorPos: {os_error}")))?;
        for index in 0..clicks {
            send_mouse_flags(down)?;
            send_mouse_flags(up)?;
            if index + 1 < clicks {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
    Ok(())
}

pub fn click_bound(hwnd: isize, x: i32, y: i32, button: &str, clicks: u8) -> Result<(), Value> {
    prepare_point(hwnd, x, y)?;
    click_point(x, y, button, clicks)
}

pub struct PressedTracker {
    started: std::time::Instant,
    pressed: Mutex<BTreeMap<String, std::time::Duration>>,
}

impl PressedTracker {
    pub fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            pressed: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn press(&self, button: &str) {
        self.pressed
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(button.to_string(), self.started.elapsed());
    }

    pub fn release(&self, button: &str) -> bool {
        self.pressed
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(button)
            .is_some()
    }

    pub fn release_all(&self) -> Vec<String> {
        let pressed = self
            .pressed
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut entries: Vec<_> = pressed
            .iter()
            .map(|(key, value)| (key.clone(), *value))
            .collect();
        entries.sort_by_key(|(_, started)| std::cmp::Reverse(*started));
        entries.into_iter().map(|(key, _)| key).collect()
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.pressed
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    pub fn stale(&self) -> bool {
        let now = self.started.elapsed();
        self.pressed
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .any(|pressed| now.saturating_sub(*pressed) > Duration::from_secs(30))
    }
}

impl Default for PressedTracker {
    fn default() -> Self {
        Self::new()
    }
}

pub fn physical_button(button: &str, down: bool) -> Result<(), Value> {
    let flags = mouse_button_flags(button, down)
        .ok_or_else(|| error("INVALID_PARAMS", format!("button 非法: {button}")))?;
    send_mouse_flags(flags)
}

fn complete_release(tracker: &PressedTracker, button: &str, result: Result<(), Value>) -> bool {
    if result.is_ok() {
        tracker.release(button)
    } else {
        false
    }
}

pub fn release_key_tracked(tracker: &PressedTracker, key: u8, extended: bool) -> Result<(), Value> {
    let name = format!("vk:{key}");
    send_key(key, false, extended)?;
    tracker.release(&name);
    Ok(())
}

pub fn release_tracked(tracker: &PressedTracker, button: &str) -> bool {
    let result = if let Some(key) = button.strip_prefix("vk:") {
        key.parse::<u8>()
            .map_err(|_| error("INTERNAL_ERROR", format!("按键跟踪记录非法: {button}")))
            .and_then(|key| send_key(key, false, is_extended_key(key)))
    } else {
        physical_button(button, false)
    };
    complete_release(tracker, button, result)
}

pub fn release_all(tracker: &PressedTracker) {
    for button in tracker.release_all() {
        let _ = release_tracked(tracker, &button);
    }
}

pub fn start_safety(app: &Arc<crate::app::AppState>) {
    let weak: Weak<crate::app::AppState> = Arc::downgrade(app);
    app.estop.add_freeze_listener(Arc::new(move || {
        if let Some(app) = weak.upgrade() {
            release_all(&app.pressed);
        }
    }));
    let weak = Arc::downgrade(app);
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(1));
            let Some(app) = weak.upgrade() else { return };
            if app.pressed.stale() {
                let keys = app.pressed.release_all();
                release_all(&app.pressed);
                let remaining = app.pressed.snapshot();
                let _ = app.audit.record_event(
                    "悬空按键自愈",
                    &format!("keys={keys:?} remaining={remaining:?}"),
                );
            }
        }
    });
}

pub fn mouse_button_flags(button: &str, down: bool) -> Option<MOUSE_EVENT_FLAGS> {
    match (button, down) {
        ("left", true) => Some(MOUSEEVENTF_LEFTDOWN),
        ("left", false) => Some(MOUSEEVENTF_LEFTUP),
        ("right", true) => Some(MOUSEEVENTF_RIGHTDOWN),
        ("right", false) => Some(MOUSEEVENTF_RIGHTUP),
        ("middle", true) => Some(MOUSEEVENTF_MIDDLEDOWN),
        ("middle", false) => Some(MOUSEEVENTF_MIDDLEUP),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_release_order_is_reverse_press_order() {
        let tracker = PressedTracker::new();
        tracker.press("vk:17");
        thread::sleep(Duration::from_millis(1));
        tracker.press("vk:86");
        assert_eq!(tracker.release_all(), vec!["vk:86", "vk:17"]);
        assert_eq!(tracker.snapshot(), vec!["vk:17", "vk:86"]);
    }

    #[test]
    fn failed_release_is_retained_and_successful_retry_removes_it() {
        let tracker = PressedTracker::new();
        tracker.press("vk:17");
        assert!(!complete_release(
            &tracker,
            "vk:17",
            Err(error("INJECTED", "injected release failure"))
        ));
        assert_eq!(tracker.snapshot(), vec!["vk:17"]);
        assert!(complete_release(&tracker, "vk:17", Ok(())));
        assert!(tracker.snapshot().is_empty());
    }
}
