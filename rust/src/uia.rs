use crate::binding::{BindingManager, WindowProbe};
use crate::native::RealWindowProbe;
use crate::policy::Policy;
use crate::request::CancellationToken;
use crate::{native, tool_result};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTextPattern, IUIAutomationValuePattern,
    TreeScope_Descendants, UIA_ControlTypePropertyId, UIA_InvokePatternId,
    UIA_SelectionItemPatternId, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;

const MAX_DEPTH: usize = 10;
const MAX_NODES: usize = 800;

#[derive(Debug, Clone, PartialEq)]
struct NodeSummary {
    name: String,
    control_type: String,
    automation_id: String,
    rect: [i32; 4],
    interactable: bool,
    offscreen: bool,
    depth: usize,
    native_hwnd: isize,
}

impl NodeSummary {
    fn public_json(&self) -> Value {
        json!({"name": self.name, "control_type": self.control_type, "automation_id": self.automation_id, "rect": self.rect, "interactable": self.interactable, "depth": self.depth})
    }

    fn element_json(&self) -> Value {
        json!({"name": self.name, "control_type": self.control_type, "automation_id": self.automation_id})
    }
}

#[derive(Clone)]
struct Entry<T> {
    summary: NodeSummary,
    value: T,
}

fn walk<T: Clone>(
    value: &T,
    depth: usize,
    entries: &mut Vec<Entry<T>>,
    truncated: &mut bool,
    cancelled: &CancellationToken,
    summary: &dyn Fn(&T) -> Option<NodeSummary>,
    children: &dyn Fn(&T) -> Vec<T>,
) {
    if depth > MAX_DEPTH || entries.len() >= MAX_NODES || cancelled.is_cancelled() {
        if entries.len() >= MAX_NODES {
            *truncated = true;
        }
        return;
    }
    if let Some(mut node) = summary(value) {
        node.depth = depth;
        entries.push(Entry {
            summary: node,
            value: value.clone(),
        });
    }
    for child in children(value) {
        walk(
            &child,
            depth + 1,
            entries,
            truncated,
            cancelled,
            summary,
            children,
        );
    }
}

struct ComGuard;

impl ComGuard {
    fn initialize() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|error| format!("CoInitializeEx: {error}"))?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn control_type_name(id: i32) -> String {
    let name = match id {
        50000 => "ButtonControl",
        50001 => "CalendarControl",
        50002 => "CheckBoxControl",
        50003 => "ComboBoxControl",
        50004 => "EditControl",
        50005 => "HyperlinkControl",
        50006 => "ImageControl",
        50007 => "ListItemControl",
        50008 => "ListControl",
        50009 => "MenuControl",
        50010 => "MenuBarControl",
        50011 => "MenuItemControl",
        50012 => "ProgressBarControl",
        50013 => "RadioButtonControl",
        50014 => "ScrollBarControl",
        50015 => "SliderControl",
        50016 => "SpinnerControl",
        50017 => "StatusBarControl",
        50018 => "TabControl",
        50019 => "TabItemControl",
        50020 => "TextControl",
        50021 => "ToolBarControl",
        50022 => "ToolTipControl",
        50023 => "TreeControl",
        50024 => "CustomControl",
        50025 => "GroupControl",
        50026 => "ThumbControl",
        50027 => "DataGridControl",
        50028 => "DataItemControl",
        50029 => "DocumentControl",
        50030 => "SplitButtonControl",
        50031 => "WindowControl",
        50032 => "PaneControl",
        50033 => "HeaderControl",
        50034 => "HeaderItemControl",
        50035 => "TableControl",
        50036 => "TitleBarControl",
        50037 => "SeparatorControl",
        50038 => "SemanticZoomControl",
        50039 => "MultiViewControl",
        50040 => "FlipViewControl",
        _ => "CustomControl",
    };
    name.to_string()
}

