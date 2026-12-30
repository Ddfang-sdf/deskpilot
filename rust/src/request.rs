use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

#[derive(Debug, Default, Clone)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn sleep(&self, duration: Duration) -> bool {
        let mut remaining = duration;
        while !remaining.is_zero() && !self.is_cancelled() {
            let slice = remaining.min(Duration::from_millis(25));
            thread::sleep(slice);
            remaining = remaining.saturating_sub(slice);
        }
        self.is_cancelled()
    }
}

pub const REQUEST_STATE_CAPACITY: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestState {
    Missing,
    PendingCancelled,
    Active,
    ActiveCancelled,
    Completed,
}

struct RequestEntry {
    state: RequestState,
    token: Arc<CancellationToken>,
}

#[derive(Default)]
struct RegistryInner {
    entries: HashMap<String, RequestEntry>,
    diagnostic: Option<String>,
}

#[derive(Clone)]
pub struct RequestRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

impl Default for RequestRegistry {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(RegistryInner::default())),
        }
    }
}

impl RequestRegistry {
    fn key(id: &Value) -> Option<String> {
        match id {
            Value::String(value) if value.len() <= 256 => Some(id.to_string()),
            Value::Number(_) => Some(id.to_string()),
            _ => None,
        }
    }

    fn reject(inner: &mut RegistryInner, message: &str) -> Arc<CancellationToken> {
        inner.diagnostic = Some(message.to_string());
        eprintln!("{message}");
        let token = Arc::new(CancellationToken::default());
        token.cancel();
        token
    }

    fn evict_completed(inner: &mut RegistryInner) -> bool {
        let Some(key) = inner
            .entries
            .iter()
            .find(|(_, entry)| entry.state == RequestState::Completed)
            .map(|(key, _)| key.clone())
        else {
            return false;
        };
        inner.entries.remove(&key);
        true
    }

    pub fn register(&self, id: &Value) -> Arc<CancellationToken> {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.diagnostic = None;
        let Some(key) = Self::key(id) else {
            return Self::reject(&mut inner, "请求 ID 非法，已拒绝登记");
        };
        if let Some(entry) = inner.entries.get_mut(&key) {
            return match entry.state {
                RequestState::PendingCancelled => {
                    entry.state = RequestState::ActiveCancelled;
                    entry.token.clone()
                }
                RequestState::Active | RequestState::ActiveCancelled => {
                    let duplicate = Arc::new(CancellationToken::default());
                    duplicate.cancel();
                    duplicate
                }
                RequestState::Completed => {
                    let token = Arc::new(CancellationToken::default());
                    *entry = RequestEntry {
                        state: RequestState::Active,
                        token: token.clone(),
                    };
                    token
                }
                RequestState::Missing => unreachable!(),
            };
        }
        if inner.entries.len() >= REQUEST_STATE_CAPACITY && !Self::evict_completed(&mut inner) {
            return Self::reject(&mut inner, "请求注册表容量耗尽，已拒绝无法保证取消的请求");
        }
        let token = Arc::new(CancellationToken::default());
        inner.entries.insert(
            key,
            RequestEntry {
                state: RequestState::Active,
                token: token.clone(),
            },
        );
        token
    }

    pub fn cancel(&self, id: &Value) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.diagnostic = None;
        let Some(key) = Self::key(id) else {
            inner.diagnostic = Some("请求 ID 非法，已拒绝取消".to_string());
            return false;
        };
        if let Some(entry) = inner.entries.get_mut(&key) {
            return match entry.state {
                RequestState::PendingCancelled => true,
                RequestState::Active | RequestState::ActiveCancelled => {
                    entry.token.cancel();
                    entry.state = RequestState::ActiveCancelled;
                    true
                }
                RequestState::Completed => false,
                RequestState::Missing => unreachable!(),
            };
        }
        if inner.entries.len() >= REQUEST_STATE_CAPACITY && !Self::evict_completed(&mut inner) {
            Self::reject(&mut inner, "请求注册表容量耗尽，已拒绝保留取消意图");
            return false;
        }
        let token = Arc::new(CancellationToken::default());
        token.cancel();
        inner.entries.insert(
            key,
            RequestEntry {
                state: RequestState::PendingCancelled,
                token,
            },
        );
        true
    }

    pub fn complete(&self, id: &Value, token: &Arc<CancellationToken>) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        let Some(key) = Self::key(id) else {
            return false;
        };
        let Some(entry) = inner.entries.get_mut(&key) else {
            return false;
        };
        if !matches!(
            entry.state,
            RequestState::Active | RequestState::ActiveCancelled
        ) || !Arc::ptr_eq(&entry.token, token)
        {
            return false;
        }
        entry.state = RequestState::Completed;
        true
    }

    pub fn state(&self, id: &Value) -> RequestState {
        let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        Self::key(id)
            .and_then(|key| inner.entries.get(&key).map(|entry| entry.state))
            .unwrap_or(RequestState::Missing)
    }

    pub fn state_len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .len()
    }

    pub fn last_diagnostic(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .diagnostic
            .clone()
    }
}

