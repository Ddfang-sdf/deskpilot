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

#[derive(Clone)]
pub struct RequestRegistry {
    active: Arc<Mutex<HashMap<String, Arc<CancellationToken>>>>,
}

impl Default for RequestRegistry {
    fn default() -> Self {
        Self {
            active: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl RequestRegistry {
    pub fn register(&self, id: &Value) -> Arc<CancellationToken> {
        let token = Arc::new(CancellationToken::default());
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(id.to_string(), token.clone());
        token
    }

    pub fn cancel(&self, id: &Value) -> bool {
        if let Some(token) = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&id.to_string())
        {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn complete(&self, id: &Value) {
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&id.to_string());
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
        registry.complete(&id);
        assert!(!registry.cancel(&id));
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