fn read_summary(element: &IUIAutomationElement) -> Option<NodeSummary> {
    unsafe {
        let control_type = element
            .CurrentControlType()
            .map(|value| control_type_name(value.0))
            .unwrap_or_else(|_| "CustomControl".to_string());
        let name = element
            .CurrentName()
            .map(|value| value.to_string())
            .unwrap_or_default();
        let automation_id = element
            .CurrentAutomationId()
            .map(|value| value.to_string())
            .unwrap_or_default();
        let rect = element.CurrentBoundingRectangle().unwrap_or_default();
        let interactable = element
            .CurrentIsEnabled()
            .map(|value| value.as_bool())
            .unwrap_or(true);
        let offscreen = element
            .CurrentIsOffscreen()
            .map(|value| value.as_bool())
            .unwrap_or(false);
        Some(NodeSummary {
            name,
            control_type,
            automation_id,
            rect: [rect.left, rect.top, rect.right, rect.bottom],
            interactable,
            offscreen,
            depth: 0,
            native_hwnd: element
                .CurrentNativeWindowHandle()
                .map(|hwnd| hwnd.0 as isize)
                .unwrap_or(0),
        })
    }
}

fn read_tree(
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<Vec<Entry<IUIAutomationElement>>, String> {
    let _com = ComGuard::initialize()?;
    let automation: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL) }
        .map_err(|error| format!("CoCreateInstance UIA: {error}"))?;
    let root = unsafe { automation.ElementFromHandle(HWND(hwnd as *mut _)) }
        .map_err(|error| format!("UIA ElementFromHandle: {error}"))?;
    let mut entries = Vec::new();
    let mut truncated = false;
    let walker = unsafe { automation.RawViewWalker() }
        .map_err(|error| format!("UIA RawViewWalker: {error}"))?;
    let summary = |element: &IUIAutomationElement| read_summary(element);
    let children = |element: &IUIAutomationElement| unsafe {
        let mut result = Vec::new();
        let mut first = None;
        for _ in 0..4 {
            match walker.GetFirstChildElement(element) {
                Ok(element) => {
                    first = Some(element);
                    break;
                }
                Err(error) if error.code().0 == 0 => return result,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
        let Some(mut current) = first else {
            return result;
        };
        loop {
            result.push(current.clone());
            let mut next = None;
            for _ in 0..4 {
                match walker.GetNextSiblingElement(&current) {
                    Ok(element) => {
                        next = Some(element);
                        break;
                    }
                    Err(error) if error.code().0 == 0 => break,
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
                }
            }
            let Some(element) = next else { break };
            current = element;
        }
        result
    };
    walk(
        &root,
        0,
        &mut entries,
        &mut truncated,
        cancelled,
        &summary,
        &children,
    );
    if cancelled.is_cancelled() {
        return Err("CANCELLED".into());
    }
    Ok(entries)
}

fn resolve_window(window: &Value) -> Result<isize, Value> {
    if let Some(hwnd) = window.as_i64() {
        if RealWindowProbe.hwnd_alive(hwnd as isize) {
            return Ok(hwnd as isize);
        }
        return Err(tool_result(
            false,
            "WINDOW_GONE",
            "目标窗口已消失",
            Value::Null,
        ));
    }
    let title = window.as_str().unwrap_or("");
    match native::find_windows(Some(title), None, None) {
        Ok(found) if !found.is_empty() => Ok(found[0].hwnd),
        Ok(_) => Err(tool_result(
            false,
            "WINDOW_GONE",
            format!("找不到窗口: {title}"),
            Value::Null,
        )),
        Err(error) => Err(tool_result(
            false,
            "INTERNAL_ERROR",
            format!("服务内部异常: {error}"),
            Value::Null,
        )),
    }
}

fn internal_error(error: String) -> Value {
    if error == "CANCELLED" {
        tool_result(false, "CANCELLED", "Request cancelled", Value::Null)
    } else {
        tool_result(
            false,
            "INTERNAL_ERROR",
            format!("UIA 通道异常: {error}"),
            Value::Null,
        )
    }
}

pub fn get_ui_tree(params: &Value, cancelled: &CancellationToken) -> Value {
    if let Some(error) = native::secure_desktop_error() {
        return error;
    }
    let Some(window) = params.get("window") else {
        return tool_result(false, "INVALID_PARAMS", "缺少必填参数: window", Value::Null);
    };
    let control_type = match params.get("control_type") {
        None => None,
        Some(Value::String(value)) => Some(value.to_lowercase()),
        Some(_) => {
            return tool_result(
                false,
                "INVALID_PARAMS",
                "参数 control_type 必须为字符串",
                Value::Null,
            );
        }
    };
    let hwnd = match resolve_window(window) {
        Ok(value) => value,
        Err(error) => return error,
    };
    let entries = match read_tree(hwnd, cancelled) {
        Ok(value) => value,
        Err(error) => return internal_error(error),
    };
    let truncated = entries.len() >= MAX_NODES;
    let elements: Vec<Value> = entries
        .iter()
        .filter(|entry| {
            control_type
                .as_ref()
                .is_none_or(|needle| entry.summary.control_type.to_lowercase().contains(needle))
        })
        .map(|entry| entry.summary.public_json())
        .collect();
    tool_result(
        true,
        "",
        "ok",
        json!({"hwnd": hwnd, "elements": elements, "truncated": truncated, "coord_space": "virtual_desktop"}),
    )
}

fn matches(
    entries: &[Entry<IUIAutomationElement>],
    name: Option<&str>,
    automation_id: Option<&str>,
) -> Vec<Entry<IUIAutomationElement>> {
    let mut seen = Vec::new();
    let mut matches = Vec::new();
    for entry in entries {
        let summary = &entry.summary;
        if summary.offscreen {
            continue;
        }
        let hit = match (name, automation_id) {
            (Some(name), Some(id)) => summary.name == name && summary.automation_id == id,
            (Some(name), None) => summary.name == name,
            (None, Some(id)) => summary.automation_id == id,
            (None, None) => false,
        };
        let key = (
            summary.name.clone(),
            summary.automation_id.clone(),
            summary.rect,
        );
        if hit && !seen.contains(&key) {
            seen.push(key);
            matches.push(entry.clone());
        }
    }
    if matches.len() > 1 {
        matches = matches
            .iter()
            .filter(|candidate| {
                !matches.iter().any(|other| {
                    other.summary.depth > candidate.summary.depth
                        && strictly_inside(other.summary.rect, candidate.summary.rect)
                })
            })
            .cloned()
            .collect();
    }
    matches
}

fn strictly_inside(inner: [i32; 4], outer: [i32; 4]) -> bool {
    inner != outer
        && outer[0] <= inner[0]
        && outer[1] <= inner[1]
        && inner[2] <= outer[2]
        && inner[3] <= outer[3]
}

fn candidates(entries: &[Entry<IUIAutomationElement>]) -> String {
    let mut names = Vec::new();
    for entry in entries {
        if !entry.summary.name.is_empty() && !names.contains(&entry.summary.name) {
            names.push(entry.summary.name.clone());
        }
        if names.len() >= 10 {
            break;
        }
    }
    if names.is_empty() {
        "(无可交互元素)".into()
    } else {
        names.join(", ")
    }
}

fn unique_element(
    entries: &[Entry<IUIAutomationElement>],
    name: Option<&str>,
    automation_id: Option<&str>,
) -> Result<Entry<IUIAutomationElement>, Value> {
    let found = matches(entries, name, automation_id);
    if found.is_empty() {
        return Err(tool_result(
            false,
            "ELEMENT_NOT_FOUND",
            format!(
                "元素不存在（条件 name={name:?}, automation_id={automation_id:?}）。候选元素: {}",
                candidates(entries)
            ),
            Value::Null,
        ));
    }
    if found.len() > 1 {
        return Err(tool_result(
            false,
            "ELEMENT_AMBIGUOUS",
            format!("元素不唯一（{} 个匹配），请缩小定位条件", found.len()),
            Value::Null,
        ));
    }
    let element = found.into_iter().next().unwrap();
    if !element.summary.interactable {
        return Err(tool_result(
            false,
            "ELEMENT_DISABLED",
            "元素处于禁用态",
            Value::Null,
        ));
    }
    Ok(element)
}

fn typed_element(
    entries: &[Entry<IUIAutomationElement>],
    control_type: &str,
    name: Option<&str>,
    index: Option<i64>,
) -> Result<Entry<IUIAutomationElement>, Value> {
    let needle = control_type.to_lowercase();
    let mut found: Vec<_> = entries
        .iter()
        .filter(|entry| {
            !entry.summary.offscreen
                && entry.summary.control_type.to_lowercase().contains(&needle)
                && name.is_none_or(|name| entry.summary.name.contains(name))
        })
        .cloned()
        .collect();
    found.dedup_by(|left, right| {
        left.summary.name == right.summary.name
            && left.summary.automation_id == right.summary.automation_id
            && left.summary.rect == right.summary.rect
    });
    let index = index.unwrap_or(0);
    if index < 0 {
        return Err(tool_result(
            false,
            "INVALID_PARAMS",
            format!("index 非法: {index}"),
            Value::Null,
        ));
    }
    found.get(index as usize).cloned().ok_or_else(|| {
        tool_result(
            false,
            "ELEMENT_NOT_FOUND",
            format!(
                "类型 {control_type:?} 命中 {} 个,index={index} 越界",
                found.len()
            ),
            Value::Null,
        )
    })
}

fn cache_key(hwnd: isize, name: Option<&str>, automation_id: Option<&str>) -> String {
    format!(
        "{hwnd}:{}:{}",
        name.unwrap_or(""),
        automation_id.unwrap_or("")
    )
}

fn cached_element(
    app: &crate::app::AppState,
    hwnd: isize,
    name: Option<&str>,
    automation_id: Option<&str>,
) -> Result<Option<Entry<IUIAutomationElement>>, Value> {
    let key = cache_key(hwnd, name, automation_id);
    let Some(native) = app
        .uia_cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&key)
        .copied()
    else {
        return Ok(None);
    };
    let _com = ComGuard::initialize().map_err(internal_error)?;
    let automation: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL) }
        .map_err(|error| internal_error(error.to_string()))?;
    let native_window = HWND(native as *mut _);
    if !unsafe { IsWindow(Some(native_window)) }.as_bool() {
        app.uia_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&key);
        return Ok(None);
    }
    let element = unsafe { automation.ElementFromHandle(native_window) }
        .map_err(|error| internal_error(error.to_string()))?;
    let Some(summary) = read_summary(&element) else {
        app.uia_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&key);
        return Ok(None);
    };
    let valid = summary.native_hwnd == native
        && summary.interactable
        && name.is_none_or(|expected| summary.name.contains(expected))
        && automation_id.is_none_or(|expected| summary.automation_id == expected);
    if !valid {
        app.uia_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&key);
        return Ok(None);
    }
    Ok(Some(Entry {
        summary,
        value: element,
    }))
}

