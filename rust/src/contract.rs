use serde_json::Value;
use std::sync::OnceLock;

pub const IMPLEMENTED_TOOLS: [&str; 34] = [
    "find_window",
    "get_ui_tree",
    "get_clickable_map",
    "list_desktop_icons",
    "template_match",
    "get_cursor",
    "get_clipboard",
    "browser_snapshot",
    "browser_get_rect",
    "browser_click",
    "browser_type",
    "screenshot",
    "ocr",
    "wait_for_window",
    "wait_for_element",
    "move",
    "scroll",
    "attach",
    "detach",
    "request_remove_from_whitelist",
    "launch_app",
    "activate_window",
    "set_window_rect",
    "click_element",
    "type_element",
    "click",
    "click_text",
    "type_text",
    "key",
    "set_clipboard",
    "drag",
    "mouse_down",
    "mouse_up",
    "hold",
];

static CONTRACT: OnceLock<Value> = OnceLock::new();

pub fn golden() -> &'static Value {
    CONTRACT.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../audit/req014-rust/golden/mcp-public-contract.json"
        ))
        .expect("embedded MCP contract must be valid JSON")
    })
}

pub fn initialize() -> Value {
    golden()["initialize"].clone()
}

pub fn initialize_for(params: &Value) -> Value {
    let mut initialized = initialize();
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    if matches!(
        requested,
        Some("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")
    ) {
        initialized["protocolVersion"] = Value::from(requested);
    }
    initialized
}

pub fn tools() -> Vec<Value> {
    golden()["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| IMPLEMENTED_TOOLS.contains(&name))
        })
        .cloned()
        .collect()
}

pub fn is_implemented(name: &str) -> bool {
    IMPLEMENTED_TOOLS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frozen_contract_has_all_final_tools_and_errors() {
        assert_eq!(golden()["tools"].as_array().unwrap().len(), 34);
        assert_eq!(golden()["initialize"]["protocolVersion"], "2025-11-25");
        assert_eq!(golden()["initialize"]["serverInfo"]["name"], "deskpilot");
        assert!(
            golden()["initialize"]["instructions"]
                .as_str()
                .unwrap()
                .starts_with("DeskPilot")
        );
    }

    #[test]
    fn initialize_negotiates_supported_client_versions() {
        for version in ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"] {
            assert_eq!(
                initialize_for(&json!({"protocolVersion": version}))["protocolVersion"],
                version
            );
        }
        assert_eq!(
            initialize_for(&json!({"protocolVersion": "1999-01-01"}))["protocolVersion"],
            "2025-11-25"
        );
    }

    #[test]
    fn r1_tools_are_exact_golden_objects() {
        let listed = tools();
        assert_eq!(listed.len(), IMPLEMENTED_TOOLS.len());
        for tool in listed {
            let name = tool["name"].as_str().unwrap();
            let expected = golden()["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|candidate| candidate["name"] == name)
                .unwrap();
            assert_eq!(&tool, expected);
        }
    }
}
