//! 双向段、软换行及字体脚本边界处的几何回归。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::Cluster;
use std::path::Path;

fn render(face: &str, text: &str, width: u32) -> fl_engine::layout::LayoutOutput {
    let html = format!(
        r#"<!DOCTYPE html><html lang="ar" dir="rtl"><style>
    @font-face{{font-family:test;src:url("{face}")}}
    body{{font-size:16px;line-height:1;font-family:test;margin:0;width:{width}px}}
    </style><body>{text}</body>"#
    );
    // 期望值按 DirectWrite 的整数前进宽度推导；FreeType 模型见 tests/glyph_metrics.rs。
    fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::DirectWrite,
        || {
            render_html(
                &html,
                Path::new(env!("CARGO_MANIFEST_DIR")),
                &RenderOptions {
                    case_id: "arabic".into(),
                    viewport_width: 360.,
                    viewport_height: 640.,
                    device_pixel_ratio: 2.,
                    font_size_px: 16.,
                    line_height: "normal".into(),
                    matrix_injection: MatrixInjection::Layer,
                    hyphen_data_dir: None,
                    resource_root: Some(std::path::PathBuf::from(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../.."
                    ))),
                },
            )
            .unwrap()
        },
    )
}

fn clusters(face: &str, text: &str, width: u32) -> Vec<Cluster> {
    render(face, text, width).layout_dump.root.children[1]
        .texts
        .remove(0)
        .clusters
}

#[test]
fn wrapped_space_follows_the_resolved_direction_of_the_run() {
    let runs = clusters("tests/corpus/assets/ahem.woff", "abc def", 48);
    assert_eq!(runs[3].rects.len(), 2);
    let before = runs[2].rects[0];
    let after = runs[4].rects[0];
    assert_eq!(runs[3].rects[0].x, before.x + before.width);
    assert_eq!(runs[3].rects[1].x, after.x);
}

#[test]
#[ignore = "需要锁定的 Noto Naskh Arabic 字体"]
fn common_punctuation_keeps_script_across_bidi_and_line_boundaries() {
    let face = "../../conformance/fonts/files/NotoNaskhArabic.ttf";
    let latin = clusters(face, "word: a", 220);
    let mixed = clusters(face, "س word: ب", 220);
    let arabic = clusters(face, "س: ب", 220);
    let width =
        |runs: &[Cluster], text: &str| runs.iter().find(|c| c.text == text).unwrap().rects[0].width;
    assert!((width(&mixed, ":") - width(&latin, ":")).abs() <= 1. / 64.);
    assert!(width(&mixed, ":") > width(&arabic, ":"));
    let version = clusters(face, "word 1.2", 48);
    let same_line = clusters(face, "word 1.2", 220);
    assert_eq!(version[4].rects.len(), 2);
    assert!((width(&version, ".") - width(&same_line, ".")).abs() <= 1. / 64.);
    let joined = clusters(face, "word: \u{200d}ب\u{200d}", 220);
    let standalone = clusters(face, "س: \u{200d}ب\u{200d}", 220);
    assert!((width(&joined, "ب\u{200d}") - width(&standalone, "ب\u{200d}")).abs() <= 1. / 64.);
}

#[test]
fn paint_preserves_subpixel_advances_within_a_run() {
    use fl_engine::display_list::DisplayItem;
    let out = render(
        "tests/corpus/assets/ahem.woff",
        r#"<span style="font-size:16.1px">abc</span>"#,
        100,
    );
    let run = out
        .display_list
        .items
        .iter()
        .find_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs),
            _ => None,
        })
        .unwrap();
    assert_eq!(run.len(), 3);
    // 文字的前进宽度不是 1/64px 的整数倍。相邻字形之间不能引入额外的取整。
    assert_ne!((run[0].x_advance * 64.).fract(), 0.);
    for pair in run.windows(2) {
        assert_eq!(pair[0].x + pair[0].x_advance, pair[1].x);
    }
}

#[test]
#[ignore = "需要锁定的 Noto Naskh Arabic 字体"]
fn connected_letters_in_different_colors_paint_in_visual_order() {
    use fl_engine::display_list::DisplayItem;
    let out = render(
        "../../conformance/fonts/files/NotoNaskhArabic.ttf",
        r#"<span style="color:red">م</span><span style="color:blue">ر</span>حبا"#,
        220,
    );
    let colors: Vec<_> = out
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(
        colors,
        [[17, 17, 17, 255], [0, 0, 255, 255], [255, 0, 0, 255]]
    );
}

/// CSS Text 4 §8.2.1：连写字母之间不加字距，词间空格照加；同一行里的拉丁文段不受影响。
#[test]
#[ignore = "需要锁定的 Noto Naskh Arabic 字体"]
fn letter_spacing_widens_only_spaces_between_cursive_letters() {
    let face = "../../conformance/fonts/files/NotoNaskhArabic.ttf";
    let text = "قلم أزرق\u{a0}١٢ ab";
    let widths = |spacing: &str| -> Vec<(String, f64)> {
        let styled = format!("<style>body{{letter-spacing:{spacing}}}</style>{text}");
        clusters(face, &styled, 340)
            .into_iter()
            .map(|c| (c.text, c.rects[0].width))
            .collect()
    };
    let plain = widths("0");
    for spacing in [4.0, -1.0] {
        let spaced = widths(&format!("{spacing}px"));
        assert_eq!(plain.len(), spaced.len());
        for ((ch, before), (_, after)) in plain.iter().zip(&spaced) {
            let expected = if matches!(ch.as_str(), " " | "\u{a0}" | "a" | "b") {
                spacing
            } else {
                0.0
            };
            assert!(
                (after - before - expected).abs() <= 1. / 32.,
                "{ch:?}：{before} → {after}，字距 {spacing}"
            );
        }
    }
}