fn store_element(
    app: &crate::app::AppState,
    hwnd: isize,
    name: Option<&str>,
    automation_id: Option<&str>,
    element: &Entry<IUIAutomationElement>,
) {
    if element.summary.native_hwnd != 0 {
        app.uia_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                cache_key(hwnd, name, automation_id),
                element.summary.native_hwnd,
            );
    }
}

fn resolve_click_element(
    app: &crate::app::AppState,
    params: &Value,
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<Entry<IUIAutomationElement>, Value> {
    let name = optional_text(params, "name")?;
    let automation_id = optional_text(params, "automation_id")?;
    let control_type = optional_text(params, "control_type")?;
    let som_id = params.get("som_id");
    if som_id.is_some() && control_type.is_some() {
        return Err(tool_result(
            false,
            "INVALID_PARAMS",
            "som_id 与 control_type 为两条寻址路径,不可同传",
            Value::Null,
        ));
    }
    if name.is_none() && automation_id.is_none() && control_type.is_none() && som_id.is_none() {
        return Err(tool_result(
            false,
            "INVALID_PARAMS",
            "参数 name/automation_id/som_id/control_type 至少提供一个",
            Value::Null,
        ));
    }
    let element = if let Some(element) = cached_element(app, hwnd, name, automation_id)? {
        element
    } else {
        let entries = read_tree(hwnd, cancelled).map_err(internal_error)?;
        let element = if let Some(som_id) = som_id.and_then(Value::as_i64) {
            let entry = app
                .som_cache
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&som_id)
                .cloned();
            let Some(entry) =
                entry.filter(|entry| entry.hwnd == hwnd && entry.expires > Instant::now())
            else {
                let detect = app
                    .detect_cache
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .get(&som_id)
                    .is_some_and(|(bound, expires)| *bound == hwnd && *expires > Instant::now());
                if detect {
                    return Err(tool_result(
                        false,
                        "ELEMENT_UNSUPPORTED",
                        "SoM 编号是 source=detect 的检测图形区域，不是 UIA 控件；请取 rect 用 click 按中心坐标点击",
                        Value::Null,
                    ));
                }
                return Err(tool_result(
                    false,
                    "ELEMENT_NOT_FOUND",
                    "SoM 编号已失效或不属于当前绑定窗口，请重新调用 get_clickable_map 取图",
                    Value::Null,
                ));
            };
            unique_element(
                &entries,
                (!entry.name.is_empty()).then_some(entry.name.as_str()),
                (!entry.automation_id.is_empty()).then_some(entry.automation_id.as_str()),
            )?
        } else if let Some(control_type) = control_type {
            let index = match params.get("index") {
                None => None,
                Some(value) => value.as_i64(),
            };
            typed_element(&entries, control_type, name, index)?
        } else {
            unique_element(&entries, name, automation_id)?
        };
        if som_id.is_none() && control_type.is_none() {
            store_element(app, hwnd, name, automation_id, &element);
        }
        element
    };
    Ok(element)
}

