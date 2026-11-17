mod common;
use common::*;
use docx_template::{
    FillOptions, TemplateValue as V, analyze_template, fill_template_values,
    images::{ImageFit, ImagePartKind, ImageValue},
};
use image::{ExtendedColorType, ImageEncoder};
use std::collections::{BTreeMap, BTreeSet};
const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const IMAGE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
fn png(color: [u8; 4]) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&color.repeat(8), 4, 2, ExtendedColorType::Rgba8)
        .unwrap();
    bytes
}
fn image(color: [u8; 4], extent: Option<(u64, u64)>) -> V {
    V::Image(
        ImageValue::from_bytes(
            png(color),
            "用户自有，限定本次报告".into(),
            extent,
            ImageFit::Contain,
        )
        .unwrap(),
    )
}
fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{}</w:t></w:r></w:p>", escape(text))
}
fn picture(layout: &str, wrap: &str) -> String {
    let attrs = if layout == "anchor" {
        " behindDoc='1' relativeHeight='12' simplePos='0' locked='0' layoutInCell='1' allowOverlap='1'"
    } else {
        ""
    };
    let position = if layout == "anchor" {
        "<wp:simplePos x='0' y='0'/><wp:positionH relativeFrom='column'><wp:posOffset>100</wp:posOffset></wp:positionH><wp:positionV relativeFrom='paragraph'><wp:posOffset>200</wp:posOffset></wp:positionV>"
    } else {
        ""
    };
    format!(
        "<w:sdt><w:sdtPr><w:alias w:val='photo'/><w:id w:val='30'/><w:picture/><w:showingPlcHdr/></w:sdtPr><w:sdtContent><w:p><w:pPr><w:pStyle w:val='Body'/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:drawing xmlns:wp='{WP}' xmlns:a='{A}' xmlns:pic='{PIC}' xmlns:r='{R}'><wp:{layout}{attrs}>{position}<wp:extent cx='1828800' cy='914400'/>{wrap}<wp:docPr id='7' name='original' descr='original-alt'/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri='{PIC}'><pic:pic><pic:nvPicPr><pic:cNvPr id='8' name='original.png'/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed='rId1'/><a:srcRect l='12500' t='0' r='0' b='0'/><a:stretch><a:fillRect l='1000'/></a:stretch></pic:blipFill><pic:spPr><a:xfrm rot='2700000' flipH='1'><a:off x='0' y='0'/><a:ext cx='914400' cy='914400'/></a:xfrm><a:prstGeom prst='rect'><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:{layout}></w:drawing></w:r></w:p></w:sdtContent></w:sdt>"
    )
}
fn source(body: &str) -> BTreeMap<String, Vec<u8>> {
    let mut m = parts(body);
    let ct = String::from_utf8(m["[Content_Types].xml"].clone())
        .unwrap()
        .replace(
            "</Types>",
            "<Override PartName='/word/media/original.png' ContentType='image/png'/></Types>",
        );
    m.insert("[Content_Types].xml".into(), ct.into_bytes());
    m.insert("word/_rels/document.xml.rels".into(),format!("<Relationships xmlns='{REL}'><!--preserve--><Relationship Id='rId1' Type='{IMAGE_REL}' Target='media/original.png'/><Relationship Id='rId4' Type='http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink' Target='https://example.invalid/' TargetMode='External'/></Relationships>").into_bytes());
    m.insert("word/media/original.png".into(), png([0, 0, 255, 255]));
    m
}
fn run(
    parts: &BTreeMap<String, Vec<u8>>,
    values: BTreeMap<String, V>,
) -> docx_template::FillOutput {
    fill_template_values(&archive(parts), &values, &FillOptions::default()).unwrap()
}
fn drawing_ids(m: &BTreeMap<String, Vec<u8>>) -> Vec<u32> {
    let mut ids = Vec::new();
    for (name, bytes) in m {
        if !name.ends_with(".xml") {
            continue;
        }
        let Ok(xml) = std::str::from_utf8(bytes) else {
            continue;
        };
        let doc = roxmltree::Document::parse(xml).unwrap();
        for n in doc
            .descendants()
            .filter(|n| n.tag_name().name() == "docPr" || n.tag_name().name() == "cNvPr")
        {
            ids.push(n.attribute("id").unwrap().parse().unwrap());
        }
    }
    ids
}
fn xml_nodes(bytes: &[u8], ns: &str, name: &str) -> Vec<String> {
    let s = std::str::from_utf8(bytes).unwrap();
    let d = roxmltree::Document::parse(s).unwrap();
    d.descendants()
        .filter(|n| n.has_tag_name((ns, name)))
        .map(|n| s[n.range()].to_owned())
        .collect()
}
fn verify_bindings(parts: &BTreeMap<String, Vec<u8>>, result: &docx_template::FillOutput) {
    for fill in &result.report.filled {
        if let Some(image) = &fill.image {
            let bytes = &parts[&image.media_part];
            assert_eq!(docx_template::sha256(bytes), image.normalized_sha256);
            let decoded = image::load_from_memory(bytes).unwrap();
            assert_eq!((decoded.width(), decoded.height()), image.image_pixels);
            let rels = roxmltree::Document::parse(
                std::str::from_utf8(&parts[&image.relationship_part]).unwrap(),
            )
            .unwrap();
            let r = rels
                .descendants()
                .find(|n| n.attribute("Id") == Some(&image.relationship_id))
                .unwrap();
            assert_eq!(r.attribute("Type"), Some(IMAGE_REL));
            assert_eq!(
                r.attribute("Target"),
                image.media_part.strip_prefix("word/")
            );
        }
    }
}
#[test]
fn cross_run_cdata_text_image_keeps_surrounding_text_and_readonly_parts() {
    let body = "<w:p><w:pPr><w:pStyle w:val='Body'/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t><![CDATA[before {{ph]]></w:t></w:r><w:r><w:t>oto}} after</w:t></w:r></w:p>";
    let original = source(body);
    let before = archive(&original);
    let result = run(
        &original,
        BTreeMap::from([(
            "photo".into(),
            image([255, 0, 0, 255], Some((914400, 914400))),
        )]),
    );
    let after = unzip(result.bytes.as_ref().unwrap());
    assert_eq!(visible(&after["word/document.xml"]), "before  after");
    assert_eq!(
        xml_nodes(&after["word/document.xml"], WP, "inline").len(),
        1
    );
    assert_eq!(result.report.schema_version, 4);
    assert_eq!(
        result.report.filled[0].image.as_ref().unwrap().license_note,
        "用户自有，限定本次报告"
    );
    verify_bindings(&after, &result);
    for (name, bytes) in &original {
        if !matches!(
            name.as_str(),
            "word/document.xml" | "word/_rels/document.xml.rels" | "[Content_Types].xml"
        ) {
            assert_eq!(after[name], *bytes);
        }
    }
    assert_eq!(archive(&original), before);
    assert_eq!(
        xml_nodes(&after["word/document.xml"], W, "pPr"),
        xml_nodes(&original["word/document.xml"], W, "pPr")
    );
    assert_eq!(
        xml_nodes(&after["word/document.xml"], W, "rPr"),
        xml_nodes(&original["word/document.xml"], W, "rPr")
    );
}
#[test]
fn inline_and_all_anchor_wrap_modes_keep_extent_position_and_properties() {
    for (layout, wrap) in [
        ("inline", ""),
        ("anchor", "<wp:wrapNone/>"),
        ("anchor", "<wp:wrapSquare wrapText='bothSides'/>"),
        ("anchor", "<wp:wrapTopAndBottom/>"),
        (
            "anchor",
            "<wp:wrapTight wrapText='bothSides'><wp:wrapPolygon edited='0'><wp:start x='0' y='0'/><wp:lineTo x='1' y='1'/></wp:wrapPolygon></wp:wrapTight>",
        ),
        (
            "anchor",
            "<wp:wrapThrough wrapText='bothSides'><wp:wrapPolygon edited='0'><wp:start x='0' y='0'/><wp:lineTo x='1' y='1'/></wp:wrapPolygon></wp:wrapThrough>",
        ),
    ] {
        let original = source(&picture(layout, wrap));
        let analyzed = analyze_template(&archive(&original), &FillOptions::default()).unwrap();
        assert!(analyzed.defects.is_empty(), "{:?}", analyzed.defects);
        assert_eq!(analyzed.schema_version, 4);
        let meta = analyzed.tags[0]
            .sdt
            .as_ref()
            .unwrap()
            .picture
            .as_ref()
            .unwrap();
        assert_eq!(meta.layout, layout);
        assert_eq!(meta.extent_emu, (1828800, 914400));
        assert_eq!(meta.picture_extent_emu, (914400, 914400));
        let result = run(
            &original,
            BTreeMap::from([("photo".into(), image([255, 0, 0, 255], None))]),
        );
        let after = unzip(result.bytes.as_ref().unwrap());
        verify_bindings(&after, &result);
        for (ns, tag) in [
            (WP, "extent"),
            (A, "xfrm"),
            (WP, "positionH"),
            (WP, "positionV"),
            (WP, "wrapNone"),
            (WP, "wrapSquare"),
            (WP, "wrapTopAndBottom"),
            (WP, "wrapTight"),
            (WP, "wrapThrough"),
        ] {
            assert_eq!(
                xml_nodes(&original["word/document.xml"], ns, tag),
                xml_nodes(&after["word/document.xml"], ns, tag),
                "{tag}"
            );
        }
        let text = std::str::from_utf8(&after["word/document.xml"]).unwrap();
        assert!(!text.contains("showingPlcHdr"));
        if layout == "anchor" {
            assert!(text.contains("behindDoc='1' relativeHeight='12' simplePos='0' locked='0' layoutInCell='1' allowOverlap='1'"));
        }
        assert!(result.report.filled[0].image.as_ref().unwrap().crop_reset);
        for tag in ["srcRect", "fillRect"] {
            for rect in xml_nodes(&after["word/document.xml"], A, tag) {
                assert!(rect.contains("l=\"0\" t=\"0\" r=\"0\" b=\"0\""));
            }
        }
        assert_eq!(
            after["word/media/original.png"],
            original["word/media/original.png"]
        );
        let ids = drawing_ids(&after);
        assert_eq!(ids.len(), 2);
        assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 2);
        assert!(!ids.contains(&7) && !ids.contains(&8));
    }
}
#[test]
fn identical_images_across_header_and_document_use_local_relationships() {
    let mut original = source(&p("{{photo}}"));
    original.insert(
        "word/header1.xml".into(),
        format!("<w:hdr xmlns:w='{W}'>{}</w:hdr>", p("{{photo}}")).into_bytes(),
    );
    let result = run(
        &original,
        BTreeMap::from([(
            "photo".into(),
            image([0, 255, 0, 128], Some((914400, 914400))),
        )]),
    );
    let out = unzip(result.bytes.as_ref().unwrap());
    verify_bindings(&out, &result);
    assert_eq!(
        result
            .report
            .image_package_changes
            .iter()
            .filter(|p| p.kind == ImagePartKind::Media)
            .count(),
        1
    );
    assert!(out.contains_key("word/_rels/header1.xml.rels"));
    let a = result.report.filled[0].image.as_ref().unwrap();
    let b = result.report.filled[1].image.as_ref().unwrap();
    assert_eq!(a.media_part, b.media_part);
    assert_ne!(a.relationship_part, b.relationship_part);
    let ids = drawing_ids(&out);
    assert_eq!(ids.len(), 4);
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 4);
}
#[test]
fn missing_unused_empty_and_false_images_never_add_media_or_relationships() {
    let original = source(&picture("inline", ""));
    let missing = run(&original, BTreeMap::new());
    assert_eq!(unzip(missing.bytes.as_ref().unwrap()), original);
    assert!(missing.report.image_package_changes.is_empty());
    assert_eq!(missing.report.unfilled.len(), 1);
    let table = format!(
        "<w:tbl><w:tblGrid><w:gridCol w:w='2000'/></w:tblGrid><w:tr><w:tc>{}<w:p/></w:tc></w:tr></w:tbl>",
        picture("inline", "")
    );
    let original = source(&(p("{{#if flag}}") + &table + &p("{{/if}}")));
    let skipped = run(
        &original,
        BTreeMap::from([
            ("flag".into(), V::Bool(false)),
            ("photo".into(), image([255, 0, 0, 255], None)),
        ]),
    );
    assert!(skipped.report.image_package_changes.is_empty());
    let out = unzip(skipped.bytes.as_ref().unwrap());
    assert_eq!(
        out.keys().collect::<Vec<_>>(),
        original.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        out["word/_rels/document.xml.rels"],
        original["word/_rels/document.xml.rels"]
    );
    let ordinary = source(&p("text"));
    let unused = run(
        &ordinary,
        BTreeMap::from([("photo".into(), image([255, 0, 0, 255], Some((1, 1))))]),
    );
    assert!(unused.report.image_package_changes.is_empty());
    assert_eq!(unzip(unused.bytes.as_ref().unwrap()), ordinary);
}
#[test]
fn row_scopes_and_shared_ids_integrate_with_image_deduplication() {
    let body = [p("{{#each rows}}"), p("{{photo}} {{name}}"), p("{{/each}}")].concat();
    let original = source(&body);
    let same = image([255, 0, 0, 255], Some((914400, 914400)));
    let rows = V::Rows(vec![
        BTreeMap::from([
            ("photo".into(), same.clone()),
            ("name".into(), V::Text("A".into())),
        ]),
        BTreeMap::from([("photo".into(), same), ("name".into(), V::Text("B".into()))]),
    ]);
    let result = run(&original, BTreeMap::from([("rows".into(), rows)]));
    let out = unzip(result.bytes.as_ref().unwrap());
    verify_bindings(&out, &result);
    assert_eq!(visible(&out["word/document.xml"]), " A B");
    assert_eq!(
        result
            .report
            .filled
            .iter()
            .filter(|t| t.image.is_some())
            .count(),
        2
    );
    assert!(
        result
            .report
            .filled
            .iter()
            .any(|t| t.image.is_some() && t.block_path == [1])
    );
    assert_eq!(
        result
            .report
            .image_package_changes
            .iter()
            .filter(|p| p.kind == ImagePartKind::Media)
            .count(),
        1
    );
    let ids = drawing_ids(&out);
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 4);
}
#[test]
fn bad_picture_geometry_and_package_references_are_analysis_defects() {
    let base = picture("inline", "");
    for body in [
        base.replace("r:embed='rId1'", "r:link='rId1'"),
        base.replace("cx='1828800'", "cx='0'"),
        base.replace("<w:picture/>", "<w:picture/><w:text/>"),
        base.replace(
            "<a:blip r:embed='rId1'/>",
            "<a:blip r:embed='rId1'><a:extLst><a:blip r:embed='rId1'/></a:extLst></a:blip>",
        ),
    ] {
        let analysis = analyze_template(&archive(&source(&body)), &FillOptions::default()).unwrap();
        assert!(!analysis.defects.is_empty());
    }
    for defect in [
        "missing-media",
        "external",
        "wrong-type",
        "duplicate-id",
        "wrong-mime",
    ] {
        let mut original = source(&base);
        match defect {
            "missing-media" => {
                original.remove("word/media/original.png");
            }
            "external" => {
                let text = String::from_utf8(original["word/_rels/document.xml.rels"].clone())
                    .unwrap()
                    .replace(
                        "Target='media/original.png'",
                        "Target='https://example.invalid/p.png' TargetMode='External'",
                    );
                original.insert("word/_rels/document.xml.rels".into(), text.into_bytes());
            }
            "wrong-type" => {
                let text = String::from_utf8(original["word/_rels/document.xml.rels"].clone())
                    .unwrap()
                    .replace(IMAGE_REL, "not-an-image");
                original.insert("word/_rels/document.xml.rels".into(), text.into_bytes());
            }
            "duplicate-id" => {
                let text = String::from_utf8(original["word/_rels/document.xml.rels"].clone())
                    .unwrap()
                    .replace("Id='rId4'", "Id='rId1'");
                original.insert("word/_rels/document.xml.rels".into(), text.into_bytes());
            }
            _ => {
                let text = String::from_utf8(original["[Content_Types].xml"].clone())
                    .unwrap()
                    .replace("ContentType='image/png'", "ContentType='application/xml'");
                original.insert("[Content_Types].xml".into(), text.into_bytes());
            }
        }
        let data = archive(&original);
        if defect == "duplicate-id" {
            assert!(matches!(
                docx_template::Package::read(&data, &docx_template::Limits::default()),
                Err(docx_template::Error::Security {
                    code: "OPC_RELATIONSHIP",
                    ..
                })
            ));
            continue;
        }
        let a = analyze_template(&data, &FillOptions::default()).unwrap();
        assert!(!a.defects.is_empty(), "{defect}");
        assert!(fill_template_values(&data, &BTreeMap::new(), &FillOptions::default()).is_err());
    }
}
#[test]
fn tile_resets_to_stretch_and_conflicting_sdt_sizes_fail() {
    let original = source(&picture("inline", "").replace(
        "<a:stretch><a:fillRect l='1000'/></a:stretch>",
        "<a:tile tx='100' ty='100'/>",
    ));
    let result = run(
        &original,
        BTreeMap::from([("photo".into(), image([255, 0, 0, 255], None))]),
    );
    let out = unzip(result.bytes.as_ref().unwrap());
    assert!(xml_nodes(&out["word/document.xml"], A, "tile").is_empty());
    assert_eq!(xml_nodes(&out["word/document.xml"], A, "stretch").len(), 1);
    assert!(
        fill_template_values(
            &archive(&original),
            &BTreeMap::from([("photo".into(), image([255, 0, 0, 255], Some((1, 1))))]),
            &FillOptions::default()
        )
        .is_err()
    );
}
#[test]
fn dry_run_performs_real_image_and_package_validation_without_output() {
    let original = source(&p("{{photo}}"));
    let options = FillOptions {
        dry_run: true,
        ..Default::default()
    };
    let values = BTreeMap::from([(
        "photo".into(),
        image([255, 0, 0, 255], Some((914400, 914400))),
    )]);
    let result = fill_template_values(&archive(&original), &values, &options).unwrap();
    assert!(result.bytes.is_none());
    assert_eq!(result.report.filled.len(), 1);
    assert!(!result.report.image_package_changes.is_empty());
    let mut limited = FillOptions::default();
    limited.limits.max_parts = original.len();
    assert!(fill_template_values(&archive(&original), &values, &limited).is_err());
    assert!(
        fill_template_values(
            &archive(&source(&p("{{photo}}"))),
            &BTreeMap::from([("photo".into(), image([1, 2, 3, 255], None))]),
            &FillOptions::default()
        )
        .is_err()
    );
}

