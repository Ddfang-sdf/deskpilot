use crate::app::AppState;
use crate::binding::BindingRecord;
use crate::request::CancellationToken;
use crate::{native, tool_result, uia};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

fn error(code: &str, message: impl Into<String>) -> Value {
    tool_result(false, code, message, Value::Null)
}

fn deny(
    app: &AppState,
    tool: &str,
    params: &Value,
    level: &str,
    token: &str,
    started: Instant,
    result: Value,
) -> Value {
    let _ = app.audit.record_session(
        tool,
        params,
        level,
        &result,
        started,
        token,
        params.get("_aaw_session_id").and_then(Value::as_str),
    );
    result
}

fn validate(tool: &str, params: &Value, app: &AppState) -> Result<(), Value> {
    let object = params
        .as_object()
        .ok_or_else(|| error("INVALID_PARAMS", "参数必须为映射"))?;
    if !matches!(tool, "launch_app" | "browser_click" | "browser_type")
        && !object.get("token").is_some_and(Value::is_string)
    {
        return Err(error("INVALID_PARAMS", "参数 token 必须为字符串"));
    }
    if tool == "launch_app" && !object.get("app").is_some_and(Value::is_string) {
        return Err(error("INVALID_PARAMS", "参数 app 必须为字符串"));
    }
    if matches!(tool, "type_element" | "type_text" | "set_clipboard") {
        let text = object
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| error("INVALID_PARAMS", "参数 text 必须为字符串"))?;
        if text.chars().count() > app.policy.input_max_chars {
            return Err(error(
                "INVALID_PARAMS",
                format!(
                    "文本长度超过 input_max_chars={}",
                    app.policy.input_max_chars
                ),
            ));
        }
    }
    if matches!(tool, "click_element" | "type_element") {
        let has_name = object.get("name").is_some();
        let has_id = object.get("automation_id").is_some();
        let has_type = tool == "click_element" && object.get("control_type").is_some();
        let has_som = tool == "click_element" && object.get("som_id").is_some();
        if has_som && has_type {
            return Err(error(
                "INVALID_PARAMS",
                "som_id 与 control_type 为两条寻址路径,不可同传",
            ));
        }
        if !has_name && !has_id && !has_type && !has_som {
            return Err(error("INVALID_PARAMS", "缺少元素定位参数"));
        }
    }
    Ok(())
}

fn terminal_level(app: &AppState, binding: &BindingRecord) -> &'static str {
    if app.policy.terminal_apps.contains(&binding.process_name) {
        "L3"
    } else {
        "L2"
    }
}

fn launch_binding(tool: &str, params: &Value) -> BindingRecord {
    let app = if matches!(tool, "browser_click" | "browser_type") {
        "msedge.exe"
    } else {
        params["app"].as_str().unwrap()
    };
    let process = app.rsplit(['\\', '/']).next().unwrap_or(app).to_lowercase();
    BindingRecord {
        token: String::new(),
        hwnd: 0,
        process_name: process,
        window_rect: [0; 4],
        bound_at: 0.0,
        last_active_at: 0.0,
        window_title: app.to_string(),
        session_id: params
            .get("_aaw_session_id")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

struct WriteActivity<'a>(&'a AtomicUsize);

impl Drop for WriteActivity<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn guard_repeat_and_progress(app: &AppState, tool: &str, params: &Value) -> Result<(), Value> {
    if tool != "click_element" || !app.policy.progress_guard_enabled {
        return Ok(());
    }
    let key = format!("{tool}:{}", params["name"].as_str().unwrap_or(""));
    if app
        .repeat_counts
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&key)
        .copied()
        .unwrap_or(0)
        >= 3
    {
        return Err(error(
            "REPEAT_ACTION_BLOCKED",
            "连续近似重复点击已暂停，请重新观察目标",
        ));
    }
    if app
        .progress_counts
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&key)
        .copied()
        .unwrap_or(0)
        >= 3
    {
        return Err(error(
            "NO_PROGRESS_BLOCKED",
            "连续动作无有效进展，请重新观察或人工接管",
        ));
    }
    Ok(())
}