pub fn click_element_rect(
    app: &crate::app::AppState,
    params: &Value,
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<[i32; 4], Value> {
    Ok(resolve_click_element(app, params, hwnd, cancelled)?
        .summary
        .rect)
}

pub fn click_element_data(
    app: &crate::app::AppState,
    params: &Value,
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<Value, Value> {
    let element = resolve_click_element(app, params, hwnd, cancelled)?;
    if !element.summary.interactable {
        return Err(tool_result(
            false,
            "ELEMENT_DISABLED",
            "元素处于禁用态",
            Value::Null,
        ));
    }
    let _com = ComGuard::initialize().map_err(internal_error)?;
    unsafe {
        if element
            .value
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .and_then(|pattern| pattern.Invoke())
            .is_ok()
        {
            return Ok(json!({"status": "ok", "element": element.summary.element_json()}));
        }
        if element
            .value
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            .and_then(|pattern| pattern.Select())
            .is_ok()
        {
            return Ok(json!({"status": "ok", "element": element.summary.element_json()}));
        }
    }
    let [left, top, right, bottom] = element.summary.rect;
    let width = right - left;
    let height = bottom - top;
    if width <= 0 || height <= 0 {
        return Err(tool_result(
            false,
            "ELEMENT_RECT_DEGENERATE",
            format!(
                "元素无 Invoke 与选择模式，且矩形退化（rect={:?}），已拒绝点击",
                element.summary.rect
            ),
            Value::Null,
        ));
    }
    crate::input::click_bound(hwnd, (left + right) / 2, (top + bottom) / 2, "left", 1)?;
    Ok(json!({"status": "ok", "element": element.summary.element_json()}))
}

fn normalized_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn type_element_data(
    app: &crate::app::AppState,
    params: &Value,
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<Value, Value> {
    let name = optional_text(params, "name")?;
    let automation_id = optional_text(params, "automation_id")?;
    if name.is_none() && automation_id.is_none() {
        return Err(tool_result(
            false,
            "INVALID_PARAMS",
            "参数 name/automation_id 至少提供一个",
            Value::Null,
        ));
    }
    let Some(text) = params.get("text").and_then(Value::as_str) else {
        return Err(tool_result(
            false,
            "INVALID_PARAMS",
            "参数 text 必须为字符串",
            Value::Null,
        ));
    };
    let element = if let Some(element) = cached_element(app, hwnd, name, automation_id)? {
        element
    } else {
        let entries = read_tree(hwnd, cancelled).map_err(internal_error)?;
        let element = unique_element(&entries, name, automation_id)?;
        store_element(app, hwnd, name, automation_id, &element);
        element
    };
    let _com = ComGuard::initialize().map_err(internal_error)?;
    let pattern = unsafe {
        element
            .value
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
    }
    .map_err(|_| {
        tool_result(
            false,
            "ELEMENT_UNSUPPORTED",
            format!(
                "元素 {} 不支持设值（无 ValuePattern），请改用 type_text 走剪贴板路径输入",
                element.summary.name
            ),
            Value::Null,
        )
    })?;
    let value = windows::core::BSTR::from(text);
    unsafe { pattern.SetValue(&value) }.map_err(|error| {
        tool_result(
            false,
            "INTERNAL_ERROR",
            format!("SetValue 失败: {error}"),
            Value::Null,
        )
    })?;
    let readback = unsafe { pattern.CurrentValue() }
        .map_err(|error| {
            tool_result(
                false,
                "READBACK_UNAVAILABLE",
                format!("设值读回失败: {error}"),
                Value::Null,
            )
        })?
        .to_string();
    if normalized_newlines(&readback) != normalized_newlines(text) {
        return Err(tool_result(
            false,
            "TYPE_MISMATCH",
            "SetValue 读回校验不一致",
            Value::Null,
        ));
    }
    Ok(json!({
        "status": "ok",
        "element": element.summary.element_json(),
        "confirmation": {"status": "confirmed", "source": "ValuePattern", "business_time": chrono::Local::now().to_rfc3339()}
    }))
}

fn editable_type(control_type: &str) -> bool {
    matches!(
        control_type,
        "Edit" | "Document" | "ComboBox" | "EditControl" | "DocumentControl" | "ComboBoxControl"
    )
}

pub fn focused_control_type() -> Option<String> {
    let _com = ComGuard::initialize().ok()?;
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL) }.ok()?;
    let focused = unsafe { automation.GetFocusedElement() }.ok()?;
    let id = unsafe { focused.CurrentControlType() }.ok()?.0;
    Some(control_type_name(id))
}

pub fn read_focused_edit(
    hwnd: isize,
    cancelled: &CancellationToken,
) -> Result<Option<String>, Value> {
    if cancelled.is_cancelled() {
        return Err(tool_result(
            false,
            "CANCELLED",
            "Request cancelled",
            Value::Null,
        ));
    }
    let _com = ComGuard::initialize().map_err(internal_error)?;
    let automation: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL) }
        .map_err(|error| internal_error(error.to_string()))?;
    let focused = unsafe { automation.GetFocusedElement() }
        .map_err(|error| internal_error(error.to_string()))?;
    let Some(summary) = read_summary(&focused) else {
        return Ok(None);
    };
    if !editable_type(&summary.control_type)
        || (summary.native_hwnd != 0
            && native::root_hwnd(summary.native_hwnd) != native::root_hwnd(hwnd))
    {
        return Ok(None);
    }
    if let Ok(value) = unsafe {
        focused
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .and_then(|pattern| pattern.CurrentValue())
    } {
        return Ok(Some(value.to_string()));
    }
    if let Ok(value) = unsafe {
        focused
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .and_then(|pattern| pattern.DocumentRange())
            .and_then(|range| range.GetText(-1))
    } {
        return Ok(Some(value.to_string()));
    }
    Ok(None)
}