type Job = Box<dyn FnOnce() + Send + 'static>;

#[derive(Clone)]
pub struct WorkerPool {
    sender: mpsc::SyncSender<Job>,
}

impl WorkerPool {
    pub fn new(size: usize) -> Self {
        assert!(size > 0);
        let (sender, receiver) = mpsc::sync_channel::<Job>(32);
        let receiver = Arc::new(Mutex::new(receiver));
        for _ in 0..size {
            let receiver = receiver.clone();
            thread::spawn(move || {
                loop {
                    let job = match receiver.lock() {
                        Ok(guard) => guard.recv(),
                        Err(_) => return,
                    };
                    match job {
                        Ok(job) => job(),
                        Err(_) => return,
                    }
                }
            });
        }
        Self { sender }
    }

    pub fn execute(&self, job: impl FnOnce() + Send + 'static) -> Result<(), String> {
        self.sender
            .try_send(Box::new(job))
            .map_err(|_| "BACKPRESSURE".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn cancellation_is_observed_within_one_poll_slice() {
        let registry = RequestRegistry::default();
        let id = json!(7);
        let token = registry.register(&id);
        assert!(registry.cancel(&id));
        assert!(token.is_cancelled());
        assert!(registry.cancel(&id));
        assert!(registry.complete(&id, &token));
        assert!(!registry.cancel(&id));
    }

    #[test]
    fn tc126_u01_cancel_before_register_is_retained() {
        let registry = RequestRegistry::default();
        let id = json!("u01");
        assert!(registry.cancel(&id));
        let token = registry.register(&id);
        assert!(token.is_cancelled());
        let business_calls = AtomicUsize::new(0);
        if !token.is_cancelled() {
            business_calls.fetch_add(1, Ordering::AcqRel);
        }
        assert_eq!(business_calls.load(Ordering::Acquire), 0);
        assert_eq!(registry.state(&id), RequestState::ActiveCancelled);
    }

    #[test]
    fn tc126_u02_cancel_after_register_before_execution_blocks_business() {
        let registry = RequestRegistry::default();
        let id = json!("u02");
        let token = registry.register(&id);
        assert!(registry.cancel(&id));
        let business_calls = AtomicUsize::new(0);
        if !token.is_cancelled() {
            business_calls.fetch_add(1, Ordering::AcqRel);
        }
        assert_eq!(business_calls.load(Ordering::Acquire), 0);
    }

    #[test]
    fn tc126_u03_active_cancel_is_observed_and_completes() {
        let registry = RequestRegistry::default();
        let id = json!("u03");
        let token = registry.register(&id);
        assert!(registry.cancel(&id));
        assert!(token.is_cancelled());
        assert!(registry.complete(&id, &token));
        assert_eq!(registry.state(&id), RequestState::Completed);
    }

    #[test]
    fn tc126_u04_duplicate_cancel_is_idempotent() {
        let registry = RequestRegistry::default();
        let id = json!("u04");
        assert!(registry.cancel(&id));
        assert!(registry.cancel(&id));
        let token = registry.register(&id);
        assert!(registry.cancel(&id));
        assert!(registry.cancel(&id));
        assert!(token.is_cancelled());
        assert_eq!(registry.state_len(), 1);
        assert_eq!(registry.state(&id), RequestState::ActiveCancelled);
    }

    #[test]
    fn tc126_u05_late_cancel_after_completion_does_not_poison_reuse() {
        let registry = RequestRegistry::default();
        let id = json!("u05");
        let old = registry.register(&id);
        assert!(registry.complete(&id, &old));
        assert!(!registry.cancel(&id));
        let current = registry.register(&id);
        assert!(!current.is_cancelled());
        assert_eq!(registry.state(&id), RequestState::Active);
    }

    #[test]
    fn tc126_u06_old_completion_cannot_complete_new_worker() {
        let registry = RequestRegistry::default();
        let id = json!("u06");
        let old = registry.register(&id);
        assert!(registry.complete(&id, &old));
        let current = registry.register(&id);
        assert!(!registry.complete(&id, &old));
        assert_eq!(registry.state(&id), RequestState::Active);
        assert!(registry.complete(&id, &current));
        assert_eq!(registry.state(&id), RequestState::Completed);
    }

    #[test]
    fn tc126_u07_different_ids_are_isolated() {
        let registry = RequestRegistry::default();
        let first = registry.register(&json!("a"));
        let second = registry.register(&json!("b"));
        assert!(registry.cancel(&json!("a")));
        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
        assert_eq!(registry.state(&json!("b")), RequestState::Active);
    }

    #[test]
    fn tc126_u08_duplicate_active_id_cannot_execute_twice() {
        let registry = RequestRegistry::default();
        let id = json!("u08");
        let first = registry.register(&id);
        let second = registry.register(&id);
        assert!(second.is_cancelled());
        assert!(!first.is_cancelled());
        assert!(!registry.complete(&id, &second));
        assert!(registry.complete(&id, &first));
    }

    #[test]
    fn tc126_u09_capacity_exhaustion_fails_closed_with_diagnostic() {
        let registry = RequestRegistry::default();
        for index in 0..REQUEST_STATE_CAPACITY {
            assert!(registry.cancel(&json!(format!("pending-{index}"))));
        }
        let token = registry.register(&json!("overflow"));
        assert!(token.is_cancelled());
        assert!(
            registry
                .last_diagnostic()
                .is_some_and(|message| message.contains("容量"))
        );
    }

    #[test]
    fn tc126_u10_completed_entries_are_reused_and_only_completed_are_evicted() {
        let registry = RequestRegistry::default();
        let reused = json!("reused");
        for _ in 0..100 {
            let token = registry.register(&reused);
            assert!(registry.complete(&reused, &token));
        }
        assert_eq!(registry.state_len(), 1);
        assert_eq!(registry.state(&reused), RequestState::Completed);
        for index in 0..REQUEST_STATE_CAPACITY - 1 {
            assert!(registry.cancel(&json!(format!("pending-{index}"))));
        }
        let token = registry.register(&reused);
        assert!(!token.is_cancelled());
        assert_eq!(registry.state_len(), REQUEST_STATE_CAPACITY);
        let overflow = registry.register(&json!("overflow"));
        assert!(overflow.is_cancelled());
        assert_eq!(registry.state(&reused), RequestState::Active);
        assert_eq!(
            registry.state(&json!("pending-0")),
            RequestState::PendingCancelled
        );
    }

    #[test]
    fn tc126_u11_pending_cancel_registers_and_completes() {
        let registry = RequestRegistry::default();
        let id = json!("u11");
        assert!(registry.cancel(&id));
        let token = registry.register(&id);
        assert!(token.is_cancelled());
        assert!(registry.complete(&id, &token));
        assert_eq!(registry.state(&id), RequestState::Completed);
        assert_eq!(registry.state_len(), 1);
    }

    #[test]
    fn tc126_u12_complete_missing_or_pending_preserves_state() {
        let registry = RequestRegistry::default();
        let id = json!("u12");
        let unrelated = Arc::new(CancellationToken::default());
        assert!(!registry.complete(&id, &unrelated));
        assert_eq!(registry.state(&id), RequestState::Missing);
        assert!(registry.cancel(&id));
        assert!(!registry.complete(&id, &unrelated));
        assert_eq!(registry.state(&id), RequestState::PendingCancelled);
        assert!(registry.register(&id).is_cancelled());
    }

    #[test]
    fn tc126_u13_json_id_types_are_distinct_and_invalid_ids_are_rejected() {
        let registry = RequestRegistry::default();
        let numeric = registry.register(&json!(1));
        let string = registry.register(&json!("1"));
        assert!(registry.cancel(&json!(1)));
        assert!(numeric.is_cancelled());
        assert!(!string.is_cancelled());
        assert!(registry.register(&Value::Null).is_cancelled());
        assert!(registry.register(&json!("x".repeat(4097))).is_cancelled());
        assert!(registry.last_diagnostic().is_some());
    }

    #[test]
    fn tc126_u14_backpressure_completes_request_state() {
        let pool = WorkerPool::new(1);
        let (started_sender, started_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        pool.execute(move || {
            started_sender.send(()).unwrap();
            release_receiver.recv().unwrap();
        })
        .unwrap();
        started_receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        for _ in 0..32 {
            pool.execute(|| {}).unwrap();
        }
        let registry = RequestRegistry::default();
        let id = json!("backpressure");
        let token = registry.register(&id);
        let error = pool.execute(|| {}).unwrap_err();
        assert_eq!(error, "BACKPRESSURE");
        assert!(registry.complete(&id, &token));
        release_sender.send(()).unwrap();
        assert_eq!(registry.state(&id), RequestState::Completed);
    }

    #[test]
    fn worker_pool_executes_all_jobs() {
        let pool = WorkerPool::new(2);
        let count = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = mpsc::channel();
        for _ in 0..20 {
            let count = count.clone();
            let sender = sender.clone();
            pool.execute(move || {
                count.fetch_add(1, Ordering::AcqRel);
                sender.send(()).unwrap();
            })
            .unwrap();
        }
        for _ in 0..20 {
            receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        assert_eq!(count.load(Ordering::Acquire), 20);
    }
}
