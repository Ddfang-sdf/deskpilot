use deskpilot::app::AppState;
use deskpilot::estop::EstopMonitor;
use deskpilot::policy::Policy;
use deskpilot::request::CancellationToken;
use deskpilot::sentinel::{ClientState, FlagMachine, SentinelClient, handle_message};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn monitor(hold_ms: u64) -> EstopMonitor {
    EstopMonitor::new(hold_ms, None)
}

#[test]
fn hotkey_trigger_reset_and_noop_are_audited() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let estop = EstopMonitor::new(
        1000,
        Some(Arc::new(move |event, detail| {
            sink.lock()
                .unwrap()
                .push((event.to_string(), detail.to_string()));
        })),
    );
    estop.on_reset_hotkey();
    estop.on_trigger_hotkey();
    assert!(estop.is_frozen());
    estop.on_reset_hotkey();
    estop.dialog_reset();
    assert!(!estop.is_frozen());
    let events = events.lock().unwrap();
    assert_eq!(
        events
            .iter()
            .map(|item| item.0.as_str())
            .collect::<Vec<_>>(),
        ["复位请求-未冻结", "急停触发", "急停复位", "复位请求-未冻结",]
    );
}

#[test]
fn corner_requires_outside_to_inside_edge_and_full_hold() {
    let estop = monitor(1000);
    estop.check_corner_at(0, 0, Duration::ZERO);
    estop.check_corner_at(0, 0, Duration::from_secs(5));
    assert!(!estop.is_frozen());
    estop.check_corner_at(500, 500, Duration::from_secs(5));
    estop.check_corner_at(0, 0, Duration::from_secs(5));
    estop.check_corner_at(0, 0, Duration::from_millis(5999));
    assert!(!estop.is_frozen());
    estop.check_corner_at(0, 0, Duration::from_millis(6000));
    assert!(estop.is_frozen());
}

#[test]
fn leaving_corner_restarts_hold_and_reset_rebaselines() {
    let estop = monitor(1000);
    estop.check_corner_at(500, 500, Duration::ZERO);
    estop.check_corner_at(0, 0, Duration::from_millis(100));
    estop.check_corner_at(500, 500, Duration::from_millis(200));
    estop.check_corner_at(0, 0, Duration::from_millis(300));
    estop.check_corner_at(0, 0, Duration::from_millis(1299));
    assert!(!estop.is_frozen());
    estop.check_corner_at(0, 0, Duration::from_millis(1300));
    assert!(estop.is_frozen());
    estop.on_reset_hotkey();
    estop.check_corner_at(0, 0, Duration::from_secs(20));
    assert!(!estop.is_frozen());
}

#[test]
fn frozen_gate_rejects_every_tool_before_dispatch() {
    let policy = Policy {
        audit_dir: std::env::temp_dir().join(format!("dp-freeze-gate-{}", std::process::id())),
        ..Policy::default()
    };
    let app = AppState::new(policy).unwrap();
    app.estop.on_trigger_hotkey();
    for tool in deskpilot::contract::IMPLEMENTED_TOOLS {
        let result = app.call(tool, &json!({}), &CancellationToken::default());
        assert_eq!(result["ok"], false, "{tool}");
        assert_eq!(result["error_code"], "EMERGENCY_STOP", "{tool}");
        assert_eq!(
            result["message"],
            "急停冻结中：一切操作已拒绝，等待人类复位"
        );
    }
}

#[test]
fn sentinel_flag_is_idempotent_and_public_pipe_cannot_unfreeze() {
    let machine = FlagMachine::new();
    assert_eq!(
        handle_message(&machine, br#"{"cmd":"query"}"#).unwrap()["frozen"],
        false
    );
    assert_eq!(
        handle_message(
            &machine,
            br#"{"cmd":"report","frozen":true,"source":"s","ts":"t"}"#
        )
        .unwrap()["ok"],
        true
    );
    assert!(machine.frozen());
    assert_eq!(
        handle_message(
            &machine,
            br#"{"cmd":"report","frozen":true,"source":"s","ts":"t"}"#
        )
        .unwrap()["ok"],
        true
    );
    for bad in [
        &br#"{"cmd":"unfreeze"}"#[..],
        &br#"{"cmd":"report","frozen":false}"#[..],
        &br#"{"cmd":"query","evil":1}"#[..],
        &br#"{"cmd":"report","frozen":true,"source":1}"#[..],
        &br#"[1,2]"#[..],
    ] {
        assert!(handle_message(&machine, bad).is_none());
        assert!(machine.frozen());
    }
    assert!(handle_message(&machine, &vec![b'x'; 2049]).is_none());
    assert!(machine.unfreeze());
    assert!(!machine.frozen());
}

#[test]
fn real_public_pipe_query_and_report_roundtrip() {
    let name = format!(r"\\.\pipe\DeskPilotReq014Test{}", std::process::id());
    let machine = Arc::new(FlagMachine::new());
    let server_machine = machine.clone();
    let server_name = name.clone();
    let server = std::thread::spawn(move || {
        deskpilot::sentinel_platform::serve_public_once(&server_name, server_machine)
    });
    let mut connection = None;
    for _ in 0..100 {
        match deskpilot::sentinel_platform::connect_pipe(&name, false) {
            Ok(value) => {
                connection = Some(value);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let connection = connection.expect("隔离公共管道应可连接");
    assert_eq!(connection.recv().unwrap()["frozen"], false);
    connection.send(&json!({"cmd": "query"})).unwrap();
    assert_eq!(connection.recv().unwrap()["frozen"], false);
    connection
        .send(&json!({"cmd": "report", "frozen": true, "source": "test", "ts": "t"}))
        .unwrap();
    assert_eq!(connection.recv().unwrap()["ok"], true);
    assert!(machine.frozen());
    drop(connection);
    assert!(server.join().unwrap().is_err());
}

#[test]
fn sentinel_client_fail_closed_and_degrades_only_when_never_installed() {
    let mut client = SentinelClient::new();
    assert_eq!(client.state(), ClientState::Unknown);
    assert!(client.frozen_effective());
    client.apply_connection_result(Err(deskpilot::sentinel::ConnectFailure::NotFound), false);
    assert_eq!(client.state(), ClientState::Degraded);
    assert!(!client.frozen_effective());
    client.apply_connection_result(Err(deskpilot::sentinel::ConnectFailure::Unreachable), true);
    assert_eq!(client.state(), ClientState::Unreachable);
    assert!(client.frozen_effective());
    assert_eq!(client.backoff_sequence(5), vec![1.0, 2.0, 5.0, 5.0, 5.0]);
}

#[test]
fn sentinel_push_reset_and_restart_reconcile() {
    let mut client = SentinelClient::new();
    client.connect(json!({"frozen": true}));
    assert!(client.frozen_effective());
    assert_eq!(
        client.apply_frame(json!({"frozen": false})),
        Some(deskpilot::sentinel::FrameEffect::Unfreeze)
    );
    client.disconnect();
    assert!(client.frozen_effective());
    client.connect(json!({"frozen": false}));
    assert_eq!(
        client.reconcile_report(true),
        Some("哨兵重启丢旗,本地冻结态对齐复旗")
    );
}