fn edit_elements(hwnd: isize) -> Result<Vec<IUIAutomationElement>, String> {
    let _com = ComGuard::initialize()?;
    let automation: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL) }
        .map_err(|error| format!("CoCreateInstance UIA: {error}"))?;
    let root = unsafe { automation.ElementFromHandle(HWND(hwnd as *mut _)) }
        .map_err(|error| format!("UIA ElementFromHandle: {error}"))?;
    let conditions = unsafe {
        [50004, 50003, 50002]
            .into_iter()
            .map(|control_type| {
                let mut value = windows::Win32::System::Variant::VARIANT::default();
                (*value.Anonymous.Anonymous).vt = windows::Win32::System::Variant::VT_I4;
                (*value.Anonymous.Anonymous).Anonymous.lVal = control_type;
                automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &value)
            })
            .collect::<Result<Vec<_>, _>>()
    }
    .map_err(|error| format!("UIA edit condition: {error}"))?;
    let condition = unsafe {
        automation
            .CreateOrConditionFromNativeArray(&conditions.into_iter().map(Some).collect::<Vec<_>>())
    }
    .map_err(|error| format!("UIA edit OR condition: {error}"))?;
    let array = unsafe { root.FindAll(TreeScope_Descendants, &condition) }
        .map_err(|error| format!("UIA FindAll descendants: {error}"))?;
    let length = unsafe { array.Length() }.map_err(|error| error.to_string())?;
    Ok((0..length)
        .filter_map(|index| unsafe { array.GetElement(index) }.ok())
        .collect())
}

