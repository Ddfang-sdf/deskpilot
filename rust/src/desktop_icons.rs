use crate::request::CancellationToken;
use crate::tool_result;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, w};

fn error(message: impl Into<String>) -> Value {
    tool_result(false, "INTERNAL_ERROR", message, Value::Null)
}

fn find_listview(parent: HWND) -> HWND {
    unsafe {
        if parent.0.is_null() {
            return HWND::default();
        }
        let view =
            FindWindowExW(Some(parent), None, w!("SHELLDLL_DefView"), None).unwrap_or_default();
        if view.0.is_null() {
            return HWND::default();
        }
        FindWindowExW(Some(view), None, w!("SysListView32"), None).unwrap_or_default()
    }
}

unsafe extern "system" fn enum_callback(hwnd: HWND, data: LPARAM) -> BOOL {
    let result = unsafe { &mut *(data.0 as *mut isize) };
    let listview = find_listview(hwnd);
    if !listview.0.is_null() {
        *result = listview.0 as isize;
        return false.into();
    }
    true.into()
}

fn locate() -> Result<isize, Value> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).unwrap_or_default();
        let listview = find_listview(progman);
        if !listview.0.is_null() {
            return Ok(listview.0 as isize);
        }
        let mut result = 0isize;
        let _ = EnumWindows(
            Some(enum_callback),
            LPARAM(&mut result as *mut isize as isize),
        );
        if result == 0 {
            Err(error(
                "桌面图标容器不可达(locate): Progman 与 WorkerW 均无 SysListView32",
            ))
        } else {
            Ok(result)
        }
    }
}

struct ProcessHandle(HANDLE);

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn graphic_rects(hwnd: isize, indices: &[usize]) -> Result<Vec<[i32; 4]>, Value> {
    unsafe {
        let pid = crate::native::pid_of_hwnd(hwnd);
        let process = OpenProcess(
            PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_QUERY_INFORMATION,
            false,
            pid,
        )
        .map_err(|os_error| error(format!("桌面图形矩形读取失败(listview): {os_error}")))?;
        let process = ProcessHandle(process);
        let remote = VirtualAllocEx(
            process.0,
            None,
            size_of::<RECT>() + 16,
            MEM_COMMIT,
            PAGE_READWRITE,
        );
        if remote.is_null() {
            return Err(error("桌面图形矩形读取失败(listview): 远程内存分配失败"));
        }
        let result = (|| {
            let mut origin = POINT::default();
            if !ClientToScreen(HWND(hwnd as *mut _), &mut origin).as_bool() {
                return Err(error("桌面图形矩形读取失败(listview): 坐标原点转换失败"));
            }
            let mut rects = Vec::new();
            for index in indices {
                let rect = RECT {
                    left: 1,
                    ..Default::default()
                };
                WriteProcessMemory(
                    process.0,
                    remote,
                    &rect as *const RECT as *const _,
                    size_of::<RECT>(),
                    None,
                )
                .map_err(|os_error| error(format!("桌面图形矩形写入失败: {os_error}")))?;
                SendMessageW(
                    HWND(hwnd as *mut _),
                    0x100e,
                    Some(WPARAM(*index)),
                    Some(LPARAM(remote as isize)),
                );
                let mut readback = RECT::default();
                ReadProcessMemory(
                    process.0,
                    remote,
                    &mut readback as *mut RECT as *mut _,
                    size_of::<RECT>(),
                    None,
                )
                .map_err(|os_error| error(format!("桌面图形矩形读取失败: {os_error}")))?;
                rects.push([
                    readback.left + origin.x,
                    readback.top + origin.y,
                    readback.right + origin.x,
                    readback.bottom + origin.y,
                ]);
            }
            Ok(rects)
        })();
        let _ = VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
        result
    }
}

fn intersects(left: [i32; 4], right: [i32; 4]) -> bool {
    left[0] < right[2] && left[2] > right[0] && left[1] < right[3] && left[3] > right[1]
}

fn source_for(display: &str, directories: &[PathBuf]) -> Value {
    let direct = Path::new(display);
    if direct.is_absolute() && direct.exists() {
        return json!(direct.to_string_lossy());
    }
    for directory in directories {
        for name in [display.to_string(), format!("{display}.lnk")] {
            let candidate = directory.join(name);
            if candidate.exists() {
                return json!(candidate.to_string_lossy());
            }
        }
        if let Ok(entries) = std::fs::read_dir(directory) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .is_some_and(|stem| stem == display)
                {
                    return json!(path.to_string_lossy());
                }
            }
        }
    }
    Value::Null
}

pub fn call(
    params: &Value,
    cancelled: &CancellationToken,
    bindings: &crate::binding::BindingManager,
) -> Value {
    let hwnd = match locate() {
        Ok(hwnd) => hwnd,
        Err(error) => return error,
    };
    let tree = crate::uia::get_ui_tree(&json!({"window": hwnd}), cancelled, bindings);
    if !tree["ok"].as_bool().unwrap_or(false) {
        return tree;
    }
    let elements: Vec<Value> = tree["data"]["elements"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|element| element["control_type"] == "ListItemControl")
        .collect();
    let indices: Vec<usize> = (0..elements.len()).collect();
    let graphics = match graphic_rects(hwnd, &indices) {
        Ok(rects) => rects,
        Err(error) => return error,
    };
    if graphics.len() != elements.len() {
        return error("桌面图标 UIA 与 ListView 数量不一致");
    }
    let region = params
        .get("region")
        .and_then(Value::as_array)
        .and_then(|values| {
            if values.len() == 4 && values.iter().all(|value| value.as_i64().is_some()) {
                let left = values[0].as_i64().unwrap() as i32;
                let top = values[1].as_i64().unwrap() as i32;
                Some([
                    left,
                    top,
                    left + values[2].as_i64().unwrap() as i32,
                    top + values[3].as_i64().unwrap() as i32,
                ])
            } else {
                None
            }
        });
    if params.get("region").is_some() && region.is_none() {
        return tool_result(
            false,
            "INVALID_PARAMS",
            "region 必须为 [left,top,width,height]",
            Value::Null,
        );
    }
    let mut directories = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        directories.push(home.join("Desktop"));
        directories.push(home.join("OneDrive").join("Desktop"));
    }
    if let Some(public) = std::env::var_os("PUBLIC").map(PathBuf::from) {
        directories.push(public.join("Desktop"));
    }
    let mut items = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        let cell: [i32; 4] = serde_json::from_value(element["rect"].clone()).unwrap();
        if region
            .is_some_and(|region| !intersects(cell, region) && !intersects(graphics[index], region))
        {
            continue;
        }
        let display = element["name"].as_str().unwrap_or("").to_string();
        items.push(json!({
            "display": display,
            "source": source_for(&display, &directories),
            "graphic_rect": graphics[index],
            "cell_rect": cell,
        }));
    }
    tool_result(
        true,
        "",
        "ok",
        json!({"items": items, "count": items.len()}),
    )
}
