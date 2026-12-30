use crate::app::AppState;
use crate::request::CancellationToken;
use crate::screenshot::{Image, Region};
use crate::tool_result;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct SomEntry {
    pub hwnd: isize,
    pub name: String,
    pub automation_id: String,
    pub expires: Instant,
}

fn error(code: &str, message: impl Into<String>) -> Value {
    tool_result(false, code, message, Value::Null)
}

fn rectangle(image: &mut Image, rect: [i32; 4]) {
    let [left, top, right, bottom] = rect;
    for offset in 0..3 {
        for x in left + offset..=right - offset {
            for y in [top + offset, bottom - offset] {
                set_red(image, x, y);
            }
        }
        for y in top + offset..=bottom - offset {
            for x in [left + offset, right - offset] {
                set_red(image, x, y);
            }
        }
    }
}

fn set_red(image: &mut Image, x: i32, y: i32) {
    if x < 0 || y < 0 || x >= image.width as i32 || y >= image.height as i32 {
        return;
    }
    let index = (y as usize * image.width as usize + x as usize) * 3;
    image.rgb[index..index + 3].copy_from_slice(&[255, 60, 60]);
}

const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

fn number(image: &mut Image, value: usize, left: i32, top: i32) {
    for (digit_index, digit) in value
        .to_string()
        .chars()
        .filter_map(|character| character.to_digit(10))
        .enumerate()
    {
        let glyph = DIGITS[digit as usize];
        for (y, row) in glyph.iter().enumerate() {
            for x in 0..3 {
                if row & (1 << (2 - x)) != 0 {
                    for sx in 0..2 {
                        for sy in 0..2 {
                            set_red(
                                image,
                                left + (digit_index * 8 + x) as i32 * 2 + sx,
                                top + y as i32 * 2 + sy,
                            );
                        }
                    }
                }
            }
        }
    }
}

pub fn detect_contours(image: &Image) -> Vec<([i32; 4], f64)> {
    let width = image.width as usize;
    let height = image.height as usize;
    let gray = gray(image);
    let mut binary = vec![0u8; width * height];
    let mut integral = vec![0.0f64; (width + 1) * (height + 1)];
    for y in 0..height {
        for x in 0..width {
            integral[(y + 1) * (width + 1) + x + 1] = gray[y * width + x]
                + integral[y * (width + 1) + x + 1]
                + integral[(y + 1) * (width + 1) + x]
                - integral[y * (width + 1) + x];
        }
    }
    for y in 0..height {
        for x in 0..width {
            let x1 = x.saturating_sub(12);
            let y1 = y.saturating_sub(12);
            let x2 = (x + 12).min(width - 1) + 1;
            let y2 = (y + 12).min(height - 1) + 1;
            let sum = integral[y2 * (width + 1) + x2] + integral[y1 * (width + 1) + x1]
                - integral[y1 * (width + 1) + x2]
                - integral[y2 * (width + 1) + x1];
            let count = (x2 - x1) * (y2 - y1);
            binary[y * width + x] = if gray[y * width + x] < sum / count as f64 - 10.0 {
                255
            } else {
                0
            };
        }
    }
    let mut closed = binary.clone();
    for y in 0..height {
        for x in 0..width {
            closed[y * width + x] = if (y.saturating_sub(1)..=(y + 1).min(height - 1)).any(|dy| {
                (x.saturating_sub(1)..=(x + 1).min(width - 1))
                    .any(|dx| binary[dy * width + dx] != 0)
            }) {
                255
            } else {
                0
            };
        }
    }
    binary = closed.clone();
    for y in 0..height {
        for x in 0..width {
            closed[y * width + x] = if (y.saturating_sub(1)..=(y + 1).min(height - 1)).all(|dy| {
                (x.saturating_sub(1)..=(x + 1).min(width - 1))
                    .all(|dx| binary[dy * width + dx] != 0)
            }) {
                255
            } else {
                0
            };
        }
    }
    let mut visited = vec![false; width * height];
    let mut output = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let start = y * width + x;
            if closed[start] == 0 || visited[start] {
                continue;
            }
            let mut queue = std::collections::VecDeque::from([(x, y)]);
            visited[start] = true;
            let mut area = 0usize;
            let mut bounds = [x, y, x, y];
            while let Some((cx, cy)) = queue.pop_front() {
                area += 1;
                bounds[0] = bounds[0].min(cx);
                bounds[1] = bounds[1].min(cy);
                bounds[2] = bounds[2].max(cx);
                bounds[3] = bounds[3].max(cy);
                for dy in cy.saturating_sub(1)..=(cy + 1).min(height - 1) {
                    for dx in cx.saturating_sub(1)..=(cx + 1).min(width - 1) {
                        let index = dy * width + dx;
                        if closed[index] != 0 && !visited[index] {
                            visited[index] = true;
                            queue.push_back((dx, dy));
                        }
                    }
                }
            }
            if area < 150 {
                continue;
            }
            let box_width = bounds[2] - bounds[0] + 1;
            let box_height = bounds[3] - bounds[1] + 1;
            let box_area = box_width * box_height;
            let fill = area as f64 / box_area as f64;
            if box_area as f64 > 0.15 * (width * height) as f64 && fill < 0.35 {
                continue;
            }
            let confidence = (0.5 + 0.49 * fill).min(0.99);
            output.push((
                [
                    bounds[0] as i32,
                    bounds[1] as i32,
                    (bounds[0] + box_width) as i32,
                    (bounds[1] + box_height) as i32,
                ],
                (confidence * 1000.0).round() / 1000.0,
            ));
        }
    }
    output
}

