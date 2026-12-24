use crate::app::AppState;
use crate::binding::{BindingRecord, WindowProbe};
use crate::native::RealWindowProbe;
use crate::request::CancellationToken;
use crate::{clipboard, input, tool_result};
use serde_json::{Value, json};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, mouse_event,
};
use windows::Win32::UI::WindowsAndMessaging::{MoveWindow, SW_RESTORE, SetCursorPos, ShowWindow};

fn error(code: &str, message: impl Into<String>) -> Value {
    tool_result(false, code, message, Value::Null)
}

fn integer(params: &Value, name: &str) -> Result<i32, Value> {
    params
        .get(name)
        .and_then(Value::as_i64)
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| error("INVALID_PARAMS", format!("参数 {name} 必须为整数")))
}

fn text<'a>(params: &'a Value, name: &str) -> Result<&'a str, Value> {
    params
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| error("INVALID_PARAMS", format!("参数 {name} 必须为字符串")))
}

fn point(value: Option<&Value>, name: &str) -> Result<[i32; 2], Value> {
    let values = value
        .and_then(Value::as_array)
        .ok_or_else(|| error("INVALID_PARAMS", format!("参数 {name} 必须为 [x,y]")))?;
    if values.len() != 2 || values.iter().any(|value| value.as_i64().is_none()) {
        return Err(error("INVALID_PARAMS", format!("参数 {name} 必须为 [x,y]")));
    }
    Ok([
        values[0].as_i64().unwrap() as i32,
        values[1].as_i64().unwrap() as i32,
    ])
}

pub fn move_mouse(params: &Value) -> Value {
    match (integer(params, "x"), integer(params, "y")) {
        (Ok(x), Ok(y)) => match unsafe { SetCursorPos(x, y) } {
            Ok(()) => tool_result(true, "", "ok", json!({"status": "ok"})),
            Err(os_error) => error("INTERNAL_ERROR", format!("SetCursorPos: {os_error}")),
        },
        (Err(error), _) | (_, Err(error)) => error,
    }
}

pub fn normalize_key(raw: &str) -> String {
    let tokens: Vec<String> = raw
        .split('+')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut modifiers = ["ctrl", "alt", "shift", "win"]
        .iter()
        .filter(|modifier| tokens.iter().any(|token| token == *modifier))
        .map(|modifier| modifier.to_string())
        .collect::<Vec<_>>();
    let bases: Vec<&str> = tokens
        .iter()
        .map(String::as_str)
        .filter(|token| !["ctrl", "alt", "shift", "win"].contains(token))
        .collect();
    if let Some(base) = bases.last() {
        let alias = match *base {
            "return" => "enter",
            "esc" => "escape",
            other => other,
        };
        modifiers.push(alias.to_string());
    }
    modifiers.join("+")
}

fn virtual_key(key: &str) -> Option<u8> {
    let value = match key {
        "ctrl" => 17,
        "alt" => 18,
        "shift" => 16,
        "win" => 91,
        "enter" => 13,
        "tab" => 9,
        "space" => 32,
        "backspace" => 8,
        "home" => 36,
        "end" => 35,
        "pageup" => 33,
        "pagedown" => 34,
        "up" => 38,
        "down" => 40,
        "left" => 37,
        "right" => 39,
        "escape" => 27,
        "delete" => 46,
        "insert" => 45,
        value if value.len() == 1 && value.is_ascii() => value.as_bytes()[0].to_ascii_uppercase(),
        value if value.starts_with('f') => {
            let number = value[1..].parse::<u8>().ok()?;
            if !(1..=24).contains(&number) {
                return None;
            }
            return Some(111 + number - 1);
        }
        _ => return None,
    };
    Some(value)
}

