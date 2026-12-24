use crate::audit::AuditLogger;
use crate::binding::WindowProbe;
use crate::native::RealWindowProbe;
use crate::tool_result;
use chrono::Local;
use jpeg_encoder::{ColorType, Encoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, IsWindow, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};
use windows::core::BOOL;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Region {
    pub fn right(self) -> i32 {
        self.left + self.width
    }

    pub fn bottom(self) -> i32 {
        self.top + self.height
    }
}

#[derive(Debug, Clone)]
pub struct Observation {
    pub id: String,
    pub region: Region,
    pub raw_digest: String,
    pub topology_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, rgb: Vec<u8>) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(3))
            .ok_or_else(|| "图像尺寸溢出".to_string())?;
        if width == 0 || height == 0 || rgb.len() != expected {
            return Err("图像尺寸或像素缓冲无效".into());
        }
        Ok(Self { width, height, rgb })
    }
}

fn observation(image: &Image, region: Region) -> Observation {
    let raw_digest = format!("{:x}", Sha256::digest(&image.rgb));
    let topology = json!({
        "left": region.left,
        "top": region.top,
        "width": region.width,
        "height": region.height,
        "image_width": image.width,
        "image_height": image.height,
    });
    Observation {
        id: raw_digest[..16].to_string(),
        region,
        raw_digest,
        topology_digest: format!("{:x}", Sha256::digest(topology.to_string().as_bytes())),
    }
}

#[derive(Debug, Clone)]
pub struct Monitor {
    pub rect: [i32; 4],
    pub work_area: [i32; 4],
    pub is_primary: bool,
}

impl Monitor {
    fn to_json(&self) -> Value {
        json!({"rect": self.rect, "work_area": self.work_area, "is_primary": self.is_primary})
    }
}

pub fn save_png(image: &Image, path: &Path) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|error| format!("PNG 创建失败: {error}"))?;
    let writer = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, image.width, image.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|error| format!("PNG 头写入失败: {error}"))?;
    writer
        .write_image_data(&image.rgb)
        .map_err(|error| format!("PNG 数据写入失败: {error}"))
}

pub fn save_jpeg(image: &Image, path: &Path) -> Result<(), String> {
    let width = u16::try_from(image.width).map_err(|_| "JPEG 宽度超限")?;
    let height = u16::try_from(image.height).map_err(|_| "JPEG 高度超限")?;
    Encoder::new_file(path, 80)
        .map_err(|error| format!("JPEG 创建失败: {error}"))?
        .encode(&image.rgb, width, height, ColorType::Rgb)
        .map_err(|error| format!("JPEG 数据写入失败: {error}"))
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{stripped}"))
    } else if let Some(stripped) = text.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path
    }
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(path)
        .map(strip_verbatim)
        .map_err(|error| format!("路径规范化失败 {}: {error}", path.display()))
}

fn invalid(message: impl Into<String>) -> Value {
    tool_result(false, "INVALID_PARAMS", message, Value::Null)
}

fn lexical_absolute(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => result.push(prefix.as_os_str()),
            Component::RootDir => result.push("\\"),
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            Component::Normal(value) => result.push(value),
        }
    }
    result
}

pub fn resolve_target(target: &str, roots: &[PathBuf]) -> Result<PathBuf, Value> {
    if roots.is_empty() {
        return Err(invalid(
            "未配置允许根（Executor 装配未接线），指定路径落盘拒绝",
        ));
    }
    let display_roots = roots.to_vec();
    let roots = roots
        .iter()
        .map(|root| canonical(root))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| invalid(&error))?;
    let target = PathBuf::from(target);
    let joined = if target.is_absolute() {
        target
    } else {
        display_roots[0].join(target)
    };
    let display_path = lexical_absolute(&joined);
    let parent = joined
        .parent()
        .ok_or_else(|| invalid("落盘路径缺少父目录"))?;
    if !parent.is_dir() {
        return Err(invalid(format!(
            "落盘父目录不存在（不代为创建）: {}",
            parent.display()
        )));
    }
    let parent = canonical(parent).map_err(|error| invalid(&error))?;
    let name = joined
        .file_name()
        .ok_or_else(|| invalid("落盘路径缺少文件名"))?;
    let resolved = if joined.file_name().is_some() {
        parent.join(name)
    } else {
        parent
    };
    if !roots.iter().any(|root| resolved.starts_with(root)) {
        return Err(invalid(format!(
            "落盘路径越界（fail-closed）: {};允许根: {:?}",
            resolved.display(),
            roots
        )));
    }
    Ok(display_path)
}

