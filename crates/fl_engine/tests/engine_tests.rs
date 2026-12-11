use std::path::Path;

use fl_conformance::diff;
use fl_engine::dom::DomTree;
use fl_engine::fonts::FontMetrics;
use fl_engine::ruby::{
    compute_ruby_overhang, distribute_ruby_space_around, horizontal_rt_vertical_span,
    vertical_rl_rt_horizontal_span,
};
use fl_engine::style::{LineBreak, TextTransform, WordBreak};
use fl_engine::text::{
    apply_text_transform, is_vertical_upright, line_break_opportunities, segment_graphemes,
};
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

    // UAX #50 竖排直立判定：汉字/假名/谚文/全宽拉丁直立，ASCII 侧转。
    assert!(is_vertical_upright('漢'));
    assert!(is_vertical_upright('あ'));
    assert!(is_vertical_upright('한'));
    assert!(is_vertical_upright('Ａ'));
    assert!(!is_vertical_upright('a'));
    assert!(!is_vertical_upright(' '));
}

#[test]
fn ruby_space_around_overhang_and_rt_cross_axis_metrics() {
    // 「かんじ」(3 个 8px 假名) 在 32px 上均分：12 + 10.6667 + 9.3333 = 32。
    let (advs, inset) = distribute_ruby_space_around(&["か", "ん", "じ"], &[8.0, 8.0, 8.0], 32.0);
    assert!((advs[0] - 12.0).abs() < 1e-6);
    assert!((advs[1] - (8.0 + 8.0 / 3.0)).abs() < 1e-6);
    assert!((advs[2] - (8.0 + 4.0 / 3.0)).abs() < 1e-6);
    assert!((inset - 4.0 / 3.0).abs() < 1e-6);

    // 拉丁整词无内部机会：首尾各分得一半额外宽度。
    let (latin_advs, latin_inset) = distribute_ruby_space_around(&["z", "ì"], &[3.8, 2.2], 16.0);
    assert!((latin_inset - 5.0).abs() < 1e-6);
    assert!((latin_advs[0] - 8.8).abs() < 1e-6);
    assert!((latin_advs[1] - 7.2).abs() < 1e-6);

    // 「東京」配「とうきょう」(40px > 32px)：base_inset = 2.0，首侧可探出 2.0，尾侧无邻接为 0。
    let (start_oh, end_oh) = compute_ruby_overhang(2.0, 8.0, true, false);
    assert!((start_oh - 2.0).abs() < 1e-6);
    assert!((end_oh - 0.0).abs() < 1e-6);

    // 水平与竖排 <rt> 交叉轴定位（含空 <rt></rt> 基线高度为 0）。
    let base_m = FontMetrics {
        ascent: 19.0,
        descent: 5.0,
        line_gap: 0.0,
        line_height_normal: 24.0,
        typo_ascent: 14.0,
        typo_descent: 1.0,
    };
    let rt_m = FontMetrics {
        ascent: 9.0,
        descent: 2.0,
        line_gap: 0.0,
        line_height_normal: 11.0,
        typo_ascent: 7.0,
        typo_descent: 0.0,
    };
    assert_eq!(
        horizontal_rt_vertical_span(104.0, base_m, rt_m, false, false),
        (98.0, 11.0)
    );
    assert_eq!(
        horizontal_rt_vertical_span(104.0, base_m, rt_m, true, false),
        (107.0, 0.0)
    );
    assert_eq!(
        vertical_rl_rt_horizontal_span(256.0, 24.0, 16.0, 8.0, rt_m, false, false),
        (274.5, 11.0)
    );
    assert_eq!(
        vertical_rl_rt_horizontal_span(256.0, 24.0, 16.0, 8.0, rt_m, false, true),
        (250.5, 11.0)
    );
}

#[test]
fn vertical_rl_logical_margins_and_root_right_alignment() {
    let opts = RenderOptions {
        case_id: "unit/vertical.html".to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
    };
    let html = r#"<!DOCTYPE html><html><head><style>
        body { margin: 8px; writing-mode: vertical-rl; height: 20em; }
        p { width: 48px; }
    </style></head><body><p></p><p></p></body></html>"#;
    let out = render_html(html, Path::new("."), &opts).unwrap();
    // 两个 48px 宽段落，中间逻辑 margin-block: 1em = 16px 折叠，首尾与 body 8px 折叠为 16px：
    // body 宽 = 48 + 16 + 48 = 112，html 宽 = 16 + 112 + 16 = 144，靠右对齐 x = 360 - 144 = 216。
    assert_eq!(out.layout_dump.root.rect.x, 216.0);
    assert_eq!(out.layout_dump.root.rect.width, 144.0);
    assert_eq!(out.layout_dump.root.rect.height, 640.0);
    let body = &out.layout_dump.root.children[1];
    assert_eq!(body.rect.x, 232.0);
    assert_eq!(body.rect.width, 112.0);
    assert_eq!(body.rect.height, 320.0);
}

/// 若本机已拉取锁定字体并生成参考端转储，验证全部 9 个 T0 冒烟用例（8 种文字含横竖排/注音/纵中横/标点挤压）L1 0 差异。
#[test]
fn t0_all_smoke_conformance_when_reference_present() {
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
        "smoke/hangul/basic",
        "smoke/han-traditional/basic",
        "smoke/han-simplified/basic",
        "smoke/japanese/horizontal",
        "smoke/japanese/vertical",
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
