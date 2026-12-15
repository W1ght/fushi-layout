//! 注音几何和绘制的回归测试。锁定字体通过与其他引擎测试相同的环境准备。
use fl_engine::{display_list::DisplayItem, render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "ruby-nested.html".to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 20.,
        line_height: "1.5".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

#[test]
#[ignore = "需要锁定的日文字体"]
fn nested_spans_are_bounded_by_their_own_ruby_layer() {
    for (writing, dimension) in [("horizontal-tb", false), ("vertical-rl", true)] {
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{{font-family:var(--fl-font-japanese);writing-mode:{writing}}}</style>
        <body><span><ruby><span><span>漢</span></span>字<rt><span>かん</span>じ</rt></ruby></span>後</body></html>"#
        );
        let frame = render_html(
            &html,
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
            &options(),
        )
        .unwrap();
        let outer = &frame.layout_dump.root.children[1].children[0];
        let ruby = &outer.children[0];
        let base = &ruby.children[0];
        let rt = &ruby.children[1];
        let kana = &rt.children[0];
        assert_eq!(outer.rect, ruby.rect);
        assert_eq!(base.rect, base.children[0].rect);
        assert_eq!(base.rect, base.children[0].texts[0].clusters[0].rects[0]);
        assert!(kana.rect.height > 0. && kana.rect.width > 0.);
        if dimension {
            assert_eq!(kana.rect.x, rt.rect.x);
            assert!(kana.rect.x > base.rect.x);
            assert!(kana.rect.height < rt.rect.height);
        } else {
            assert_eq!(kana.rect.y, rt.rect.y);
            assert!(kana.rect.y < base.rect.y);
            assert!(kana.rect.width < rt.rect.width);
        }
        let count = frame
            .display_list
            .items
            .iter()
            .filter_map(|item| {
                if let DisplayItem::GlyphRun { glyphs, .. } = item {
                    Some(glyphs.len())
                } else {
                    None
                }
            })
            .sum::<usize>();
        assert_eq!(count, 6, "基文、注音及同行普通文本各绘制一次");
    }
}

#[test]
fn ruby_align_is_inherited_and_overridable() {
    use fl_engine::{
        dom::DomTree,
        fonts::FontRegistry,
        style::{load_document_styles, RubyAlign},
    };
    let dom=DomTree::parse("<style>ruby{ruby-align:center}rt:last-child{ruby-align:space-between}</style><ruby>灯<rt>とう</rt>台<rt>だい</rt></ruby>");
    let styles = load_document_styles(&dom, Path::new("."), None, &mut FontRegistry::new())
        .unwrap()
        .compute_tree_with_viewport(&dom, 360., 640.);
    let mut rt = styles
        .iter()
        .filter_map(|(&id, s)| (dom.tag_name(id) == Some("rt")).then_some(s.ruby_align));
    assert_eq!(rt.next(), Some(RubyAlign::Center));
    assert_eq!(rt.next(), Some(RubyAlign::SpaceBetween));
}

#[test]
#[ignore = "需要锁定的拉丁字体"]
fn latin_ruby_uses_normalized_typographic_metrics() {
    let html = r#"<!doctype html><link rel="stylesheet" href="fonts.css">
      <style>body {font-family:var(--fl-font-latin);font-size:64px;line-height:5}</style>
      <body>a<ruby>b<rt>c</rt></ruby>d</body>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
        &options(),
    )
    .unwrap();
    let ruby = &frame.layout_dump.root.children[1].children[0];
    let rt = &ruby.children[0];
    assert_eq!(ruby.rect.y - rt.rect.y, 24.);
}

#[test]
#[ignore = "需要锁定的日文字体"]
fn top_padding_reserves_room_for_annotation() {
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
      <style>body{margin:0;font-family:var(--fl-font-japanese)}div{padding-top:16px}</style>
      <body><div><ruby>木<rt>き</rt></ruby></div></body>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
        &options(),
    )
    .unwrap();
    let div = &frame.layout_dump.root.children[1].children[0];
    assert_eq!(div.children[0].rect.y - div.rect.y, 16.);
    assert_eq!(div.rect.height, 46.);
}

#[test]
#[ignore = "需要锁定的日文字体"]
fn fractional_size_uses_a_shared_rounded_em() {
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
      <style>body{font-family:var(--fl-font-japanese);font-size:16.8px}</style>
      <body><ruby>灯<rt>とう</rt></ruby></body></html>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
        &options(),
    )
    .unwrap();
    let ruby = &frame.layout_dump.root.children[1].children[0];
    assert_eq!(ruby.rect.y - ruby.children[0].rect.y, 7.);
}

#[test]
#[ignore = "需要锁定的日文字体"]
fn short_grouped_ruby_moves_as_a_whole() {
    // 基文 3 个字形、注音 5 个字形，属于 Blink `IsMonolithicRuby` 的整块：整列移到下一行，不在柱内断开。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
      <style>body{font-family:var(--fl-font-japanese);width:4em}</style>
      <body>海風<ruby>川山林<rt>a b c</rt></ruby></body></html>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
        &options(),
    )
    .unwrap();
    let body = &frame.layout_dump.root.children[1];
    let ruby = &body.children[0];
    let bases = &ruby.texts[0].clusters;
    assert!(body.texts[0].clusters[0].rects[0].y < bases[0].rects[0].y);
    assert_eq!(bases[0].rects[0].y, bases[2].rects[0].y);
    let reading = &ruby.children[0].texts[0].clusters;
    assert!(reading.iter().all(|c| c.rects.len() == 1));
}