unsafe extern "system" fn monitor_callback(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        let rect = info.rcMonitor;
        let work = info.rcWork;
        monitors.push(Monitor {
            rect: [rect.left, rect.top, rect.right, rect.bottom],
            work_area: [work.left, work.top, work.right, work.bottom],
            is_primary: info.dwFlags & 1 != 0,
        });
    }
    true.into()
}

pub fn monitors() -> Result<Vec<Monitor>, String> {
    let mut result: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(monitor_callback),
            LPARAM(&mut result as *mut Vec<Monitor> as isize),
        );
    }
    result.sort_by_key(|monitor| (!monitor.is_primary, monitor.rect[0], monitor.rect[1]));
    if result.is_empty() {
        Err("未发现显示器".into())
    } else {
        Ok(result)
    }
}

pub fn capture(region: Region) -> Result<Image, String> {
    if region.width <= 0 || region.height <= 0 {
        return Err(format!("截图区域无效: {region:?}"));
    }
    let length = (region.width as usize)
        .checked_mul(region.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "截图缓冲区尺寸溢出".to_string())?;
    unsafe {
        let screen = GetDC(None);
        if screen.0.is_null() {
            return Err("GetDC 失败".into());
        }
        let memory = CreateCompatibleDC(Some(screen));
        if memory.0.is_null() {
            ReleaseDC(None, screen);
            return Err("CreateCompatibleDC 失败".into());
        }
        let bitmap = CreateCompatibleBitmap(screen, region.width, region.height);
        if bitmap.0.is_null() {
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            return Err("CreateCompatibleBitmap 失败".into());
        }
        let previous = SelectObject(memory, HGDIOBJ(bitmap.0));
        let operation = (|| {
            BitBlt(
                memory,
                0,
                0,
                region.width,
                region.height,
                Some(screen),
                region.left,
                region.top,
                ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
            )
            .map_err(|error| format!("BitBlt: {error}"))?;
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = region.width;
            info.bmiHeader.biHeight = -region.height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB.0;
            let mut bgra = vec![0u8; length];
            let lines = GetDIBits(
                memory,
                bitmap,
                0,
                region.height as u32,
                Some(bgra.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            if lines != region.height {
                return Err(format!("GetDIBits 返回 {lines},预期 {}", region.height));
            }
            let mut rgb = Vec::with_capacity(length / 4 * 3);
            for pixel in bgra.chunks_exact(4) {
                rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
            }
            Image::new(region.width as u32, region.height as u32, rgb)
        })();
        SelectObject(memory, previous);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        operation
    }
}

pub fn managed_path(audit_dir: &Path, tag: &str, extension: &str) -> Result<PathBuf, String> {
    let directory = audit_dir
        .join("shots")
        .join(Local::now().format("%Y%m%d").to_string());
    std::fs::create_dir_all(&directory).map_err(|error| format!("截图目录创建失败: {error}"))?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_millis();
    Ok(directory.join(format!(
        "{}_{tag}_{}.{}",
        Local::now().format("%H%M%S"),
        millis % 100000,
        extension
    )))
}

pub fn evidence(
    rect: Option<[i32; 4]>,
    audit_dir: &Path,
    tool: &str,
    tag: &str,
) -> Result<String, String> {
    let region = match rect {
        Some([left, top, right, bottom]) => Region {
            left,
            top,
            width: right - left,
            height: bottom - top,
        },
        None => virtual_region()?,
    };
    let path = managed_path(audit_dir, &format!("{tag}_{tool}"), "jpg")?;
    save_jpeg(&capture(region)?, &path)?;
    Ok(path.to_string_lossy().into_owned())
}

pub fn virtual_region() -> Result<Region, String> {
    let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    if width <= 0 || height <= 0 {
        Err("虚拟桌面尺寸无效".into())
    } else {
        Ok(Region {
            left,
            top,
            width,
            height,
        })
    }
}

fn params_object(params: &Value) -> Result<&serde_json::Map<String, Value>, Value> {
    params
        .as_object()
        .ok_or_else(|| tool_result(false, "INVALID_PARAMS", "参数必须为映射", Value::Null))
}

fn resolve_region(
    params: &serde_json::Map<String, Value>,
) -> Result<(Region, String, bool), Value> {
    let scope = params
        .get("scope")
        .and_then(Value::as_str)
        .ok_or_else(|| tool_result(false, "INVALID_PARAMS", "缺少必填参数: scope", Value::Null))?;
    match scope {
        "fullscreen" => virtual_region()
            .map(|region| (region, scope.into(), true))
            .map_err(|error| tool_result(false, "INTERNAL_ERROR", error, Value::Null)),
        "screen" => {
            let index = params.get("screen").and_then(Value::as_i64);
            let list = monitors()
                .map_err(|error| tool_result(false, "INTERNAL_ERROR", error, Value::Null))?;
            let Some(index) = index else {
                return Err(tool_result(
                    false,
                    "INVALID_PARAMS",
                    "屏号非法或越界",
                    Value::Null,
                ));
            };
            let Some(monitor) = list.get(usize::try_from(index).unwrap_or(usize::MAX)) else {
                return Err(tool_result(
                    false,
                    "INVALID_PARAMS",
                    format!("屏号非法或越界: {index};当前共 {} 屏", list.len()),
                    Value::Null,
                ));
            };
            let [left, top, right, bottom] = monitor.rect;
            Ok((
                Region {
                    left,
                    top,
                    width: right - left,
                    height: bottom - top,
                },
                scope.into(),
                true,
            ))
        }
        "region" => {
            let values = params
                .get("rect")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    tool_result(
                        false,
                        "INVALID_PARAMS",
                        "scope=region 需要 rect=[left,top,width,height]",
                        Value::Null,
                    )
                })?;
            if values.len() != 4 || values.iter().any(|value| value.as_i64().is_none()) {
                return Err(tool_result(
                    false,
                    "INVALID_PARAMS",
                    "rect 必须为 4 个整数",
                    Value::Null,
                ));
            }
            let value = |index: usize| values[index].as_i64().unwrap() as i32;
            Ok((
                Region {
                    left: value(0),
                    top: value(1),
                    width: value(2),
                    height: value(3),
                },
                scope.into(),
                false,
            ))
        }
        "window" => {
            let hwnd = params
                .get("window")
                .and_then(Value::as_i64)
                .ok_or_else(|| {
                    tool_result(
                        false,
                        "INVALID_PARAMS",
                        "scope=window 需要整数 window",
                        Value::Null,
                    )
                })?;
            if !unsafe { IsWindow(Some(HWND(hwnd as usize as *mut _))) }.as_bool() {
                return Err(tool_result(
                    false,
                    "WINDOW_GONE",
                    "目标窗口已关闭",
                    Value::Null,
                ));
            }
            let [left, top, right, bottom] = RealWindowProbe.rect_of(hwnd as isize);
            Ok((
                Region {
                    left,
                    top,
                    width: right - left,
                    height: bottom - top,
                },
                scope.into(),
                false,
            ))
        }
        _ => Err(tool_result(
            false,
            "INVALID_PARAMS",
            format!("未知截图范围: {scope}"),
            Value::Null,
        )),
    }
}