pub fn send_key(app: &AppState, raw: &str, hwnd: isize) -> Result<Value, Value> {
    let normalized = normalize_key(raw);
    let parts: Vec<&str> = normalized.split('+').collect();
    let mut keys = Vec::new();
    for part in &parts {
        let Some(key) = virtual_key(part) else {
            return Err(error("KEY_UNKNOWN", format!("按键未收录: {part}")));
        };
        keys.push(key);
    }
    if keys.is_empty() || !input::activate(hwnd) {
        return Err(error("WINDOW_GONE", "窗口无法前置，输入中止（防误射）"));
    }
    for (index, key) in keys.iter().enumerate() {
        let extended = input::is_extended_key(*key);
        app.pressed.press(&format!("vk:{key}"));
        if let Err(result) = input::send_key(*key, true, extended) {
            app.pressed.release(&format!("vk:{key}"));
            for pressed in keys[..index].iter().rev() {
                let _ = input::release_key_tracked(
                    &app.pressed,
                    *pressed,
                    input::is_extended_key(*pressed),
                );
            }
            return Err(result);
        }
    }
    let mut release_error = None;
    for key in keys.iter().rev() {
        if let Err(result) =
            input::release_key_tracked(&app.pressed, *key, input::is_extended_key(*key))
        {
            if release_error.is_none() {
                release_error = Some(result);
            }
        }
    }
    if let Some(result) = release_error {
        return Err(result);
    }
    Ok(json!({"status": "ok", "key": normalized}))
}

fn scroll(params: &Value, hwnd: isize) -> Result<Value, Value> {
    let direction = text(params, "direction")?;
    let amount = integer(params, "amount")?;
    if !["up", "down", "left", "right"].contains(&direction) {
        return Err(error(
            "INVALID_PARAMS",
            format!("direction 非法: {direction}"),
        ));
    }
    if !input::activate(hwnd) {
        return Err(error("WINDOW_GONE", "窗口无法前置，输入中止（防误射）"));
    }
    let [left, top, right, bottom] = RealWindowProbe.rect_of(hwnd);
    unsafe { SetCursorPos((left + right) / 2, (top + bottom) / 2) }
        .map_err(|os_error| error("INTERNAL_ERROR", format!("SetCursorPos: {os_error}")))?;
    let horizontal = matches!(direction, "left" | "right");
    let positive = matches!(direction, "up" | "right");
    let delta = amount.saturating_mul(120) * if positive { 1 } else { -1 };
    unsafe {
        mouse_event(
            if horizontal {
                MOUSEEVENTF_HWHEEL
            } else {
                MOUSEEVENTF_WHEEL
            },
            0,
            0,
            delta,
            0,
        )
    };
    Ok(json!({"status": "ok"}))
}

fn set_rect(params: &Value, hwnd: isize) -> Result<Value, Value> {
    let values = params
        .get("rect")
        .and_then(Value::as_array)
        .ok_or_else(|| error("INVALID_PARAMS", "参数 rect 必须为 [l,t,r,b]"))?;
    if values.len() != 4 || values.iter().any(|value| value.as_i64().is_none()) {
        return Err(error("INVALID_PARAMS", "参数 rect 必须为 [l,t,r,b]"));
    }
    let [left, top, right, bottom] = [
        values[0].as_i64().unwrap() as i32,
        values[1].as_i64().unwrap() as i32,
        values[2].as_i64().unwrap() as i32,
        values[3].as_i64().unwrap() as i32,
    ];
    if right <= left || bottom <= top {
        return Err(error(
            "INVALID_PARAMS",
            format!("窗口矩形非法（须 r>l 且 b>t）: {values:?}"),
        ));
    }
    unsafe {
        let _ = ShowWindow(HWND(hwnd as *mut _), SW_RESTORE);
        MoveWindow(
            HWND(hwnd as *mut _),
            left,
            top,
            right - left,
            bottom - top,
            true,
        )
        .map_err(|_| error("WINDOW_GONE", "MoveWindow 失败（目标窗口已消失）"))?;
    }
    Ok(json!({"status": "ok", "rect": RealWindowProbe.rect_of(hwnd)}))
}

fn check_display_point(x: i32, y: i32) -> Result<(), Value> {
    let monitors =
        crate::screenshot::monitors().map_err(|os_error| error("INTERNAL_ERROR", os_error))?;
    if monitors.iter().any(|monitor| {
        let [left, top, right, bottom] = monitor.rect;
        left <= x && x <= right && top <= y && y <= bottom
    }) {
        Ok(())
    } else {
        Err(error(
            "OUT_OF_BOUNDS",
            format!("终点 ({x},{y}) 不在任何显示器矩形内"),
        ))
    }
}

