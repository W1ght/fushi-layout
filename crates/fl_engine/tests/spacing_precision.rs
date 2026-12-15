//! 分散对齐与负字距的边界用例。使用仓库中的 Ahem 字体，不需要下载。
use fl_engine::{display_list::DisplayItem, render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn runs(css: &str, text: &str) -> Vec<(Vec<f64>, Vec<f64>)> {
    let html = format!(
        r#"<!DOCTYPE html><style>@font-face{{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}}body{{margin:0;font:16px/1 Probe;font-family:Probe;{css}}}</style>{text}"#
    );
    let opts = RenderOptions {
        case_id: "probe.html".into(),
        viewport_width: 360.,
        viewport_height: 100.,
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
    // 期望值按 DirectWrite 的整数前进宽度推导；FreeType 模型见 tests/glyph_metrics.rs。
    let output = fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::DirectWrite,
        || render_html(&html, Path::new(env!("CARGO_MANIFEST_DIR")), &opts),
    )
    .unwrap();
    output
        .display_list
        .items
        .into_iter()
        .filter_map(|item| {
            if let DisplayItem::GlyphRun { glyphs, .. } = item {
                Some((
                    glyphs.iter().map(|g| g.x).collect(),
                    glyphs.iter().map(|g| g.x_advance).collect(),
                ))
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn negative_spacing_truncates_before_accumulation() {
    let items = runs("letter-spacing:-0.6px;word-spacing:0.7px", "XX XX");
    let base = 16. - 39321. / 65536.;
    assert_eq!(items[0].1[0], base);
    assert_eq!(items[0].1[2], base + 45875. / 65536.);
    assert_eq!(items[0].0[4], base * 4. + 45875. / 65536.);
}

#[test]
fn expansion_keeps_last_remainder_and_snaps_inline_boundaries() {
    let items = runs(
        "text-align-last:justify;width:201.25px",
        r#"X X <span style="color:red">X X</span> X X"#,
    );
    // 11 个 16px 字形剩余 25.25px，均分给五个空格。首段含两个空格，宽度向上对齐至 1/64px。
    let gap = (25.25f64 * 65536. / 5.).floor() / 65536.;
    assert_eq!(items.len(), 3);
    assert_eq!(items[1].0[0], ((64. + 2. * gap) * 64.).ceil() / 64.);
    assert_eq!(items[2].1[2], 16. + 25.25 - 4. * gap);
}
