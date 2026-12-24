use crate::tool_result;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

pub const FREEZE_REFUSED_MSG: &str = "急停冻结中：一切操作已拒绝，等待人类复位";
pub type AuditCallback = Arc<dyn Fn(&str, &str) + Send + Sync>;
type StateListener = Arc<dyn Fn(bool, &str) + Send + Sync>;
type FreezeListener = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct CornerState {
    inside: Option<bool>,
    since: Option<Duration>,
}

pub struct EstopMonitor {
    corner_hold_ms: u64,
    frozen: AtomicBool,
    user_paused: AtomicBool,
    corner: Mutex<CornerState>,
    audit: Option<AuditCallback>,
    external: RwLock<Option<Arc<dyn Fn() -> bool + Send + Sync>>>,
    state_listeners: Mutex<Vec<StateListener>>,
    freeze_listeners: Mutex<Vec<FreezeListener>>,
}

impl EstopMonitor {
    pub fn new(corner_hold_ms: u64, audit: Option<AuditCallback>) -> Self {
        Self {
            corner_hold_ms,
            frozen: AtomicBool::new(false),
            user_paused: AtomicBool::new(false),
            corner: Mutex::new(CornerState::default()),
            audit,
            external: RwLock::new(None),
            state_listeners: Mutex::new(Vec::new()),
            freeze_listeners: Mutex::new(Vec::new()),
        }
    }

    pub fn is_frozen(&self) -> bool {
        if self.frozen_local() {
            return true;
        }
        self.external
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .is_some_and(|query| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| query())).unwrap_or(true)
            })
    }

    pub fn frozen_local(&self) -> bool {
        self.frozen.load(Ordering::SeqCst)
    }

    pub fn pause_user_input(&self) {
        self.user_paused.store(true, Ordering::SeqCst);
    }

    pub fn resume_user_input(&self) {
        self.user_paused.store(false, Ordering::SeqCst);
    }

    pub fn is_user_paused(&self) -> bool {
        self.user_paused.load(Ordering::SeqCst)
    }

    pub fn set_external(&self, query: Option<Arc<dyn Fn() -> bool + Send + Sync>>) {
        *self
            .external
            .write()
            .unwrap_or_else(|error| error.into_inner()) = query;
    }

    pub fn add_state_listener(&self, listener: StateListener) {
        self.state_listeners
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(listener);
    }

    pub fn add_freeze_listener(&self, listener: FreezeListener) {
        self.freeze_listeners
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(listener);
    }

    pub fn on_trigger_hotkey(&self) {
        self.trigger("热键 Ctrl+Shift+F12");
    }

    pub fn on_reset_hotkey(&self) {
        self.resume_user_input();
        self.reset("复位热键 Ctrl+Shift+F11");
    }

    pub fn dialog_reset(&self) {
        self.resume_user_input();
        self.reset("冻结提示弹窗");
    }

    pub fn rejected() -> Value {
        tool_result(false, "EMERGENCY_STOP", FREEZE_REFUSED_MSG, Value::Null)
    }

    pub fn check_corner_at(&self, x: i32, y: i32, now: Duration) {
        let inside = x <= 0 && y <= 0;
        let mut corner = self
            .corner
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match corner.inside {
            None => corner.inside = Some(inside),
            Some(previous) => {
                if inside {
                    if !previous {
                        corner.since = Some(now);
                    } else if corner.since.is_some_and(|since| {
                        now.saturating_sub(since) >= Duration::from_millis(self.corner_hold_ms)
                    }) {
                        drop(corner);
                        self.trigger("鼠标甩角");
                        return;
                    }
                } else {
                    corner.since = None;
                }
                corner.inside = Some(inside);
            }
        }
    }

    fn trigger(&self, source: &str) {
        if self.frozen.swap(true, Ordering::SeqCst) {
            return;
        }
        self.event("急停触发", source);
        for listener in self
            .freeze_listeners
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
        {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener()));
        }
        self.notify(true, source);
    }

    fn reset(&self, source: &str) {
        if !self.frozen.swap(false, Ordering::SeqCst) {
            self.event("复位请求-未冻结", source);
            return;
        }
        *self
            .corner
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = CornerState::default();
        self.event("急停复位", source);
        self.notify(false, source);
    }

    fn event(&self, event: &str, detail: &str) {
        if let Some(audit) = &self.audit {
            audit(event, detail);
        }
    }

    fn notify(&self, frozen: bool, source: &str) {
        for listener in self
            .state_listeners
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
        {
            let _ =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(frozen, source)));
        }
    }
}
