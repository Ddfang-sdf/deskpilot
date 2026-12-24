use deskpilot::screenshot::{Image, resolve_target, save_jpeg, save_png};
use std::path::{Path, PathBuf};

fn test_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("dp-req014-shot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn target_path_allows_roots_and_rejects_traversal_and_missing_parent() {
    let root = test_root("paths");
    let assets = root.join("assets");
    std::fs::create_dir(&assets).unwrap();
    assert_eq!(
        resolve_target("assets/x.png", std::slice::from_ref(&root)).unwrap(),
        assets.join("x.png")
    );
    assert!(resolve_target("../outside.png", std::slice::from_ref(&root)).is_err());
    assert!(resolve_target("missing/x.png", std::slice::from_ref(&root)).is_err());
    let outside = root.parent().unwrap().join("dp-outside.png");
    assert!(resolve_target(outside.to_str().unwrap(), std::slice::from_ref(&root)).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn png_and_jpeg_encoders_preserve_real_image_dimensions() {
    let root = test_root("formats");
    let image = Image {
        width: 3,
        height: 2,
        rgb: (0..18).map(|value| value * 10).collect(),
    };
    let png = root.join("x.png");
    let jpg = root.join("x.jpg");
    save_png(&image, &png).unwrap();
    save_jpeg(&image, &jpg).unwrap();
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(png).unwrap()));
    let reader = decoder.read_info().unwrap();
    assert_eq!(reader.info().width, 3);
    assert_eq!(reader.info().height, 2);
    let bytes = std::fs::read(jpg).unwrap();
    assert!(bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9]));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn real_evidence_capture_is_managed_jpeg() {
    let root = test_root("evidence");
    let path =
        deskpilot::screenshot::evidence(Some([0, 0, 16, 12]), &root, "click", "before").unwrap();
    let path = PathBuf::from(path);
    assert!(path.is_file());
    assert_eq!(path.extension().unwrap(), "jpg");
    assert!(path.starts_with(root.join("shots")));
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9]));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn image_rejects_invalid_dimensions_and_buffer_lengths() {
    assert!(Image::new(0, 1, vec![]).is_err());
    assert!(Image::new(2, 2, vec![0; 3]).is_err());
    assert!(Image::new(2, 2, vec![0; 12]).is_ok());
}

#[test]
fn canonical_root_itself_is_allowed_but_sibling_prefix_is_not() {
    let root = test_root("prefix");
    assert!(resolve_target(root.to_str().unwrap(), std::slice::from_ref(&root)).is_ok());
    let sibling = Path::new(&format!("{}-evil", root.display())).to_path_buf();
    assert!(resolve_target(sibling.to_str().unwrap(), std::slice::from_ref(&root)).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