fn record_repeat_and_progress(
    app: &AppState,
    tool: &str,
    params: &Value,
    before: &str,
    after: &str,
) {
    if tool != "click_element" || !app.policy.progress_guard_enabled {
        return;
    }
    let key = format!("{tool}:{}", params["name"].as_str().unwrap_or(""));
    *app.repeat_counts
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .entry(key.clone())
        .or_insert(0) += 1;
    let changed = match (
        crate::ocr::load_image(std::path::Path::new(before)),
        crate::ocr::load_image(std::path::Path::new(after)),
    ) {
        (Ok(before), Ok(after)) => before.rgb != after.rgb,
        _ => true,
    };
    let mut counts = app
        .progress_counts
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if changed {
        counts.insert(key, 0);
    } else {
        *counts.entry(key).or_insert(0) += 1;
    }
}

pub fn call(
    app: &Arc<AppState>,
    tool: &str,
    params: &Value,
    cancelled: &CancellationToken,
) -> Value {
    let started = Instant::now();
    app.active_writes.fetch_add(1, Ordering::SeqCst);
    let _activity = WriteActivity(&app.active_writes);
    if app.estop.is_user_paused() {
        return deny(
            app,
            tool,
            params,
            "L2",
            "",
            started,
            error(
                "USER_TAKEOVER",
                "检测到真实用户输入，Agent 已暂停；请由用户显式交还后重试",
            ),
        );
    }
    if let Err(result) = validate(tool, params, app) {
        return deny(app, tool, params, "L2", "", started, result);
    }
    let launch = matches!(tool, "launch_app" | "browser_click" | "browser_type");
    let token = params.get("token").and_then(Value::as_str).unwrap_or("");
    if let Err(result) = guard_repeat_and_progress(app, tool, params) {
        return deny(app, tool, params, "L2", token, started, result);
    }
    let binding = if launch {
        launch_binding(tool, params)
    } else {
        let Some(binding) = app.bindings.validate(Some(token)) else {
            return deny(
                app,
                tool,
                params,
                "L2",
                token,
                started,
                error(
                    "NO_BINDING",
                    "无有效绑定：请先 attach；原绑定可能已超时或窗口已关",
                ),
            );
        };
        binding
    };
    let mut level = if tool == "scroll" && !app.policy.terminal_apps.contains(&binding.process_name)
    {
        "L1"
    } else {
        terminal_level(app, &binding)
    };
    if app
        .cap_of(&binding.process_name, binding.session_id.as_deref())
        .is_none()
        && app.is_revoked(&binding.process_name)
    {
        return deny(
            app,
            tool,
            params,
            level,
            token,
            started,
            error(
                "REVOKED_BY_HUMAN",
                format!("目标进程 {} 已被人类从白名单移出", binding.process_name),
            ),
        );
    }
    if binding.process_name == "deskpilot.exe" {
        return deny(
            app,
            tool,
            params,
            level,
            token,
            started,
            error("NOT_WHITELISTED", "目标进程受系统保护，不可加入白名单"),
        );
    }
    if !launch {
        match native::elevation_required(binding.hwnd) {
            Err(os_error) => {
                return deny(
                    app,
                    tool,
                    params,
                    level,
                    token,
                    started,
                    error(
                        "ELEVATION_REQUIRED",
                        format!("目标进程提权级别不可检测（fail-closed 拒绝）: {os_error}"),
                    ),
                );
            }
            Ok(true) => {
                return deny(
                    app,
                    tool,
                    params,
                    level,
                    token,
                    started,
                    error(
                        "ELEVATION_REQUIRED",
                        format!(
                            "目标进程 {} 以管理员身份运行，请以管理员身份重启 daemon 后再操作",
                            binding.process_name
                        ),
                    ),
                );
            }
            Ok(false) => {}
        }
    }
    let mut norm_key = String::new();
    if tool == "key" {
        let raw = params.get("key").and_then(Value::as_str).unwrap_or("");
        norm_key = crate::operations::normalize_key(raw);
        let known_l2 = app.policy.l2_keys.contains(&norm_key);
        let known_l3 = app.policy.l3_keys.contains(&norm_key);
        let printable = norm_key.chars().count() == 1
            && norm_key.chars().all(|character| !character.is_control());
        if known_l2 {
            if app.policy.input_scenario_keys.contains(&norm_key) {
                let focused = crate::uia::focused_control_type()
                    .map(|kind| kind.strip_suffix("Control").unwrap_or(&kind).to_string());
                if focused
                    .as_ref()
                    .is_none_or(|kind| !app.policy.input_control_types.contains(kind))
                {
                    return deny(
                        app,
                        tool,
                        params,
                        level,
                        token,
                        started,
                        error(
                            "KEY_DENIED",
                            format!(
                                "场景受限键 {norm_key} 仅在输入场景放行；判定失败按非许可场景处理"
                            ),
                        ),
                    );
                }
            }
        } else if known_l3
            || norm_key
                .split('+')
                .any(|part| matches!(part, "alt" | "win"))
        {
            level = "L3";
        } else if !printable {
            let l2 = app
                .policy
                .l2_keys
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let l3 = app
                .policy
                .l3_keys
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            return deny(
                app,
                tool,
                params,
                level,
                token,
                started,
                error(
                    "KEY_UNKNOWN",
                    format!(
                        "按键未收录（fail-closed，本次未发送任何按键）: {norm_key}。当前可用 L2=[{l2}] L3=[{l3}]"
                    ),
                ),
            );
        }
    }
    let terminal_cap = (level == "L3").then(|| "L3".to_string());
    let base_cap = (level != "L3")
        .then(|| app.cap_of(&binding.process_name, binding.session_id.as_deref()))
        .flatten();
    if base_cap.is_none() && level != "L3" {
        if let Err(result) = app.human_approval(
            &binding.process_name,
            &binding.window_title,
            level,
            binding.session_id.as_deref(),
            cancelled,
        ) {
            return deny(app, tool, params, level, token, started, result);
        }
    }
    if let Some(cap) = base_cap.or(terminal_cap) {
        let rank = |value: &str| {
            ["L0", "L1", "L2", "L3"]
                .iter()
                .position(|item| *item == value)
                .unwrap_or(0)
        };
        if rank(level) > rank(&cap) {
            return deny(
                app,
                tool,
                params,
                level,
                token,
                started,
                error(
                    "POLICY_VIOLATION",
                    format!("操作级别 {level} 超出该进程白名单条目上限 {cap}"),
                ),
            );
        }
    }
    if level == "L3" {
        if let Err(result) = app.l3_approval(tool, &binding, &norm_key, cancelled) {
            return deny(app, tool, params, level, token, started, result);
        }
    }
    if app.estop.is_frozen() {
        return deny(
            app,
            tool,
            params,
            level,
            token,
            started,
            crate::estop::EstopMonitor::rejected(),
        );
    }
    let binding = if launch {
        binding
    } else {
        let Some(binding) = app.bindings.validate(Some(token)) else {
            return deny(
                app,
                tool,
                params,
                level,
                token,
                started,
                error("NO_BINDING", "批准等待期间目标绑定已失效"),
            );
        };
        binding
    };
    if cancelled.is_cancelled() {
        return deny(
            app,
            tool,
            params,
            level,
            token,
            started,
            error("CANCELLED", "Request cancelled"),
        );
    }
    let no_shot = matches!(
        tool,
        "mouse_down" | "mouse_up" | "browser_click" | "browser_type"
    );
    let rect = (!launch)
        .then(|| crate::binding::WindowProbe::rect_of(&native::RealWindowProbe, binding.hwnd));
    let evidence_rect = match (tool, rect) {
        ("click_element", Some(window)) => {
            uia::click_element_rect(app, params, binding.hwnd, cancelled)
                .ok()
                .map(|target| {
                    const MARGIN: i32 = 64;
                    Some([
                        window[0].max(target[0] - MARGIN),
                        window[1].max(target[1] - MARGIN),
                        window[2].min(target[2] + MARGIN),
                        window[3].min(target[3] + MARGIN),
                    ])
                })
                .unwrap_or(Some(window))
        }
        _ => rect,
    };
    let before = if no_shot {
        String::new()
    } else {
        match crate::screenshot::evidence(evidence_rect, &app.policy.audit_dir, tool, "before") {
            Ok(path) => path,
            Err(os_error) => {
                return deny(
                    app,
                    tool,
                    params,
                    level,
                    token,
                    started,
                    error(
                        "INTERNAL_ERROR",
                        format!("写前证据截图失败，操作未执行: {os_error}"),
                    ),
                );
            }
        }
    };
    let executing = tool_result(true, "", "执行中", Value::Null);
    if app
        .audit
        .record_session(
            tool,
            params,
            level,
            &executing,
            started,
            token,
            binding.session_id.as_deref(),
        )
        .is_err()
    {
        return error("AUDIT_FAILURE", "审计写盘失败，操作未执行");
    }
    let action = match tool {
        "click_element" => uia::click_element_data(app, params, binding.hwnd, cancelled),
        "type_element" => uia::type_element_data(app, params, binding.hwnd, cancelled),
        "browser_click" => crate::browser::click(app, params, cancelled),
        "browser_type" => crate::browser::type_text(app, params, cancelled),
        "scroll" if app.host_approval.is_some() && params.get("name").is_some() => {
            uia::scroll_element_data(app, params, binding.hwnd, cancelled)
        }
        _ => {
            crate::operations::execute(app, tool, params, (!launch).then_some(&binding), cancelled)
        }
    };
    let mut data = match action {
        Ok(data) => data,
        Err(result) => {
            let _ = app.audit.record_with_evidence(
                tool,
                params,
                level,
                &result,
                started,
                token,
                &before,
                "",
                binding.session_id.as_deref(),
            );
            return result;
        }
    };
    if app.estop.is_frozen() {
        let result = crate::estop::EstopMonitor::rejected();
        let _ = app.audit.record_with_evidence(
            tool,
            params,
            level,
            &result,
            started,
            token,
            &before,
            "",
            binding.session_id.as_deref(),
        );
        return result;
    }
    let after = if no_shot {
        String::new()
    } else {
        match crate::screenshot::evidence(evidence_rect, &app.policy.audit_dir, tool, "after") {
            Ok(path) => path,
            Err(os_error) => {
                let result = error(
                    "INTERNAL_ERROR",
                    format!("写后证据截图失败，动作已执行: {os_error}"),
                );
                let _ = app.audit.record_with_evidence(
                    tool,
                    params,
                    level,
                    &result,
                    started,
                    token,
                    &before,
                    "",
                    binding.session_id.as_deref(),
                );
                return result;
            }
        }
    };
    if data["confirmation"].is_null() {
        data["confirmation"] = json!({
            "status": "unconfirmed",
            "source": "after-shot auxiliary evidence",
            "business_time": chrono::Local::now().to_rfc3339(),
            "evidence_time": chrono::Local::now().to_rfc3339(),
        });
    }
    record_repeat_and_progress(app, tool, params, &before, &after);
    data["before_shot"] = json!(before);
    data["after_shot"] = json!(after);
    let result = tool_result(true, "", "ok", data);
    if app
        .audit
        .record_with_evidence(
            tool,
            params,
            level,
            &result,
            started,
            token,
            result["data"]["before_shot"].as_str().unwrap(),
            result["data"]["after_shot"].as_str().unwrap(),
            binding.session_id.as_deref(),
        )
        .is_err()
    {
        return error("AUDIT_FAILURE", "审计写盘失败（完成记录）");
    }
    result
}
