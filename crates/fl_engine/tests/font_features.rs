//! OpenType 特性属性的布局与绘制回归。使用随仓库提供的 Ahem（无 GSUB）：
//! `font-variant-caps` 只能走合成小型大写，字号与前进量可以精确断言。
use fl_engine::{display_list::DisplayItem, render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

/// 返回每个字形 run 的 `(字号, 字形数, 首字形 x)`。
fn runs(css: &str, body: &str) -> Vec<(f64, usize, f64)> {
    let html = format!(
        r#"<!doctype html><style>
        @font-face {{font-family:test;src:url("tests/corpus/assets/ahem.woff")}}
        body {{margin:0;font-family:test;font-size:20px;line-height:1}}
        {css}</style><body>{body}</body>"#
    );
    let opts = RenderOptions {
        case_id: "font-features".into(),
        viewport_width: 640.,
        viewport_height: 360.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let output = render_html(&html, Path::new(env!("CARGO_MANIFEST_DIR")), &opts).unwrap();
    output
        .display_list
        .items
        .into_iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun {
                font_size, glyphs, ..
            } => Some((font_size, glyphs.len(), glyphs.first().map_or(0., |g| g.x))),
            _ => None,
        })
        .collect()
}

#[test]
fn synthetic_small_caps_scale_lowercase_runs() {
    // 小写段大写化后以 lroundf(20 × 0.7) = 14px 合成；大写段保持 20px。
    // 两段属于同一个 ShapeResult（Blink HarfBuzzShaper::ShapeSegment 按 SmallCapsIterator
    // 逐段追加），大写段笔尖接续合成段的浮点前进，不在段界重新量化。默认 FreeType 字形度量下
    // Ahem 14px 的前进为 x_scale = FT_DivFix(14 × 64, 1000) = 58720，
    // linearHoriAdvance = 1000 × 58720 / 64 = 917500 → 917500 / 65536 = 13.99993896484375，
    // 两个字形后笔尖在 27.9998779296875（不是 28）。
    let r = fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::FreeType,
        || runs("p{margin:0;font-variant-caps:small-caps}", "<p>abCD</p>"),
    );
    assert_eq!(r.len(), 2, "{r:?}");
    assert_eq!((r[0].0, r[0].1), (14., 2));
    assert_eq!((r[1].0, r[1].1, r[1].2), (20., 2, 2. * 917_500. / 65_536.));
}

#[test]
fn all_small_caps_scales_every_cased_letter() {
    let r = runs("p{margin:0;font-variant-caps:all-small-caps}", "<p>aB</p>");
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!((r[0].0, r[0].1), (14., 2));
}

#[test]
fn small_caps_synthesis_can_be_disabled() {
    for css in [
        "p{margin:0;font-variant:small-caps;font-synthesis-small-caps:none}",
        "p{margin:0;font-variant:small-caps;font-synthesis:none}",
        "p{margin:0;font-variant:small-caps;font-synthesis:weight style}",
    ] {
        let r = runs(css, "<p>abCD</p>");
        assert_eq!(r.len(), 1, "{css}: {r:?}");
        assert_eq!((r[0].0, r[0].1), (20., 4), "{css}");
    }
}

#[test]
fn titling_caps_is_never_synthesized() {
    let r = runs("p{margin:0;font-variant-caps:titling-caps}", "<p>ab</p>");
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].0, 20.);
}

#[test]
fn feature_differences_split_shaping_across_inline_boundaries() {
    // 只有 font-feature-settings 不同的相邻 span 不能共用一次整形；字号相同，几何不变。
    let r = runs(
        "span{font-feature-settings:'liga' 0}",
        "<p style=margin:0>ab<span>cd</span></p>",
    );
    let glyphs: usize = r.iter().map(|g| g.1).sum();
    assert_eq!(glyphs, 4, "{r:?}");
    assert!(r.iter().all(|g| g.0 == 20.));
}