fn drag(
    app: &AppState,
    params: &Value,
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<Value, Value> {
    let start = point(params.get("start"), "start")?;
    let end = point(params.get("end"), "end")?;
    let button = params
        .get("button")
        .and_then(Value::as_str)
        .unwrap_or("left");
    let via = params.get("via").and_then(Value::as_array);
    if via.is_some_and(|points| points.len() > 32) {
        return Err(error(
            "INVALID_PARAMS",
            "via 途经点超限（>32，fail-closed）",
        ));
    }
    let mut anchors = vec![start];
    if let Some(points) = via {
        for value in points {
            anchors.push(point(Some(value), "via")?);
        }
    }
    anchors.push(end);
    input::check_point(hwnd, start[0], start[1])?;
    for anchor in &anchors[1..] {
        check_display_point(anchor[0], anchor[1])?;
    }
    if !input::activate(hwnd) {
        return Err(error("WINDOW_GONE", "窗口无法前置，输入中止（防误射）"));
    }
    input::check_occlusion(hwnd, start[0], start[1])?;
    let total: f64 = anchors
        .windows(2)
        .map(|pair| {
            let dx = (pair[1][0] - pair[0][0]) as f64;
            let dy = (pair[1][1] - pair[0][1]) as f64;
            (dx * dx + dy * dy).sqrt()
        })
        .sum();
    let steps = ((total / 25.0).round() as usize).clamp(2, 48);
    let duration = params.get("duration_ms").and_then(Value::as_i64);
    unsafe { SetCursorPos(start[0], start[1]) }
        .map_err(|os_error| error("INTERNAL_ERROR", format!("SetCursorPos: {os_error}")))?;
    app.pressed.press(button);
    input::physical_button(button, true)?;
    thread::sleep(Duration::from_millis(150));
    let mut outcome = Ok(());
    'segments: for pair in anchors.windows(2) {
        let dx = (pair[1][0] - pair[0][0]) as f64;
        let dy = (pair[1][1] - pair[0][1]) as f64;
        let length = (dx * dx + dy * dy).sqrt();
        let count = if total == 0.0 {
            1
        } else {
            ((steps as f64 * length / total).round() as usize).max(1)
        };
        for index in 1..=count {
            if cancelled.is_cancelled() {
                outcome = Err(error("CANCELLED", "Request cancelled"));
                break 'segments;
            }
            let ratio = index as f64 / count as f64;
            let x = pair[0][0] as f64 + dx * ratio;
            let y = pair[0][1] as f64 + dy * ratio;
            if unsafe { SetCursorPos(x.round() as i32, y.round() as i32) }.is_err() {
                outcome = Err(error("INTERNAL_ERROR", "拖拽移动失败"));
                break 'segments;
            }
            let delay = duration.map_or(20, |total_ms| total_ms.max(0) as u64 / steps as u64);
            cancelled.sleep(Duration::from_millis(delay));
        }
    }
    let _ = input::release_tracked(&app.pressed, button);
    outcome?;
    Ok(json!({"status": "ok"}))
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn selection_readback(app: &AppState, hwnd: isize) -> Option<String> {
    const SENTINEL: &str = "__DESKPILOT_SELECTION_SENTINEL__";
    clipboard::set_text(SENTINEL).ok()?;
    send_key(app, "ctrl+a", hwnd).ok()?;
    send_key(app, "ctrl+c", hwnd).ok()?;
    thread::sleep(Duration::from_millis(200));
    let text = clipboard::get_text().ok()?;
    (!text.is_empty() && text != SENTINEL).then_some(text)
}

fn readback(
    app: &AppState,
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<Option<String>, Value> {
    if let Some(value) = crate::uia::read_focused_edit(hwnd, cancelled)? {
        return Ok(Some(value));
    }
    Ok(selection_readback(app, hwnd))
}

fn type_text(
    app: &AppState,
    text: &str,
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<Value, Value> {
    if !input::activate(hwnd) {
        return Err(error("WINDOW_GONE", "窗口无法前置，输入中止（防误射）"));
    }
    crate::uia::focus_first_edit(hwnd, cancelled);
    let old_clipboard = clipboard::get_text().ok();
    let action = (|| {
        for attempt in 0..2 {
            clipboard::set_text(text).map_err(|os_error| error("INTERNAL_ERROR", os_error))?;
            if !input::activate(hwnd) {
                return Err(error("WINDOW_GONE", "窗口无法前置，输入中止（防误射）"));
            }
            send_key(app, "ctrl+v", hwnd)?;
            let polls = (text.chars().count().div_ceil(8192)).clamp(3, 20);
            let delays = [0, 50, 100, 200, 300, 500];
            for poll in 0..polls {
                let delay = delays[poll.min(delays.len() - 1)];
                if delay > 0 {
                    cancelled.sleep(Duration::from_millis(delay));
                }
                if cancelled.is_cancelled() {
                    return Err(error("CANCELLED", "Request cancelled"));
                }
                let current = readback(app, hwnd, cancelled)?;
                let Some(current) = current else {
                    return Err(error(
                        "READBACK_UNAVAILABLE",
                        "目标无可读回通道，落地内容未经校验（fail-closed 不放行）；请用 screenshot 自核落地结果",
                    ));
                };
                if normalize_newlines(&current).contains(&normalize_newlines(text)) {
                    return Ok(json!({
                        "status": "ok",
                        "mode": "clipboard",
                        "note": "读回校验一致",
                        "confirmation": {
                            "status": "confirmed",
                            "source": "ValuePattern/TextPattern",
                            "business_time": chrono::Local::now().to_rfc3339()
                        }
                    }));
                }
            }
            if attempt == 1 {
                return Err(error("TYPE_MISMATCH", "粘贴读回校验不一致且重试耗尽"));
            }
        }
        unreachable!()
    })();
    if let Some(old) = old_clipboard {
        let _ = clipboard::set_text(&old);
    }
    action
}

fn click_text(params: &Value, hwnd: isize, cancelled: &CancellationToken) -> Result<Value, Value> {
    let wanted = text(params, "text")?;
    let match_mode = params
        .get("match")
        .and_then(Value::as_str)
        .unwrap_or("contains");
    if !["contains", "exact"].contains(&match_mode) {
        return Err(error("INVALID_PARAMS", format!("match 非法: {match_mode}")));
    }
    if !input::activate(hwnd) {
        return Err(error("WINDOW_GONE", "窗口无法前置，输入中止（防误射）"));
    }
    let [left, top, right, bottom] = RealWindowProbe.rect_of(hwnd);
    let image = crate::screenshot::capture(crate::screenshot::Region {
        left,
        top,
        width: right - left,
        height: bottom - top,
    })
    .map_err(|os_error| error("INTERNAL_ERROR", os_error))?;
    let items = crate::ocr::recognize_items(&image, cancelled).map_err(|os_error| {
        if os_error == "CANCELLED" {
            error("CANCELLED", "Request cancelled")
        } else {
            error("INTERNAL_ERROR", os_error)
        }
    })?;
    let needle = wanted.to_lowercase();
    let matched: Vec<_> = items
        .iter()
        .filter(|item| {
            let candidate = item["text"].as_str().unwrap_or("").to_lowercase();
            if match_mode == "exact" {
                candidate == needle
            } else {
                candidate.contains(&needle)
            }
        })
        .collect();
    if matched.is_empty() {
        let visible = items
            .iter()
            .filter_map(|item| item["text"].as_str())
            .take(10)
            .collect::<Vec<_>>()
            .join(" / ");
        return Err(error(
            "OCR_TEXT_NOT_FOUND",
            format!("未找到文字: {wanted}。OCR 可见: {visible}"),
        ));
    }
    let index = params.get("index").and_then(Value::as_i64);
    if matched.len() > 1 && index.is_none() {
        return Err(error(
            "OCR_AMBIGUOUS",
            format!("文字命中 {} 处,请用 index 指定", matched.len()),
        ));
    }
    let selected = matched[index.unwrap_or(0).max(0) as usize];
    let position = selected["position"]
        .as_array()
        .ok_or_else(|| error("INTERNAL_ERROR", "OCR 命中框缺失"))?;
    let x1 = left + position[0].as_i64().unwrap() as i32;
    let y1 = top + position[1].as_i64().unwrap() as i32;
    let x2 = left + position[2].as_i64().unwrap() as i32;
    let y2 = top + position[3].as_i64().unwrap() as i32;
    let mut x = (x1 + x2) / 2;
    let mut y = (y1 + y2) / 2;
    if let Some(offset) = params.get("offset").and_then(Value::as_str) {
        let distance = params.get("distance").and_then(Value::as_i64).unwrap_or(28);
        if distance < 1 {
            return Err(error("INVALID_PARAMS", "distance 非法(≥1)"));
        }
        match offset {
            "left" => x = x1 - distance as i32,
            "right" => x = x2 + distance as i32,
            "above" => y = y1 - distance as i32,
            "below" => y = y2 + distance as i32,
            _ => return Err(error("INVALID_PARAMS", format!("offset 非法: {offset}"))),
        }
    }
    let button = params
        .get("button")
        .and_then(Value::as_str)
        .unwrap_or("left");
    let clicks = params.get("clicks").and_then(Value::as_i64).unwrap_or(1);
    if !(1..=3).contains(&clicks) {
        return Err(error("INVALID_PARAMS", "clicks 非法(1/2/3)"));
    }
    input::check_point(hwnd, x, y)?;
    input::check_occlusion(hwnd, x, y)?;
    input::click_point(x, y, button, clicks as u8)?;
    Ok(json!({"status": "ok", "target": [x, y], "matched": selected["text"]}))
}

pub fn execute(
    app: &AppState,
    tool: &str,
    params: &Value,
    binding: Option<&BindingRecord>,
    cancelled: &CancellationToken,
) -> Result<Value, Value> {
    let hwnd = binding.map_or(0, |binding| binding.hwnd);
    match tool {
        "click" => {
            let button = params
                .get("button")
                .and_then(Value::as_str)
                .unwrap_or("left");
            let clicks = params.get("clicks").and_then(Value::as_i64).unwrap_or(1);
            if !(1..=3).contains(&clicks) {
                return Err(error("INVALID_PARAMS", "clicks 非法(1/2/3)"));
            }
            input::click_bound(
                hwnd,
                integer(params, "x")?,
                integer(params, "y")?,
                button,
                clicks as u8,
            )?;
            Ok(json!({"status": "ok"}))
        }
        "mouse_down" => {
            let button = text(params, "button")?;
            app.pressed.press(button);
            input::physical_button(button, true)?;
            Ok(json!({"status": "ok", "button": button, "pressed": app.pressed.snapshot()}))
        }
        "mouse_up" => {
            let button = text(params, "button")?;
            let released = input::release_tracked(&app.pressed, button);
            Ok(json!({"status": "ok", "button": button, "released": released}))
        }
        "hold" => {
            let duration = integer(params, "duration_ms")?;
            if !(1..=30000).contains(&duration) {
                return Err(error(
                    "INVALID_PARAMS",
                    format!("duration_ms 越界(1~30000): {duration}"),
                ));
            }
            let button = params
                .get("button")
                .and_then(Value::as_str)
                .unwrap_or("left");
            app.pressed.press(button);
            input::physical_button(button, true)?;
            let started = std::time::Instant::now();
            while started.elapsed() < Duration::from_millis(duration as u64)
                && !cancelled.is_cancelled()
            {
                cancelled.sleep(Duration::from_millis(25));
            }
            let _ = input::release_tracked(&app.pressed, button);
            if cancelled.is_cancelled() {
                return Err(error("CANCELLED", "Request cancelled"));
            }
            Ok(json!({"status": "ok", "button": button, "held_ms": duration}))
        }
        "scroll" => scroll(params, hwnd),
        "activate_window" => {
            if input::activate(hwnd) {
                Ok(json!({"status": "ok"}))
            } else {
                Err(error("WINDOW_GONE", "窗口无法前置（可能已消失）"))
            }
        }
        "set_window_rect" => set_rect(params, hwnd),
        "key" => send_key(app, text(params, "key")?, hwnd),
        "set_clipboard" => {
            clipboard::set_text(text(params, "text")?)
                .map_err(|os_error| error("INTERNAL_ERROR", os_error))?;
            Ok(json!({"status": "ok"}))
        }
        "type_text" => type_text(app, text(params, "text")?, hwnd, cancelled),
        "click_text" => click_text(params, hwnd, cancelled),
        "drag" => drag(app, params, hwnd, cancelled),
        "launch_app" => {
            let executable = text(params, "app")?;
            let process = std::process::Command::new(executable)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|os_error| error("INTERNAL_ERROR", format!("启动失败: {os_error}")))?;
            Ok(json!({"status": "ok", "pid": process.id()}))
        }
        _ => Err(error("INTERNAL_ERROR", format!("工具 {tool} 未接线"))),
    }
}