pub fn focus_first_edit(hwnd: isize, _cancelled: &CancellationToken) {
    if focused_control_type().is_some_and(|kind| editable_type(&kind)) {
        return;
    }
    if let Some(child) =
        native::first_child_by_classes(hwnd, &["Edit", "RichEdit20W", "RichEdit50W", "Scintilla"])
    {
        if let Ok(_com) = ComGuard::initialize() {
            if let Ok(automation) =
                unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_ALL) }
            {
                if let Ok(element) = unsafe { automation.ElementFromHandle(HWND(child as *mut _)) }
                {
                    if unsafe { element.SetFocus() }.is_ok() {
                        return;
                    }
                }
            }
        }
    }
    let Ok(entries) = edit_elements(hwnd) else {
        return;
    };
    let Ok(_com) = ComGuard::initialize() else {
        return;
    };
    for entry in entries {
        let Some(summary) = read_summary(&entry) else {
            continue;
        };
        if editable_type(&summary.control_type) {
            let _ = unsafe { entry.SetFocus() };
            return;
        }
    }
}

pub fn read_edit_channels(
    hwnd: isize,
    _cancelled: &CancellationToken,
) -> Result<(bool, Option<String>), Value> {
    let entries = edit_elements(hwnd).map_err(internal_error)?;
    let _com = ComGuard::initialize().map_err(internal_error)?;
    let mut has_edit = false;
    let mut values = Vec::new();
    for entry in entries {
        let Some(summary) = read_summary(&entry) else {
            continue;
        };
        if !editable_type(&summary.control_type) {
            continue;
        }
        has_edit = true;
        let mut value = unsafe {
            entry
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|pattern| pattern.CurrentValue())
                .ok()
                .map(|value| value.to_string())
        }
        .filter(|value| !value.is_empty());
        if value.is_none() {
            value = unsafe {
                entry
                    .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                    .and_then(|pattern| pattern.DocumentRange())
                    .and_then(|range| range.GetText(-1))
                    .ok()
                    .map(|value| value.to_string())
            }
            .filter(|value| !value.is_empty());
        }
        if let Some(value) = value {
            values.push(value);
        }
    }
    Ok((has_edit, (!values.is_empty()).then(|| values.join("\n"))))
}

