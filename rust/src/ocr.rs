use crate::request::CancellationToken;
use crate::screenshot::Image;
use crate::tool_result;
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::Buffer;
use windows::Win32::System::WinRT::{
    IBufferByteAccess, RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
};
use windows::core::Interface;
use windows_future::AsyncStatus;

static ENGINE: OnceLock<Result<OcrEngine, String>> = OnceLock::new();

struct WinRtGuard;

impl WinRtGuard {
    fn new() -> Result<Self, String> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|error| error.to_string())?;
        Ok(Self)
    }
}

impl Drop for WinRtGuard {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

fn engine() -> Result<&'static OcrEngine, String> {
    match ENGINE.get_or_init(|| {
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|error| error.to_string())
    }) {
        Ok(engine) => Ok(engine),
        Err(error) => Err(error.clone()),
    }
}

fn scaled(image: &Image) -> (Image, f64) {
    let largest = image.width.max(image.height);
    if largest <= 2600 {
        return (image.clone(), 1.0);
    }
    let scale = 2600.0 / largest as f64;
    let width = (image.width as f64 * scale).round().max(1.0) as u32;
    let height = (image.height as f64 * scale).round().max(1.0) as u32;
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for y in 0..height {
        let source_y = (y as f64 / scale) as u32;
        for x in 0..width {
            let source_x = (x as f64 / scale) as u32;
            let index = (source_y * image.width + source_x) as usize * 3;
            rgb.extend_from_slice(&image.rgb[index..index + 3]);
        }
    }
    (Image { width, height, rgb }, scale)
}

pub fn recognize_items(image: &Image, cancelled: &CancellationToken) -> Result<Vec<Value>, String> {
    let _winrt = WinRtGuard::new()?;
    let (scaled, scale) = scaled(image);
    let mut bgra = Vec::with_capacity(scaled.width as usize * scaled.height as usize * 4);
    for pixel in scaled.rgb.chunks_exact(3) {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    let buffer = Buffer::Create(bgra.len() as u32).map_err(|error| error.to_string())?;
    buffer
        .SetLength(bgra.len() as u32)
        .map_err(|error| error.to_string())?;
    let access: IBufferByteAccess = buffer.cast().map_err(|error| error.to_string())?;
    unsafe {
        let pointer = access.Buffer().map_err(|error| error.to_string())?;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), pointer, bgra.len());
    }
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        scaled.width as i32,
        scaled.height as i32,
    )
    .map_err(|error| error.to_string())?;
    let operation = engine()?
        .RecognizeAsync(&bitmap)
        .map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(12);
    while operation.Status().map_err(|error| error.to_string())? == AsyncStatus::Started {
        if cancelled.is_cancelled() {
            let _ = operation.Cancel();
            return Err("CANCELLED".into());
        }
        if Instant::now() >= deadline {
            let _ = operation.Cancel();
            return Err("TOOL_TIMEOUT".into());
        }
        cancelled.sleep(Duration::from_millis(20));
    }
    let result = operation.GetResults().map_err(|error| error.to_string())?;
    let mut items = Vec::new();
    for line in result.Lines().map_err(|error| error.to_string())? {
        let text = line.Text().map_err(|error| error.to_string())?.to_string();
        let mut rect = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for word in line.Words().map_err(|error| error.to_string())? {
            let bounds = word.BoundingRect().map_err(|error| error.to_string())?;
            rect[0] = rect[0].min(bounds.X as f64);
            rect[1] = rect[1].min(bounds.Y as f64);
            rect[2] = rect[2].max((bounds.X + bounds.Width) as f64);
            rect[3] = rect[3].max((bounds.Y + bounds.Height) as f64);
        }
        if rect[0].is_finite() {
            items.push(json!({
                "text": text,
                "position": [
                    (rect[0] / scale).round() as i32,
                    (rect[1] / scale).round() as i32,
                    (rect[2] / scale).round() as i32,
                    (rect[3] / scale).round() as i32,
                ],
            }));
        }
    }
    Ok(items)
}

fn load_png(path: &std::path::Path) -> Result<Image, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("OCR 源图像不可读: {error}"))?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
    let mut bytes = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or_else(|| "图像尺寸溢出".to_string())?
    ];
    let info = reader
        .next_frame(&mut bytes)
        .map_err(|error| error.to_string())?;
    let source = &bytes[..info.buffer_size()];
    let mut rgb = Vec::with_capacity(info.width as usize * info.height as usize * 3);
    match info.color_type {
        png::ColorType::Rgb => rgb.extend_from_slice(source),
        png::ColorType::Rgba => {
            for pixel in source.chunks_exact(4) {
                rgb.extend_from_slice(&pixel[..3]);
            }
        }
        png::ColorType::Grayscale => {
            for value in source {
                rgb.extend_from_slice(&[*value, *value, *value]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for pixel in source.chunks_exact(2) {
                rgb.extend_from_slice(&[pixel[0], pixel[0], pixel[0]]);
            }
        }
        other => return Err(format!("不支持的 PNG 像素格式: {other:?}")),
    }
    Image::new(info.width, info.height, rgb)
}

fn load_jpeg(path: &std::path::Path) -> Result<Image, String> {
    let mut decoder = jpeg_decoder::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(path).map_err(|error| error.to_string())?,
    ));
    let bytes = decoder.decode().map_err(|error| error.to_string())?;
    let info = decoder.info().ok_or_else(|| "JPEG 信息缺失".to_string())?;
    let rgb = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => bytes,
        jpeg_decoder::PixelFormat::L8 => bytes
            .into_iter()
            .flat_map(|value| [value, value, value])
            .collect(),
        other => return Err(format!("不支持的 JPEG 像素格式: {other:?}")),
    };
    Image::new(info.width as u32, info.height as u32, rgb)
}

pub fn load_image(path: &std::path::Path) -> Result<Image, String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_lowercase();
    if matches!(extension.as_str(), "jpg" | "jpeg") {
        load_jpeg(path)
    } else {
        load_png(path)
    }
}

pub fn call(params: &Value, cancelled: &CancellationToken) -> Value {
    let image = match params.get("source") {
        Some(Value::String(path)) => load_image(std::path::Path::new(path)),
        Some(Value::Array(rect))
            if rect.len() == 4 && rect.iter().all(|value| value.as_i64().is_some()) =>
        {
            let value = |index: usize| rect[index].as_i64().unwrap() as i32;
            crate::screenshot::capture(crate::screenshot::Region {
                left: value(0),
                top: value(1),
                width: value(2) - value(0),
                height: value(3) - value(1),
            })
        }
        _ => {
            return tool_result(
                false,
                "INVALID_PARAMS",
                "source 必须为图像路径或 [l,t,r,b]",
                Value::Null,
            );
        }
    };
    match image.and_then(|image| recognize_items(&image, cancelled)) {
        Ok(items) => tool_result(
            true,
            "",
            "ok",
            json!({"count": items.len(), "items": items}),
        ),
        Err(error) if error == "CANCELLED" => {
            tool_result(false, "CANCELLED", "Request cancelled", Value::Null)
        }
        Err(error) if error == "TOOL_TIMEOUT" => {
            tool_result(false, "TOOL_TIMEOUT", "OCR 识别超时", Value::Null)
        }
        Err(error) => tool_result(
            false,
            "INTERNAL_ERROR",
            format!("OCR 识别失败: {error}"),
            Value::Null,
        ),
    }
}
