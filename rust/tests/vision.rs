use deskpilot::screenshot::Image;
use deskpilot::vision::normalized_cross_correlation;

fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Image {
    let mut rgb = Vec::new();
    for y in 0..height {
        for x in 0..width {
            rgb.extend_from_slice(&pixel(x, y));
        }
    }
    Image::new(width, height, rgb).unwrap()
}

#[test]
fn exact_template_has_unit_confidence_at_true_location() {
    let scene = image(12, 10, |x, y| {
        if (4..7).contains(&x) && (3..6).contains(&y) {
            [255, 0, 0]
        } else {
            [255, 255, 255]
        }
    });
    let template = image(3, 3, |x, y| {
        if x == 1 && y == 1 {
            [255, 255, 255]
        } else {
            [255, 0, 0]
        }
    });
    let mut scene = scene;
    for y in 3..6 {
        for x in 4..7 {
            let index = (y * 12 + x) as usize * 3;
            scene.rgb[index..index + 3].copy_from_slice(if x == 5 && y == 4 {
                &[255, 255, 255]
            } else {
                &[255, 0, 0]
            });
        }
    }
    let scores = normalized_cross_correlation(&scene, &template);
    assert!((scores[3][4] - 1.0).abs() < 1e-9, "{}", scores[3][4]);
    assert!(scores[0][0] < 0.99);
}

#[test]
fn contour_detector_finds_solid_control() {
    let mut scene = image(100, 100, |_, _| [255, 255, 255]);
    for y in 20..40 {
        for x in 20..40 {
            let index = (y * 100 + x) as usize * 3;
            scene.rgb[index..index + 3].copy_from_slice(&[0, 0, 0]);
        }
    }
    let found = deskpilot::vision::detect_contours(&scene);
    assert!(
        found
            .iter()
            .any(|(rect, confidence)| { *rect == [20, 20, 40, 40] && *confidence > 0.9 }),
        "{found:?}"
    );
}

#[test]
fn contour_detector_finds_fixture_green_region() {
    let mut scene = image(520, 360, |_, _| [248, 248, 248]);
    for y in 40..100 {
        for x in 40..180 {
            let index = (y * 520 + x) as usize * 3;
            scene.rgb[index..index + 3].copy_from_slice(&[44, 244, 124]);
        }
    }
    let found = deskpilot::vision::detect_contours(&scene);
    assert!(
        found.iter().any(|(rect, _)| rect[2] - rect[0] >= 100),
        "{found:?}"
    );
}

#[test]
fn template_larger_than_scene_has_no_matches() {
    let scene = image(2, 2, |_, _| [0, 0, 0]);
    let template = image(3, 3, |_, _| [0, 0, 0]);
    assert!(normalized_cross_correlation(&scene, &template).is_empty());
}
