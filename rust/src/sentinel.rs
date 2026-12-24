use serde_json::{Value, json};
use std::sync::Mutex;

pub const PIPE_PUBLIC: &str = r"\\.\pipe\DeskPilotSentinel";
pub const PIPE_UNFREEZE: &str = r"\\.\pipe\DeskPilotSentinelU";
pub const MAX_MESSAGE: usize = 2048;

#[derive(Default)]
pub struct FlagMachine {
    state: Mutex<(bool, String, String)>,
}

impl FlagMachine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn frozen(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .0
    }

    pub fn frame(&self) -> Value {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        json!({"frozen": state.0, "source": state.1, "ts": state.2})
    }

    pub fn report(&self, frozen: bool, source: &str, ts: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !frozen || state.0 {
            return false;
        }
        *state = (true, source.to_string(), ts.to_string());
        true
    }

    pub fn unfreeze(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.0 {
            return false;
        }
        state.0 = false;
        true
    }
}

pub fn parse_message(data: &[u8]) -> Option<Value> {
    if data.is_empty() || data.len() > MAX_MESSAGE {
        return None;
    }
    let message: Value = serde_json::from_slice(data).ok()?;
    let object = message.as_object()?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "cmd" | "frozen" | "source" | "ts"))
    {
        return None;
    }
    if !matches!(
        object.get("cmd").and_then(Value::as_str),
        Some("query" | "report" | "unfreeze")
    ) {
        return None;
    }
    if object
        .get("frozen")
        .is_some_and(|value| !value.is_boolean())
        || ["source", "ts"]
            .iter()
            .any(|key| object.get(*key).is_some_and(|value| !value.is_string()))
    {
        return None;
    }
    Some(message)
}

pub fn handle_message(machine: &FlagMachine, data: &[u8]) -> Option<Value> {
    let message = parse_message(data)?;
    match message["cmd"].as_str()? {
        "query" => Some(machine.frame()),
        "report" if message["frozen"] == true => {
            machine.report(
                true,
                message["source"].as_str().unwrap_or(""),
                message["ts"].as_str().unwrap_or(""),
            );
            Some(json!({"ok": true}))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientState {
    Unknown,
    Connected,
    Unreachable,
    Degraded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectFailure {
    NotFound,
    Unreachable,
    VerifyFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameEffect {
    None,
    Unfreeze,
}

pub struct SentinelClient {
    state: ClientState,
    flag: bool,
}

impl SentinelClient {
    pub fn new() -> Self {
        Self {
            state: ClientState::Unknown,
            flag: false,
        }
    }

    pub fn state(&self) -> ClientState {
        self.state
    }

    pub fn frozen_effective(&self) -> bool {
        match self.state {
            ClientState::Degraded => false,
            ClientState::Connected => self.flag,
            ClientState::Unknown | ClientState::Unreachable => true,
        }
    }

    pub fn apply_connection_result(
        &mut self,
        result: Result<Value, ConnectFailure>,
        task_present: bool,
    ) {
        match result {
            Ok(frame) => self.connect(frame),
            Err(ConnectFailure::NotFound) if !task_present => self.state = ClientState::Degraded,
            Err(_) => self.state = ClientState::Unreachable,
        }
    }

    pub fn connect(&mut self, frame: Value) {
        self.flag = frame["frozen"].as_bool().unwrap_or(true);
        self.state = ClientState::Connected;
    }

    pub fn disconnect(&mut self) {
        self.state = ClientState::Unreachable;
    }

    pub fn apply_frame(&mut self, frame: Value) -> Option<FrameEffect> {
        let frozen = frame["frozen"].as_bool()?;
        let previous = self.flag;
        self.flag = frozen;
        Some(if previous && !frozen {
            FrameEffect::Unfreeze
        } else {
            FrameEffect::None
        })
    }

    pub fn reconcile_report(&self, local_frozen: bool) -> Option<&'static str> {
        (self.state == ClientState::Connected && local_frozen && !self.flag)
            .then_some("哨兵重启丢旗,本地冻结态对齐复旗")
    }

    pub fn backoff_sequence(&self, count: usize) -> Vec<f64> {
        (1..=count)
            .map(|retry| [1.0, 2.0, 5.0][(retry - 1).min(2)])
            .collect()
    }
}

impl Default for SentinelClient {
    fn default() -> Self {
        Self::new()
    }
}