pub fn clickable_map(app: &AppState, params: &Value, cancelled: &CancellationToken) -> Value {
    let detect = params.get("detect") == Some(&Value::Bool(true));
    let tree = crate::uia::get_ui_tree(params, cancelled, &app.bindings);
    if !tree["ok"].as_bool().unwrap_or(false) {
        return tree;
    }
    let hwnd = tree["data"]["hwnd"].as_i64().unwrap() as isize;
    let [left, top, right, bottom] =
        crate::binding::WindowProbe::rect_of(&crate::native::RealWindowProbe, hwnd);
    let mut elements: Vec<Value> = tree["data"]["elements"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|element| {
            element["interactable"].as_bool().unwrap_or(false)
                && element["rect"][2].as_i64().unwrap() > element["rect"][0].as_i64().unwrap()
                && element["rect"][3].as_i64().unwrap() > element["rect"][1].as_i64().unwrap()
        })
        .collect();
    elements.sort_by_key(|element| {
        (
            element["rect"][1].as_i64().unwrap(),
            element["rect"][0].as_i64().unwrap(),
        )
    });
    let region = Region {
        left,
        top,
        width: right - left,
        height: bottom - top,
    };
    let mut image = match crate::screenshot::capture(region) {
        Ok(image) => image,
        Err(os_error) => return error("INTERNAL_ERROR", os_error),
    };
    let detection_image = detect.then(|| image.clone());
    let mut entries = Vec::new();
    let mut cache = std::collections::BTreeMap::new();
    let expires = Instant::now() + Duration::from_secs(60);
    for (index, element) in elements.iter().enumerate() {
        let id = index + 1;
        let rect: [i32; 4] = serde_json::from_value(element["rect"].clone()).unwrap();
        rectangle(
            &mut image,
            [rect[0] - left, rect[1] - top, rect[2] - left, rect[3] - top],
        );
        number(
            &mut image,
            id,
            rect[0] - left + 2,
            (rect[1] - top - 16).max(0),
        );
        let mut entry = json!({
            "id": id, "som_id": id, "name": element["name"],
            "control_type": element["control_type"], "automation_id": element["automation_id"],
            "rect": rect,
        });
        if detect {
            entry["source"] = json!("uia");
            entry["confidence"] = Value::Null;
        }
        entries.push(entry);
        cache.insert(
            id as i64,
            SomEntry {
                hwnd,
                name: element["name"].as_str().unwrap_or("").to_string(),
                automation_id: element["automation_id"].as_str().unwrap_or("").to_string(),
                expires,
            },
        );
    }
    let mut detect_cache = std::collections::BTreeMap::new();
    if detect {
        let structural = [
            "WindowControl",
            "PaneControl",
            "GroupControl",
            "ScrollBarControl",
            "TitleBarControl",
            "MenuBarControl",
            "HeaderControl",
        ];
        let all = tree["data"]["elements"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let uia_rects: Vec<[i32; 4]> = all
            .iter()
            .filter(|element| {
                element["depth"] != 0
                    && !structural.contains(&element["control_type"].as_str().unwrap_or(""))
            })
            .map(|element| serde_json::from_value(element["rect"].clone()).unwrap())
            .collect();
        let mut candidates: Vec<([i32; 4], f64)> =
            detect_contours(detection_image.as_ref().unwrap())
                .into_iter()
                .map(|(rect, confidence)| {
                    (
                        [rect[0] + left, rect[1] + top, rect[2] + left, rect[3] + top],
                        confidence,
                    )
                })
                .filter(|(rect, confidence)| {
                    *confidence >= 0.5
                        && !uia_rects.iter().any(|uia| {
                            let x = (rect[0] + rect[2]) as f64 / 2.0;
                            let y = (rect[1] + rect[3]) as f64 / 2.0;
                            uia[0] as f64 <= x
                                && x <= uia[2] as f64
                                && uia[1] as f64 <= y
                                && y <= uia[3] as f64
                        })
                })
                .collect();
        candidates.sort_by_key(|(rect, _)| (rect[1], rect[0]));
        for (offset, (rect, confidence)) in candidates.into_iter().enumerate() {
            let id = elements.len() + offset + 1;
            rectangle(
                &mut image,
                [rect[0] - left, rect[1] - top, rect[2] - left, rect[3] - top],
            );
            number(
                &mut image,
                id,
                rect[0] - left + 2,
                (rect[1] - top - 16).max(0),
            );
            entries.push(json!({"id": id, "source": "detect", "name": Value::Null,
                "control_type": Value::Null, "automation_id": Value::Null,
                "rect": rect, "confidence": confidence}));
            detect_cache.insert(id as i64, (hwnd, expires));
        }
    }
    let path = match crate::screenshot::managed_path(&app.policy.audit_dir, "som", "png")
        .and_then(|path| crate::screenshot::save_png(&image, &path).map(|_| path))
    {
        Ok(path) => path,
        Err(os_error) => return error("INTERNAL_ERROR", os_error),
    };
    *app.som_cache
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = cache;
    *app.detect_cache
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = detect_cache;
    tool_result(
        true,
        "",
        "ok",
        json!({
            "path": path.to_string_lossy(), "count": entries.len(), "entries": entries,
            "coord_space": "virtual_desktop",
        }),
    )
}

fn gray(image: &Image) -> Vec<f64> {
    image
        .rgb
        .chunks_exact(3)
        .map(|pixel| pixel[0] as f64 * 0.299 + pixel[1] as f64 * 0.587 + pixel[2] as f64 * 0.114)
        .collect()
}

pub fn normalized_cross_correlation(scene: &Image, template: &Image) -> Vec<Vec<f64>> {
    use rayon::prelude::*;
    if template.width > scene.width || template.height > scene.height {
        return Vec::new();
    }
    let scene_gray = gray(scene);
    let template_gray = gray(template);
    let sw = scene.width as usize;
    let tw = template.width as usize;
    let th = template.height as usize;
    let mean_template = template_gray.iter().sum::<f64>() / template_gray.len() as f64;
    let centered_template: Vec<f64> = template_gray
        .iter()
        .map(|value| value - mean_template)
        .collect();
    let template_variance = centered_template
        .iter()
        .map(|value| value * value)
        .sum::<f64>();
    let output_width = sw - tw + 1;
    let output_height = scene.height as usize - th + 1;
    (0..output_height)
        .into_par_iter()
        .map(|y| {
            (0..output_width)
                .map(|x| {
                    let mut scene_sum = 0.0;
                    let mut scene_variance = 0.0;
                    let mut cross = 0.0;
                    for ty in 0..th {
                        for tx in 0..tw {
                            let value = scene_gray[(y + ty) * sw + x + tx];
                            let template = centered_template[ty * tw + tx];
                            scene_sum += value;
                            scene_variance += value * value;
                            cross += value * template;
                        }
                    }
                    let mean = scene_sum / (tw * th) as f64;
                    let scene_variance = scene_variance - tw as f64 * th as f64 * mean * mean;
                    let denominator = (scene_variance * template_variance).sqrt();
                    if denominator <= f64::EPSILON {
                        if scene_variance.abs() <= f64::EPSILON
                            && template_variance.abs() <= f64::EPSILON
                            && (mean - mean_template).abs() <= f64::EPSILON
                        {
                            1.0
                        } else {
                            0.0
                        }
                    } else {
                        (cross / denominator).clamp(-1.0, 1.0)
                    }
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

pub fn template_match(params: &Value) -> Value {
    let Some(template_path) = params.get("template").and_then(Value::as_str) else {
        return error("INVALID_PARAMS", "参数 template 必须为字符串");
    };
    let Some(scope) = params
        .get("scope")
        .and_then(Value::as_array)
        .filter(|scope| scope.len() == 4)
    else {
        return error(
            "INVALID_PARAMS",
            "参数 scope 必须为 [left,top,width,height]",
        );
    };
    if scope.iter().any(|value| value.as_i64().is_none()) {
        return error("INVALID_PARAMS", "scope 必须为 4 个整数");
    }
    let value = |index: usize| scope[index].as_i64().unwrap() as i32;
    let region = Region {
        left: value(0),
        top: value(1),
        width: value(2),
        height: value(3),
    };
    let template = match crate::ocr::load_image(std::path::Path::new(template_path)) {
        Ok(image) => image,
        Err(os_error) => return error("INTERNAL_ERROR", format!("模板图像不可读: {os_error}")),
    };
    let scene = match crate::screenshot::capture(region) {
        Ok(image) => image,
        Err(os_error) => return error("INTERNAL_ERROR", os_error),
    };
    let threshold = params
        .get("threshold")
        .and_then(Value::as_f64)
        .unwrap_or(0.8);
    let scores = normalized_cross_correlation(&scene, &template);
    if scores.is_empty() {
        return tool_result(
            true,
            "",
            "ok",
            json!({"found": false, "best_confidence": 0.0, "matches": []}),
        );
    }
    let mut peaks = Vec::new();
    let mut best = f64::NEG_INFINITY;
    for (y, row) in scores.iter().enumerate() {
        for (x, score) in row.iter().copied().enumerate() {
            best = best.max(score);
            if score >= threshold {
                peaks.push((x, y, score));
            }
        }
    }
    peaks.sort_by(|left, right| right.2.total_cmp(&left.2));
    let mut selected: Vec<(usize, usize, f64)> = Vec::new();
    for peak in peaks {
        if selected.iter().any(|other| {
            peak.0.abs_diff(other.0) < template.width as usize
                && peak.1.abs_diff(other.1) < template.height as usize
        }) {
            continue;
        }
        selected.push(peak);
        if selected.len() >= 20 {
            break;
        }
    }
    let matches: Vec<Value> = selected
        .into_iter()
        .map(|(x, y, confidence)| {
            json!({
                "x": x + template.width as usize / 2, "y": y + template.height as usize / 2,
                "confidence": confidence,
            })
        })
        .collect();
    tool_result(
        true,
        "",
        "ok",
        json!({
            "found": !matches.is_empty(), "best_confidence": best, "matches": matches,
        }),
    )
}