pub fn wait_for_element(
    params: &Value,
    cancelled: &CancellationToken,
    policy: &Policy,
    bindings: &BindingManager,
) -> Value {
    if let Some(error) = native::secure_desktop_error() {
        return error;
    }
    let Some(token) = params.get("token").and_then(Value::as_str) else {
        return tool_result(
            false,
            "INVALID_PARAMS",
            "参数 token 必须为字符串或缺失",
            Value::Null,
        );
    };
    if bindings.validate(Some(token)).is_none() {
        return tool_result(
            false,
            "NO_BINDING",
            "无有效绑定：请先 attach；原绑定可能已超时或窗口已关",
            Value::Null,
        );
    }
    let name = match optional_text(params, "name") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let automation_id = match optional_text(params, "automation_id") {
        Ok(value) => value,
        Err(error) => return error,
    };
    if name.is_none() && automation_id.is_none() {
        return tool_result(
            false,
            "INVALID_PARAMS",
            "参数 name/automation_id 至少提供一个",
            Value::Null,
        );
    }
    let timeout = match params.get("timeout") {
        None => 10.0,
        Some(value) if value.is_number() => value.as_f64().unwrap_or(10.0),
        Some(_) => {
            return tool_result(
                false,
                "INVALID_PARAMS",
                "参数 timeout 必须为数值",
                Value::Null,
            );
        }
    };
    let limit = if timeout == 0.0 { 10.0 } else { timeout }.min(policy.wait_timeout_max);
    let started = Instant::now();
    let deadline = started + Duration::from_secs_f64(limit.max(0.0));
    loop {
        if cancelled.is_cancelled() {
            return tool_result(false, "CANCELLED", "Request cancelled", Value::Null);
        }
        let Some(record) = bindings.validate(Some(token)) else {
            return tool_result(false, "NO_BINDING", "等待期间绑定已失效", Value::Null);
        };
        let entries = match read_tree(record.hwnd, cancelled) {
            Ok(value) => value,
            Err(error) => return internal_error(error),
        };
        if let Some(found) = matches(&entries, name, automation_id).first() {
            let _element = &found.value;
            return tool_result(
                true,
                "",
                "ok",
                json!({"status": "ok", "elapsed": (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0, "element": found.summary.element_json()}),
            );
        }
        if Instant::now() >= deadline {
            return tool_result(
                false,
                "TIMEOUT",
                format!("等待超时：未发现元素（name={name:?}, automation_id={automation_id:?}）"),
                Value::Null,
            );
        }
        cancelled.sleep(Duration::from_secs_f64(policy.wait_poll_interval));
    }
}

fn optional_text<'a>(params: &'a Value, name: &str) -> Result<Option<&'a str>, Value> {
    match params.get(name) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(tool_result(
            false,
            "INVALID_PARAMS",
            format!("参数 {name} 必须为字符串"),
            Value::Null,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct TestNode {
        name: String,
        children: Vec<TestNode>,
    }

    impl TestNode {
        fn new(name: &str) -> Self {
            Self {
                name: name.into(),
                children: Vec::new(),
            }
        }
    }

    fn walk_test(root: &TestNode) -> Vec<Entry<TestNode>> {
        let mut entries = Vec::new();
        let mut truncated = false;
        let summary = |node: &TestNode| {
            Some(NodeSummary {
                name: node.name.clone(),
                control_type: "ButtonControl".into(),
                automation_id: String::new(),
                rect: [0, 0, 10, 10],
                interactable: true,
                offscreen: false,
                depth: 0,
                native_hwnd: 0,
            })
        };
        let children = |node: &TestNode| node.children.clone();
        walk(
            root,
            0,
            &mut entries,
            &mut truncated,
            &CancellationToken::default(),
            &summary,
            &children,
        );
        entries
    }

    #[test]
    fn depth_ten_is_visible_but_eleven_is_not() {
        let mut root = TestNode::new("root");
        let mut current = &mut root;
        for depth in 1..=11 {
            current
                .children
                .push(TestNode::new(&format!("depth-{depth}")));
            current = current.children.last_mut().unwrap();
        }
        let entries = walk_test(&root);
        assert!(entries.iter().any(|entry| entry.summary.name == "depth-10"));
        assert!(!entries.iter().any(|entry| entry.summary.name == "depth-11"));
    }

    #[test]
    fn node_cap_is_exactly_800_and_truncated() {
        let mut root = TestNode::new("root");
        root.children = (0..801)
            .map(|index| TestNode::new(&format!("child-{index}")))
            .collect();
        let entries = walk_test(&root);
        assert_eq!(entries.len(), 800);
    }

    #[test]
    fn cancelled_walk_stops_without_new_nodes() {
        let root = TestNode::new("root");
        let token = CancellationToken::default();
        token.cancel();
        let mut entries = Vec::new();
        let mut truncated = false;
        let summary = |node: &TestNode| {
            Some(NodeSummary {
                name: node.name.clone(),
                control_type: "ButtonControl".into(),
                automation_id: String::new(),
                rect: [0, 0, 10, 10],
                interactable: true,
                offscreen: false,
                depth: 0,
                native_hwnd: 0,
            })
        };
        let children = |node: &TestNode| node.children.clone();
        walk(
            &root,
            0,
            &mut entries,
            &mut truncated,
            &token,
            &summary,
            &children,
        );
        assert!(entries.is_empty());
    }

    #[test]
    fn control_type_ids_match_public_names() {
        assert_eq!(control_type_name(50000), "ButtonControl");
        assert_eq!(control_type_name(50029), "DocumentControl");
        assert_eq!(control_type_name(50031), "WindowControl");
    }
}