#[test]
#[ignore = "需要锁定的日文字体"]
fn grouped_ruby_wraps_at_shared_opportunities() {
    // 注音 11 个字形，超过 Blink `IsMonolithicRuby` 的 8 字形上限，可在柱内断开。
    // Chrome：「川山 / aaa」留在首行，「林 / bbb ccc」折到第二行。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
      <style>body{font-family:var(--fl-font-japanese);width:4em}</style>
      <body>海風<ruby>川山林<rt>aaa bbb ccc</rt></ruby></body></html>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
        &options(),
    )
    .unwrap();
    let ruby = &frame.layout_dump.root.children[1].children[0];
    let bases = &ruby.texts[0].clusters;
    let rt = &ruby.children[0];
    let reading = &rt.texts[0].clusters;
    assert_eq!(bases[0].rects[0].y, bases[1].rects[0].y);
    assert!(bases[1].rects[0].y < bases[2].rects[0].y);
    assert_eq!(reading[3].rects.len(), 2);
    assert!(reading[3].rects.iter().all(|r| r.width == 0.0));
    assert_eq!(reading[3].rects[0].y, reading[2].rects[0].y);
    assert_eq!(reading[3].rects[1].y, reading[4].rects[0].y);
    assert!(rt.rect.height > reading[0].rects[0].height);
}

#[test]
#[ignore = "需要锁定的日文字体"]
fn mixed_size_headword_uses_shared_baseline() {
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
      <style>body{margin:0;font-family:var(--fl-font-japanese);font-size:14px;line-height:1.5}strong{font-size:1.9em}</style>
      <body><span><strong><ruby>風<rt>かざ</rt></ruby></strong></span></body>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
        &options(),
    )
    .unwrap();
    let body = &frame.layout_dump.root.children[1];
    let outer = &body.children[0];
    let inner = &outer.children[0];
    let ruby = &inner.children[0];
    assert_eq!(outer.rect.height, 20.);
    assert_eq!(inner.rect, ruby.rect);
    assert_eq!(ruby.rect.height, 39.);
    assert_eq!(body.rect.height, 46.890625);
    assert_eq!(outer.rect.y - ruby.rect.y, 15.);
}

#[test]
#[ignore = "需要锁定的日文字体"]
fn ruby_layout_unit_remainder_does_not_widen_last_glyph() {
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
      <style>body{font-family:var(--fl-font-japanese);font-size:25px;margin:0}</style>
      <body><ruby>漢字<rt>かんじ</rt></ruby></body>"#;
    // 期望值按 DirectWrite 的整数前进宽度推导；FreeType 模型见 tests/glyph_metrics.rs。
    let frame = fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::DirectWrite,
        || {
            render_html(
                html,
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
                &options(),
            )
        },
    )
    .unwrap();
    let ruby = &frame.layout_dump.root.children[1].children[0];
    let rt = &ruby.children[0];
    let last = rt.texts[0].clusters[2].rects[0];
    assert_eq!(last.x, 35.421875);
    assert_eq!(last.x + last.width, 50.);
}

/// 选择框具有 1/64 px 边界，但绘制笔尖必须保留完整的整形精度。
/// 使用仓库内的等宽字体，不需要下载对照字体或启用 Skia。
#[test]
fn horizontal_annotation_keeps_glyph_precision() {
    let html = r#"<!doctype html><style>
        @font-face { font-family: LocalAhem; src: url('ahem.woff') format('woff'); }
        body { font-family: LocalAhem; }
        rt { font-size: 8.8px; }
        </style><body><ruby>X<rt>ab</rt></ruby></body>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/assets"),
        &options(),
    )
    .unwrap();
    let glyphs = frame
        .display_list
        .items
        .iter()
        .find_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } if glyphs.len() == 2 => Some(glyphs),
            _ => None,
        })
        .expect("注音应有两个字形");
    let next = glyphs[0].x + glyphs[0].x_advance;
    assert!((next * 64.0 - (next * 64.0).round()).abs() > 1e-5);
    assert!((glyphs[1].x - next).abs() < 1e-9);
    let rt = &frame.layout_dump.root.children[1].children[0].children[0];
    let edge = rt.texts[0].clusters[1].rects[0].x;
    assert_eq!(edge, (next * 64.0).floor() / 64.0);
}

#[test]
fn ruby_preserves_independent_paint_fragments() {
    let html = r#"<!doctype html><style>
        @font-face { font-family: LocalAhem; src: url('ahem.woff') format('woff'); }
        body { font-family: LocalAhem; font-size: 17.6px; }
        .accent { color: #a63434; }
        </style><body><ruby>X<span class="accent">Y</span><rt>a<span class="accent">b</span>cd</rt></ruby></body>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/assets"),
        &options(),
    )
    .unwrap();
    let mut accent_sizes = Vec::new();
    for item in &frame.display_list.items {
        if let DisplayItem::GlyphRun {
            font_size,
            glyphs,
            color: [166, 52, 52, 255],
            ..
        } = item
        {
            assert_eq!(glyphs.len(), 1);
            let origin = glyphs[0].x;
            assert_eq!(
                origin * 64.0,
                (origin * 64.0).round(),
                "新文字片段从自己的布局边界开始"
            );
            accent_sizes.push(*font_size);
        }
    }
    assert_eq!(accent_sizes.len(), 2);
    assert!(accent_sizes.iter().any(|size| *size > 10.0));
    assert!(accent_sizes.iter().any(|size| *size < 10.0));
}
