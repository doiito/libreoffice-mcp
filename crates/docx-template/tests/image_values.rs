mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use docx_template::{
    Error, FillOptions, TemplateValue as V, fill_template_values,
    images::{ImageFit, ImageValue},
    parse_values_json,
};
use image::{ExtendedColorType, ImageEncoder};
use std::collections::BTreeMap;
fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            &[255, 0, 0, 255, 0, 255, 0, 128],
            2,
            1,
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    bytes
}
fn jpeg() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95)
        .encode(&[255, 0, 0, 0, 255, 0], 2, 1, ExtendedColorType::Rgb8)
        .unwrap();
    bytes
}
fn value(bytes: Vec<u8>) -> ImageValue {
    ImageValue::from_bytes(bytes, "用户自有图片".into(), None, ImageFit::Contain).unwrap()
}
fn chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(name);
    out.extend_from_slice(data);
    let crc = crc32fast::hash(&out[4..]);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}
fn header_png(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend(chunk(b"IHDR", &ihdr));
    out.extend(chunk(b"IDAT", &[]));
    out.extend(chunk(b"IEND", &[]));
    out
}
fn reject(bytes: Vec<u8>) {
    assert!(ImageValue::from_bytes(bytes, "owned".into(), None, ImageFit::Contain).is_err());
}
fn unused(v: V, defaults: BTreeMap<String, V>) -> Result<docx_template::FillOutput, Error> {
    fill_template_values(
        &doc("<w:p/>"),
        &BTreeMap::from([("unused".into(), v)]),
        &FillOptions {
            default_values: defaults,
            ..Default::default()
        },
    )
}
fn error(result: Result<docx_template::FillOutput, Error>) -> String {
    match result {
        Ok(_) => panic!("expected image rejection"),
        Err(e) => e.to_string(),
    }
}
#[test]
fn actual_png_jpeg_and_versioned_values_round_trip_with_safe_debug() {
    for bytes in [png(), jpeg()] {
        let v = value(bytes.clone());
        assert_eq!(v.dimensions(), (2, 1));
        assert_eq!(v.verify_pixels().unwrap(), (2, 1));
        assert_eq!(v.source_sha256(), docx_template::sha256(&bytes));
        let json = serde_json::to_vec(&V::Image(v.clone())).unwrap();
        let decoded: V = serde_json::from_slice(&json).unwrap();
        assert_eq!(decoded, V::Image(v.clone()));
        assert!(!format!("{v:?}").contains("用户自有"));
        assert!(unused(decoded, BTreeMap::new()).is_ok());
    }
    let wire = serde_json::json!({"schema_version":2,"values":{"photo":{"type":"image","value":{"data_base64":STANDARD.encode(png()),"license_note":"owned","width_emu":914400,"height_emu":457200,"fit":"cover"}}}});
    let mut map = parse_values_json(&serde_json::to_vec(&wire).unwrap()).unwrap();
    let V::Image(image) = map.remove("photo").unwrap() else {
        panic!()
    };
    assert_eq!(image.extent(), Some((914400, 457200)));
    assert_eq!(image.fit(), ImageFit::Cover);
    let mut v1 = wire;
    v1["schema_version"] = 1.into();
    assert!(parse_values_json(&serde_json::to_vec(&v1).unwrap()).is_err());
}
#[test]
fn required_license_canonical_base64_and_dimensions_are_strict() {
    let encoded = STANDARD.encode(png());
    for raw in [
        format!("{{\"data_base64\":\"{encoded}\"}}"),
        format!("{{\"data_base64\":\"{encoded}\",\"license_note\":\"  \"}}"),
        format!("{{\"data_base64\":\"{encoded}\",\"license_note\":\"x\",\"license_note\":\"y\"}}"),
        format!("{{\"data_base64\":\"{encoded}\",\"license_note\":\"x\",\"unknown\":true}}"),
        format!("{{\"data_base64\":\"{encoded}\",\"license_note\":\"x\",\"width_emu\":1}}"),
        format!(
            "{{\"data_base64\":\"{encoded}\",\"license_note\":\"x\",\"width_emu\":0,\"height_emu\":1}}"
        ),
        "{\"data_base64\":\"data:image/png;base64,AAAA\",\"license_note\":\"x\"}".into(),
    ] {
        assert!(serde_json::from_str::<ImageValue>(&raw).is_err());
    }
    assert!(ImageValue::from_bytes(png(), "x".repeat(2049), None, ImageFit::Contain).is_err());
    assert!(ImageValue::from_bytes(png(), "x\u{1}".into(), None, ImageFit::Contain).is_err());
    assert!(
        ImageValue::from_bytes(png(), "x".into(), Some((100_000_001, 1)), ImageFit::Contain)
            .is_err()
    );
}
#[test]
fn png_crc_complete_framing_and_static_image_policy_are_enforced() {
    let original = png();
    let mut bad = original.clone();
    bad[29] ^= 1;
    reject(bad);
    reject(original[..original.len() - 1].to_vec());
    let mut trailing = original.clone();
    trailing.extend(b"extra");
    reject(trailing);
    let mut animated = original[..33].to_vec();
    animated.extend(chunk(b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0]));
    animated.extend(&original[33..]);
    reject(animated);
    reject(b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec());
    reject(b"GIF89a".to_vec());
    reject(header_png(9000, 1));
    reject(header_png(4001, 4000));
    reject(header_png(0, 1));
    assert!(
        ImageValue::from_bytes(
            vec![0; 4 * 1024 * 1024 + 1],
            "owned".into(),
            None,
            ImageFit::Contain
        )
        .is_err()
    );
}
#[test]
fn header_magic_is_not_a_substitute_for_pixel_stream_validation() {
    let invalid = value(header_png(2, 1));
    assert!(invalid.verify_pixels().is_err());
    assert!(error(unused(V::Image(invalid), BTreeMap::new())).contains("pixel stream"));
    let original = jpeg();
    reject(original[..original.len() - 2].to_vec());
    let mut broken = vec![0xff, 0xd8, 0xff, 0xd9];
    assert!(
        ImageValue::from_bytes(broken.clone(), "owned".into(), None, ImageFit::Contain).is_err()
    );
    broken.extend([0, 0]);
    reject(broken);
}
#[test]
fn png_metadata_is_removed_before_a_header_decoder_can_inflate_it() {
    let original = png();
    let mut bytes = original[..33].to_vec();
    bytes.extend(chunk(
        b"zTXt",
        b"private-keyword\0\0invalid compressed text",
    ));
    bytes.extend(chunk(b"iCCP", b"private-profile\0\0invalid compressed ICC"));
    bytes.extend(&original[33..]);
    let image = value(bytes);
    assert_eq!(image.verify_pixels().unwrap(), (2, 1));
}
#[test]
fn global_pixel_count_is_checked_before_decoding_unused_defaults_and_rows() {
    let incomplete = value(header_png(4000, 4000));
    let rows = V::Rows(vec![
        BTreeMap::from([("a".into(), V::Image(incomplete.clone()))]),
        BTreeMap::from([("a".into(), V::Image(incomplete.clone()))]),
    ]);
    let result = unused(
        rows,
        BTreeMap::from([("third".into(), V::Image(incomplete))]),
    );
    assert!(error(result).contains("aggregate"));
    let tiny = value(png());
    let rows = V::Rows(
        (0..257)
            .map(|_| BTreeMap::from([("a".into(), V::Image(tiny.clone()))]))
            .collect(),
    );
    assert!(error(unused(rows, BTreeMap::new())).contains("aggregate"));
}
#[test]
fn jpeg_and_png_exif_orientation_is_applied_before_use() {
    // Little-endian TIFF IFD0 orientation=6 (90 degrees clockwise).
    let exif = [
        0x49, 0x49, 0x2a, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
    ];
    let original = jpeg();
    let mut oriented = original[..2].to_vec();
    oriented.extend([0xff, 0xe1]);
    oriented.extend(((exif.len() + 8) as u16).to_be_bytes());
    oriented.extend(b"Exif\0\0");
    oriented.extend(exif);
    oriented.extend(&original[2..]);
    assert_eq!(value(oriented).verify_pixels().unwrap(), (1, 2));
    let original = png();
    let mut oriented = original[..33].to_vec();
    oriented.extend(chunk(b"eXIf", &exif));
    oriented.extend(&original[33..]);
    assert_eq!(value(oriented).verify_pixels().unwrap(), (1, 2));
}
#[test]
fn nested_rows_keep_rich_image_schema_and_reject_unknown_image_properties() {
    let raw = serde_json::json!({"rows":{"type":"rows","value":[{"inner":{"type":"rows","value":[{"photo":{"type":"image","value":{"data_base64":STANDARD.encode(png()),"license_note":"owned"}}}]}}]}});
    let map = parse_values_json(&serde_json::to_vec(&raw).unwrap()).unwrap();
    assert!(fill_template_values(&doc("<w:p/>"), &map, &FillOptions::default()).is_ok());
    let mut bad = raw;
    bad["rows"]["value"][0]["inner"]["value"][0]["photo"]["format"] = "0.00".into();
    assert!(parse_values_json(&serde_json::to_vec(&bad).unwrap()).is_err());
}

#[test]
fn concatenated_jpegs_and_fake_final_eoi_do_not_pass_complete_image_checks() {
    let first = jpeg();
    let mut concatenated = first.clone();
    concatenated.extend(jpeg());
    reject(concatenated);
    let mut trailing = first;
    trailing.extend([1, 2, 3, 0xff, 0xd9]);
    reject(trailing);
}

#[test]
fn actual_progressive_rgb_and_cmyk_jpegs_support_multiple_scans() {
    for bytes in [
        include_bytes!("fixtures/images/progressive-rgb.jpg").as_slice(),
        include_bytes!("fixtures/images/progressive-cmyk.jpg").as_slice(),
    ] {
        assert!(bytes.windows(2).filter(|w| *w == [0xff, 0xda]).count() > 1);
        let image = value(bytes.to_vec());
        assert_eq!(image.source_format(), "jpeg");
        assert_eq!(image.verify_pixels().unwrap(), (16, 8));
    }
}