#[test]
fn picture_sdts_in_row_loops_keep_per_occurrence_licenses_and_unique_control_ids() {
    let body = format!(
        "<w:tbl><w:tblGrid><w:gridCol w:w='2000'/><w:gridCol w:w='2000'/></w:tblGrid><w:tr><w:tc>{}</w:tc><w:tc>{}<w:p/></w:tc></w:tr><w:tr><w:tc>{}</w:tc><w:tc>{}</w:tc></w:tr></w:tbl>",
        p("{{#each rows}}"),
        picture("inline", ""),
        p("end"),
        p("{{/each}}")
    );
    let original = source(&body);
    let a = V::Image(
        ImageValue::from_bytes(
            png([255, 0, 0, 255]),
            "license A".into(),
            None,
            ImageFit::Contain,
        )
        .unwrap(),
    );
    let b = V::Image(
        ImageValue::from_bytes(
            png([255, 0, 0, 255]),
            "license B".into(),
            None,
            ImageFit::Contain,
        )
        .unwrap(),
    );
    let rows = V::Rows(vec![
        BTreeMap::from([("photo".into(), a)]),
        BTreeMap::from([("photo".into(), b)]),
    ]);
    let result = run(&original, BTreeMap::from([("rows".into(), rows)]));
    let out = unzip(result.bytes.as_ref().unwrap());
    verify_bindings(&out, &result);
    let notes = result
        .report
        .filled
        .iter()
        .filter_map(|t| t.image.as_ref().map(|i| i.license_note.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(notes, ["license A", "license B"]);
    assert_eq!(
        result
            .report
            .image_package_changes
            .iter()
            .filter(|p| p.kind == ImagePartKind::Media)
            .count(),
        1
    );
    let ids = drawing_ids(&out);
    assert_eq!(ids.len(), 4);
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 4);
    let xml = roxmltree::Document::parse(std::str::from_utf8(&out["word/document.xml"]).unwrap())
        .unwrap();
    let control_ids = xml
        .descendants()
        .filter(|n| n.has_tag_name((W, "id")))
        .map(|n| n.attribute((W, "val")).unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(control_ids.len(), 2);
}
#[test]
fn empty_each_has_no_media_side_effect_and_text_image_cannot_change_text_sdt_type() {
    let original = source(&(p("{{#each rows}}") + &p("{{photo}}") + &p("{{/each}}")));
    let result = run(
        &original,
        BTreeMap::from([
            ("rows".into(), V::Rows(Vec::new())),
            (
                "photo".into(),
                image([1, 2, 3, 255], Some((914400, 914400))),
            ),
        ]),
    );
    let out = unzip(result.bytes.as_ref().unwrap());
    assert!(result.report.image_package_changes.is_empty());
    assert_eq!(out["[Content_Types].xml"], original["[Content_Types].xml"]);
    let original = source(
        "<w:p><w:sdt><w:sdtPr><w:text/></w:sdtPr><w:sdtContent><w:r><w:t>{{photo}}</w:t></w:r></w:sdtContent></w:sdt></w:p>",
    );
    assert!(
        fill_template_values(
            &archive(&original),
            &BTreeMap::from([(
                "photo".into(),
                image([1, 2, 3, 255], Some((914400, 914400)))
            )]),
            &FillOptions::default()
        )
        .is_err()
    );
}

#[test]
fn new_story_relationships_are_typed_even_when_original_used_only_overrides() {
    let mut original = source(&p("body"));
    original.insert(
        "word/header1.xml".into(),
        format!("<w:hdr xmlns:w='{W}'>{}</w:hdr>", p("{{photo}}")).into_bytes(),
    );
    let ct=String::from_utf8(original["[Content_Types].xml"].clone()).unwrap().replace("<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>","");
    let ct=ct.replace("</Types>","<Override PartName='/_rels/.rels' ContentType='application/vnd.openxmlformats-package.relationships+xml'/><Override PartName='/word/_rels/document.xml.rels' ContentType='application/vnd.openxmlformats-package.relationships+xml'/><Override PartName='/word/header1.xml' ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml'/></Types>");
    original.insert("[Content_Types].xml".into(), ct.into_bytes());
    let result = run(
        &original,
        BTreeMap::from([(
            "photo".into(),
            image([1, 2, 3, 255], Some((914400, 914400))),
        )]),
    );
    let out = unzip(result.bytes.as_ref().unwrap());
    let ct = std::str::from_utf8(&out["[Content_Types].xml"]).unwrap();
    assert!(ct.contains("Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\""));
}
#[test]
fn new_image_does_not_activate_old_dangling_relationship_references() {
    let mut original = source(&p("{{photo}}"));
    let xml=String::from_utf8(original["word/document.xml"].clone()).unwrap().replace("</w:body>",&format!("<w:p><w:hyperlink xmlns:r='{R}' r:id='rId2'><w:r><w:t>old unresolved link</w:t></w:r></w:hyperlink></w:p></w:body>"));
    original.insert("word/document.xml".into(), xml.into_bytes());
    let result = run(
        &original,
        BTreeMap::from([(
            "photo".into(),
            image([1, 2, 3, 255], Some((914400, 914400))),
        )]),
    );
    assert_ne!(
        result.report.filled[0]
            .image
            .as_ref()
            .unwrap()
            .relationship_id,
        "rId2"
    );
    let out = unzip(result.bytes.as_ref().unwrap());
    let rels = std::str::from_utf8(&out["word/_rels/document.xml.rels"]).unwrap();
    assert!(!rels.contains("Id=\"rId2\""));
    assert_eq!(
        xml_nodes(&original["word/document.xml"], W, "hyperlink"),
        xml_nodes(&out["word/document.xml"], W, "hyperlink")
    );
}

#[test]
fn already_zero_crop_nodes_remain_byte_identical() {
    let original = source(
        &picture("inline", "")
            .replace("l='12500'", "l='0'")
            .replace("<a:fillRect l='1000'/>", "<a:fillRect/>"),
    );
    let result = run(
        &original,
        BTreeMap::from([("photo".into(), image([1, 2, 3, 255], None))]),
    );
    let out = unzip(result.bytes.as_ref().unwrap());
    for name in ["srcRect", "fillRect"] {
        assert_eq!(
            xml_nodes(&original["word/document.xml"], A, name),
            xml_nodes(&out["word/document.xml"], A, name)
        );
    }
    assert!(!result.report.filled[0].image.as_ref().unwrap().crop_reset);
}