pub fn call(
    params: &Value,
    audit_dir: &Path,
    allowed_roots: &[PathBuf],
    audit: &AuditLogger,
    last_screenshot: &std::sync::Mutex<Option<Observation>>,
) -> Value {
    let params = match params_object(params) {
        Ok(value) => value,
        Err(error) => return error,
    };
    let (region, scope, include_monitors) = match resolve_region(params) {
        Ok(value) => value,
        Err(error) => return error,
    };
    let path = match params.get("path") {
        None => match managed_path(audit_dir, "sense", "png") {
            Ok(path) => path,
            Err(error) => return tool_result(false, "INTERNAL_ERROR", error, Value::Null),
        },
        Some(Value::String(target)) => match resolve_target(target, allowed_roots) {
            Ok(path) => path,
            Err(error) => return error,
        },
        Some(_) => {
            return tool_result(
                false,
                "INVALID_PARAMS",
                "参数 path 必须为字符串",
                Value::Null,
            );
        }
    };
    if path.exists() && params.contains_key("path") {
        if let Err(error) = audit.record_event("screenshot覆盖写", &path.to_string_lossy()) {
            return tool_result(
                false,
                "AUDIT_FAILURE",
                format!("覆盖写审计失败: {error}"),
                Value::Null,
            );
        }
    }
    let image = match capture(region) {
        Ok(value) => value,
        Err(error) => {
            return tool_result(
                false,
                "INTERNAL_ERROR",
                format!("截图失败: {error}"),
                Value::Null,
            );
        }
    };
    let observation = observation(&image, region);
    if let Some(since) = params.get("since_observation_id").and_then(Value::as_str) {
        let previous = last_screenshot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if previous.as_ref().is_some_and(|previous| {
            previous.id == since
                && previous.region == region
                && previous.raw_digest == observation.raw_digest
                && previous.topology_digest == observation.topology_digest
        }) {
            return tool_result(
                true,
                "",
                "ok",
                json!({
                    "status": "unchanged",
                    "observation_id": observation.id,
                    "path": Value::Null,
                    "width": image.width,
                    "height": image.height,
                    "virtual_rect": [region.left, region.top, region.right(), region.bottom()],
                    "scale_x": 1.0,
                    "scale_y": 1.0,
                }),
            );
        }
    }
    if let Err(error) = save_png(&image, &path) {
        return tool_result(false, "INTERNAL_ERROR", error, Value::Null);
    }
    let monitor_list = monitors().unwrap_or_default();
    let desktop_area = monitor_list.iter().fold((0, 0, 0, 0), |current, monitor| {
        if current.2 == current.0 && current.3 == current.1 {
            (
                monitor.rect[0],
                monitor.rect[1],
                monitor.rect[2],
                monitor.rect[3],
            )
        } else {
            (
                current.0.min(monitor.rect[0]),
                current.1.min(monitor.rect[1]),
                current.2.max(monitor.rect[2]),
                current.3.max(monitor.rect[3]),
            )
        }
    });
    let area = ((desktop_area.2 - desktop_area.0) as f64
        * (desktop_area.3 - desktop_area.1) as f64)
        .max(1.0);
    let mut data = json!({
        "status": "full",
        "observation_id": observation.id,
        "path": path.to_string_lossy(),
        "width": image.width,
        "height": image.height,
        "virtual_rect": [region.left, region.top, region.right(), region.bottom()],
        "scale_x": 1.0,
        "scale_y": 1.0,
        "coverage": image.width as f64 * image.height as f64 / area,
        "vision_note": format!("本响应附有截图图像内容块;若你无法查看图像,可改调 ocr(source={}) 获取文字清单,或用 get_ui_tree/get_clickable_map 替代感知", path.display()),
    });
    if include_monitors {
        data["coord_space"] = Value::from("virtual_desktop");
        data["monitors"] = Value::Array(monitor_list.iter().map(Monitor::to_json).collect());
    }
    if params.get("ocr") == Some(&Value::Bool(true)) {
        match crate::ocr::recognize_items(&image, &crate::request::CancellationToken::default()) {
            Ok(items) => data["ocr_items"] = Value::Array(items),
            Err(error) => data["ocr_error"] = json!({"code": "INTERNAL_ERROR", "message": error}),
        }
    }
    let _ = scope;
    *last_screenshot
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(observation);
    tool_result(true, "", "ok", data)
}
