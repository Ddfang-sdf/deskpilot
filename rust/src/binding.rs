use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

#[derive(Debug, Clone, PartialEq)]
pub struct BindingRecord {
    pub token: String,
    pub hwnd: isize,
    pub process_name: String,
    pub window_rect: [i32; 4],
    pub bound_at: f64,
    pub last_active_at: f64,
    pub window_title: String,
    pub session_id: Option<String>,
}

pub trait WindowProbe: Send + Sync {
    fn hwnd_alive(&self, hwnd: isize) -> bool;
    fn process_of(&self, hwnd: isize) -> String;
    fn rect_of(&self, hwnd: isize) -> [i32; 4];
}

pub struct BindingManager {
    probe: Arc<dyn WindowProbe>,
    ttl_seconds: f64,
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    records: Mutex<HashMap<String, BindingRecord>>,
}

impl BindingManager {
    pub fn new(
        probe: Arc<dyn WindowProbe>,
        ttl_seconds: f64,
        clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    ) -> Self {
        Self {
            probe,
            ttl_seconds,
            clock,
            records: Mutex::new(HashMap::new()),
        }
    }

    pub fn create(
        &self,
        hwnd: isize,
        process_name: &str,
        window_rect: [i32; 4],
        window_title: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<BindingRecord, String> {
        let now = (self.clock)();
        let record = BindingRecord {
            token: random_token()?,
            hwnd,
            process_name: process_name.trim().to_lowercase(),
            window_rect,
            bound_at: now,
            last_active_at: now,
            window_title: window_title.unwrap_or("").to_string(),
            session_id: session_id.map(str::to_string),
        };
        self.records
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(record.token.clone(), record.clone());
        Ok(record)
    }

    pub fn validate(&self, token: Option<&str>) -> Option<BindingRecord> {
        let token = token?;
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let record = records.get(token)?.clone();
        if self.is_stale(&record) {
            records.remove(token);
            return None;
        }
        let now = (self.clock)();
        if let Some(current) = records.get_mut(token) {
            current.last_active_at = now;
            return Some(current.clone());
        }
        None
    }

    pub fn detach(&self, token: &str) -> bool {
        self.records
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(token)
            .is_some()
    }

    pub fn reap(&self) -> usize {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let stale: Vec<String> = records
            .values()
            .filter(|record| self.is_stale(record))
            .map(|record| record.token.clone())
            .collect();
        for token in &stale {
            records.remove(token);
        }
        stale.len()
    }

    pub fn count(&self) -> usize {
        self.records
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }

    fn is_stale(&self, record: &BindingRecord) -> bool {
        (self.clock)() - record.last_active_at > self.ttl_seconds
            || !self.probe.hwnd_alive(record.hwnd)
            || self.probe.process_of(record.hwnd).trim().to_lowercase() != record.process_name
    }
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    let status = unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if !status.is_ok() {
        return Err(format!("BCryptGenRandom: {status:?}"));
    }
    Ok(base64_urlsafe(&bytes))
}

fn base64_urlsafe(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = (chunk[0] as u32) << 16
            | (chunk.get(1).copied().unwrap_or(0) as u32) << 8
            | chunk.get(2).copied().unwrap_or(0) as u32;
        for index in 0..4 {
            if index > chunk.len() {
                break;
            }
            let shift = 18 - index * 6;
            output.push(ALPHABET[((value >> shift) & 0x3f) as usize] as char);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeClock(Mutex<f64>);

    impl FakeClock {
        fn now(&self) -> f64 {
            *self.0.lock().unwrap()
        }
        fn advance(&self, seconds: f64) {
            *self.0.lock().unwrap() += seconds;
        }
    }

    struct FakeProbe {
        alive: Mutex<HashMap<isize, bool>>,
        processes: Mutex<HashMap<isize, String>>,
    }

    impl WindowProbe for FakeProbe {
        fn hwnd_alive(&self, hwnd: isize) -> bool {
            self.alive
                .lock()
                .unwrap()
                .get(&hwnd)
                .copied()
                .unwrap_or(false)
        }
        fn process_of(&self, hwnd: isize) -> String {
            self.processes
                .lock()
                .unwrap()
                .get(&hwnd)
                .cloned()
                .unwrap_or_default()
        }
        fn rect_of(&self, hwnd: isize) -> [i32; 4] {
            if hwnd == 1001 {
                [100, 100, 800, 600]
            } else {
                [0, 0, 10, 10]
            }
        }
    }

    fn rig() -> (BindingManager, Arc<FakeProbe>, Arc<FakeClock>) {
        let probe = Arc::new(FakeProbe {
            alive: Mutex::new(HashMap::from([(1001, true), (1002, true)])),
            processes: Mutex::new(HashMap::from([
                (1001, "notepad.exe".into()),
                (1002, "notepad.exe".into()),
            ])),
        });
        let clock = Arc::new(FakeClock(Mutex::new(1000.0)));
        let clock_fn = {
            let clock = clock.clone();
            move || clock.now()
        };
        (
            BindingManager::new(probe.clone(), 600.0, Arc::new(clock_fn)),
            probe,
            clock,
        )
    }

    #[test]
    fn create_and_validate() {
        let (bindings, _, _) = rig();
        let record = bindings
            .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
            .unwrap();
        assert_eq!(record.token.len(), 32);
        assert_eq!(record.hwnd, 1001);
        assert_eq!(record.process_name, "notepad.exe");
        assert_eq!(record.window_rect, [100, 100, 800, 600]);
        assert_eq!(bindings.count(), 1);
        assert_eq!(
            bindings.validate(Some(&record.token)).unwrap().token,
            record.token
        );
    }

    #[test]
    fn create_stores_window_title() {
        let (bindings, _, _) = rig();
        let record = bindings
            .create(
                1001,
                "notepad.exe",
                [100, 100, 800, 600],
                Some("无标题 - 记事本"),
                None,
            )
            .unwrap();
        assert_eq!(record.window_title, "无标题 - 记事本");
    }

    #[test]
    fn create_default_title_empty() {
        let (bindings, _, _) = rig();
        assert_eq!(
            bindings
                .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
                .unwrap()
                .window_title,
            ""
        );
    }

    #[test]
    fn forged_token_rejected() {
        let (bindings, _, _) = rig();
        bindings
            .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
            .unwrap();
        assert!(bindings.validate(Some("forged-token-0000")).is_none());
    }

    #[test]
    fn none_token_rejected() {
        let (bindings, _, _) = rig();
        assert!(bindings.validate(None).is_none());
    }

    #[test]
    fn detach_invalidates() {
        let (bindings, _, _) = rig();
        let record = bindings
            .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
            .unwrap();
        assert!(bindings.detach(&record.token));
        assert!(bindings.validate(Some(&record.token)).is_none());
        assert_eq!(bindings.count(), 0);
    }

    #[test]
    fn activity_refresh() {
        let (bindings, _, clock) = rig();
        let record = bindings
            .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
            .unwrap();
        clock.advance(500.0);
        let first = bindings
            .validate(Some(&record.token))
            .unwrap()
            .last_active_at;
        clock.advance(500.0);
        let second = bindings
            .validate(Some(&record.token))
            .unwrap()
            .last_active_at;
        assert!(second > first);
    }

    #[test]
    fn timeout_invalidates() {
        let (bindings, _, clock) = rig();
        let record = bindings
            .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
            .unwrap();
        clock.advance(601.0);
        assert!(bindings.validate(Some(&record.token)).is_none());
        assert_eq!(bindings.count(), 0);
    }

    #[test]
    fn window_closed_invalidates() {
        let (bindings, probe, _) = rig();
        let record = bindings
            .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
            .unwrap();
        probe.alive.lock().unwrap().insert(1001, false);
        assert!(bindings.validate(Some(&record.token)).is_none());
    }

    #[test]
    fn hwnd_reuse_process_changed() {
        let (bindings, probe, _) = rig();
        let record = bindings
            .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
            .unwrap();
        probe
            .processes
            .lock()
            .unwrap()
            .insert(1001, "evil.exe".into());
        assert!(bindings.validate(Some(&record.token)).is_none());
        assert_eq!(bindings.count(), 0);
    }

    #[test]
    fn reap_removes_dead_and_expired() {
        let (bindings, probe, _) = rig();
        let dead = bindings
            .create(1001, "notepad.exe", [100, 100, 800, 600], None, None)
            .unwrap();
        let live = bindings
            .create(1002, "notepad.exe", [0, 0, 10, 10], None, None)
            .unwrap();
        probe.alive.lock().unwrap().insert(1001, false);
        assert_eq!(bindings.reap(), 1);
        assert!(bindings.validate(Some(&live.token)).is_some());
        assert!(bindings.validate(Some(&dead.token)).is_none());
    }
}
