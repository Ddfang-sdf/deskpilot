use crate::app::AppState;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
    VK_F11, VK_F12,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, KBDLLHOOKSTRUCT, MSLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetMessageW, MSG, WM_HOTKEY};

pub fn start(app: &Arc<AppState>) {
    crate::input::start_safety(app);
    crate::janitor::start(app);
    if app.host_approval.is_none() {
        crate::sentinel_platform::start_client(app);
        let weak = Arc::downgrade(&app.estop);
        app.estop
            .add_state_listener(Arc::new(move |frozen, source| {
                let Some(estop) = weak.upgrade() else { return };
                if frozen {
                    crate::freeze_ui::show(source, estop);
                } else {
                    crate::freeze_ui::dismiss();
                }
            }));
        let hotkey_app = app.clone();
        thread::spawn(move || hotkey_loop(hotkey_app));
        let corner_app = app.clone();
        thread::spawn(move || corner_loop(corner_app));
    }
    let hook_app = app.clone();
    if app.host_approval.is_none() {
        thread::spawn(move || input_hook_loop(hook_app));
    }
}

fn hotkey_loop(app: Arc<AppState>) {
    let mut delay = 1u64;
    let mut failures = 0u64;
    loop {
        let trigger = unsafe {
            RegisterHotKey(
                None,
                1,
                HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_SHIFT.0 | MOD_NOREPEAT.0),
                VK_F12.0 as u32,
            )
        };
        let reset = unsafe {
            RegisterHotKey(
                None,
                2,
                HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_SHIFT.0 | MOD_NOREPEAT.0),
                VK_F11.0 as u32,
            )
        };
        if trigger.is_ok() && reset.is_ok() {
            let detail = if failures == 0 {
                "Ctrl+Shift+F12 触发 / Ctrl+Shift+F11 复位".to_string()
            } else {
                format!("Ctrl+Shift+F12 触发 / Ctrl+Shift+F11 复位(恢复:重试 {failures} 轮后成功)")
            };
            let _ = app.audit.record_event("急停热键注册", &detail);
            break;
        }
        if trigger.is_ok() {
            let _ = unsafe { UnregisterHotKey(None, 1) };
        }
        if reset.is_ok() {
            let _ = unsafe { UnregisterHotKey(None, 2) };
        }
        failures += 1;
        if failures == 1 {
            let _ = app.audit.record_event(
                "急停热键注册失败",
                "热键可能被占用;退避重试中(节流:仅记首败);甩角触发仍可用",
            );
        }
        eprintln!("急停热键注册失败（{delay}s 后重试）：热键可能被其他程序占用");
        thread::sleep(Duration::from_secs(delay));
        delay = (delay * 2).min(60);
    }
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        if message.message == WM_HOTKEY {
            match message.wParam.0 {
                1 => app.estop.on_trigger_hotkey(),
                2 => app.estop.on_reset_hotkey(),
                _ => {}
            }
        }
    }
}

fn corner_loop(app: Arc<AppState>) {
    let started = Instant::now();
    loop {
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) }.is_ok() {
            app.estop
                .check_corner_at(point.x, point.y, started.elapsed());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

static HOOK_ESTOP: OnceLock<Arc<crate::estop::EstopMonitor>> = OnceLock::new();

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = info.flags.0 & 0x10 != 0 || info.dwExtraInfo == crate::input::INPUT_MARKER;
        if !injected {
            if let Some(estop) = HOOK_ESTOP.get() {
                estop.pause_user_input();
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let injected = info.flags & 0x01 != 0 || info.dwExtraInfo == crate::input::INPUT_MARKER;
        if !injected {
            if let Some(estop) = HOOK_ESTOP.get() {
                estop.pause_user_input();
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn input_hook_loop(app: Arc<crate::app::AppState>) {
    let _ = HOOK_ESTOP.set(app.estop.clone());
    let keyboard = unsafe {
        SetWindowsHookExW(
            windows::Win32::UI::WindowsAndMessaging::WH_KEYBOARD_LL,
            Some(keyboard_hook),
            None,
            0,
        )
    };
    let mouse = unsafe {
        SetWindowsHookExW(
            windows::Win32::UI::WindowsAndMessaging::WH_MOUSE_LL,
            Some(mouse_hook),
            None,
            0,
        )
    };
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {}
    if let Ok(hook) = keyboard {
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
    if let Ok(hook) = mouse {
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_input_gate_iss125_integrated_mode_skips_hooks() {
        let production = include_str!("monitor.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let start = production.split("pub fn start").nth(1).unwrap();
        let hook_start = start.split("let hook_app = app.clone();").nth(1).unwrap();
        assert!(
            hook_start
                .trim_start()
                .starts_with("if app.host_approval.is_none() {"),
            "input_hook_loop 启动点缺少 AAW 宿主模式守卫"
        );
        assert!(hook_start.contains("thread::spawn(move || input_hook_loop(hook_app));"));
    }

    #[test]
    fn freeze_gate_dp005_integrated_mode_skips_all_producers() {
        let production = include_str!("monitor.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let start = production.split("pub fn start").nth(1).unwrap();
        let before_hooks = start.split("let hook_app = app.clone();").next().unwrap();
        let (shared, standalone) = before_hooks
            .split_once("if app.host_approval.is_none() {")
            .expect("AAW 模式仍启动独立冻结生产源");

        assert!(shared.contains("crate::input::start_safety(app);"));
        assert!(shared.contains("crate::janitor::start(app);"));
        assert!(standalone.contains("crate::sentinel_platform::start_client(app);"));
        assert!(standalone.contains("add_state_listener"));
        assert!(standalone.contains("hotkey_loop"));
        assert!(standalone.contains("corner_loop"));
        assert!(!standalone.contains("crate::input::start_safety(app);"));
        assert!(!standalone.contains("crate::janitor::start(app);"));
    }

    #[test]
    fn user_input_gate_iss125_standalone_hook_filters_injected_input() {
        let estop = Arc::new(crate::estop::EstopMonitor::new(1000, None));
        let _ = HOOK_ESTOP.set(estop.clone());
        let mut info = MSLLHOOKSTRUCT::default();

        info.flags = 0;
        unsafe { mouse_hook(0, WPARAM(0), LPARAM(&mut info as *mut _ as isize)) };
        assert!(estop.is_user_paused());

        estop.resume_user_input();
        info.flags = 0x01;
        unsafe { mouse_hook(0, WPARAM(0), LPARAM(&mut info as *mut _ as isize)) };
        assert!(!estop.is_user_paused());
    }

    #[test]
    fn user_input_gate_iss125_explicit_pause_gate_remains() {
        let write = include_str!("write.rs");
        let protocol = include_str!("protocol.rs");
        assert!(write.contains("app.estop.is_user_paused()"));
        assert!(protocol.contains("app.estop.pause_user_input()"));
        assert!(protocol.contains("app.estop.resume_user_input()"));
    }
}
