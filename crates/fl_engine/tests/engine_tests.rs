use std::path::Path;

use fl_conformance::diff;
use fl_engine::dom::DomTree;
use fl_engine::style::{LineBreak, TextTransform, WordBreak};
use fl_engine::text::{apply_text_transform, line_break_opportunities, segment_graphemes};
use fl_engine::{render_file, render_html, RenderOptions};
use fl_tree::LayoutDump;

#[test]
fn html5_parser_preserves_paths_entities_and_implicit_structure() {
    let dom = DomTree::parse("<!DOCTYPE html><html lang='de'><p>Donau&shy;dampf</p></html>");
    let root = dom.document_element().expect("应自动存在 html 根");
    assert_eq!(dom.tag_name(root), Some("html"));
    assert_eq!(dom.effective_lang(root).as_deref(), Some("de"));

    let opts = RenderOptions {
        case_id: "unit/basic.html".to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
    };
    let out = render_html(
        "<!DOCTYPE html><html><head><title>T</title></head><body><p>Hello</p></body></html>",
        Path::new("."),
        &opts,
    )
    .unwrap();
    let roundtrip = LayoutDump::from_json(&out.layout_dump.to_json()).unwrap();
    assert_eq!(roundtrip, out.layout_dump);
    assert_eq!(out.layout_dump.root.tag, "html");
    assert_eq!(out.layout_dump.root.children[0].tag, "head");
    assert_eq!(out.layout_dump.root.children[1].tag, "body");
    assert!(out.layout_dump.root.children[0].texts.is_empty());
}

#[test]
fn text_graphemes_utf16_turkish_transform_and_thai_dictionary_break() {
    // Emoji 占 2 个 UTF-16 code units，后面字符偏移应为 2。
    let clusters = segment_graphemes("😀a");
    assert_eq!(clusters.len(), 2);
    assert_eq!(clusters[0].utf16_offset, 0);
    assert_eq!(clusters[1].utf16_offset, 2);

    // 土耳其语大小写规则：i -> İ
    assert_eq!(
        apply_text_transform("istanbul ılık", TextTransform::Uppercase, Some("tr")),
        "İSTANBUL ILIK"
    );

    // 泰文无空格词典断行：应产出多处词间断点。
    let thai = "ภาษาไทยเขียนติดกันโดยไม่มีช่องว่างระหว่างคำ";
    let breaks = line_break_opportunities(thai, LineBreak::Normal, WordBreak::Normal);
    assert!(
        breaks.len() >= 6,
        "ICU4X 泰文词典断行应产生多处词边界，实际仅 {} 处",
        breaks.len()
    );
}

/// 若本机已拉取锁定字体并生成参考端转储（不含 <head> 注入污染），验证 4 个横排 T0 冒烟用例 L1 0 差异。
#[test]
fn t0_horizontal_smoke_conformance_when_reference_present() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fonts_dir = repo_root.join("conformance/fonts/files");
    let ref_root = repo_root.join("conformance/out/reference");
    if !fonts_dir.exists() || !ref_root.exists() {
        return;
    }

    let opts = RenderOptions {
        case_id: String::new(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
    };
    let variant = opts.variant_id();

    for case in [
        "smoke/latin/basic",
        "smoke/cyrillic/basic",
        "smoke/arabic/basic",
        "smoke/thai/basic",
    ] {
        let ref_path = ref_root.join(case).join(format!("{variant}.json"));
        if !ref_path.exists() {
            continue;
        }
        let ref_dump = LayoutDump::from_json(&std::fs::read_to_string(&ref_path).unwrap()).unwrap();
        let mut case_opts = opts.clone();
        case_opts.case_id = format!("{case}.html");
        let html_path = repo_root
            .join("conformance/corpus")
            .join(format!("{case}.html"));
        let out = render_file(&html_path, &case_opts).unwrap();
        assert!(!out.display_list.items.is_empty());

        let mismatches: Vec<_> = diff::compare(&ref_dump, &out.layout_dump, diff::DEFAULT_TOLERANCE)
            .into_iter()
            .filter(|m| !matches!(m, diff::Mismatch::Tag { path, .. } | diff::Mismatch::MissingChild { path, .. } if path.starts_with('0')))
            .collect();
        assert!(
            mismatches.is_empty(),
            "{case} 存在 {} 处 L1 不一致：{:?}",
            mismatches.len(),
            &mismatches[..mismatches.len().min(5)]
        );
    }
}
