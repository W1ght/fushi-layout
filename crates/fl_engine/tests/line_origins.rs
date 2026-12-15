//! 物理行框与文字片段的绘制原点回归。绘制吸附不改变 DOM 选择范围。
use fl_engine::display_list::DisplayItem;
use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
use fl_engine::style::MatrixInjection;
use fl_engine::{render_html, RenderOptions};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "line-origins".to_owned(),
        viewport_width: 460.0,
        viewport_height: 640.0,
        device_pixel_ratio: 1.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

#[test]
fn orthogonal_line_paints_at_final_physical_origin() {
    let render = |margin: f64| {
        let html = format!(
            r#"<!doctype html><style>
            @font-face{{font-family:Test;src:url("ahem.woff") format("woff")}}
            body{{margin:0;font-family:Test}}
            div{{writing-mode:vertical-rl;height:120px;margin-top:{margin}px}}
            </style><div>abc</div>"#
        );
        let page = render_html(
            &html,
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/assets"),
            &options(),
        )
        .unwrap();
        let text = &page.layout_dump.root.children[1].children[0].texts[0];
        let glyphs = page
            .display_list
            .items
            .iter()
            .find_map(|op| match op {
                DisplayItem::GlyphRun { glyphs, .. } => {
                    Some(glyphs.iter().map(|g| g.y).collect::<Vec<_>>())
                }
                _ => None,
            })
            .expect("应绘制侧转文字");
        (text.clusters[0].rects[0].y, glyphs)
    };
    let (origin, first) = render(0.);
    assert_eq!(first.len(), 3);
    for margin in [0.25_f64, 0.5, 0.75] {
        let (position, glyphs) = render(margin);
        assert_eq!(position - origin, margin);
        for (g, a) in glyphs.iter().zip(&first) {
            assert_eq!(g - a, margin.round());
        }
    }
}

#[test]
#[ignore = "需要锁定的韩文字体"]
fn horizontal_advance_is_cast_relative_to_fragment_origin() {
    let html = r#"<!doctype html><html lang="ko"><link rel="stylesheet" href="fonts.css">
        <style>body{font-family:var(--fl-font-hangul);font-size:25px;margin:8px;}</style>
        <body>한글 주 글꼴(KR) + 일본어 국자(JP)</body>"#;
    // 返回（倒数第二个字形的绘制 x，按片段原点 + 单精度累计前进推得的 x）。
    let pen = |backend: GlyphMetricsBackend| -> (f64, f64) {
        with_backend(backend, || {
            let page = render_html(
                html,
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts"),
                &options(),
            )
            .unwrap();
            let glyphs = page
                .display_list
                .items
                .iter()
                .find_map(|op| match op {
                    DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs.clone()),
                    _ => None,
                })
                .unwrap();
            let idx = glyphs.len() - 2;
            let advance = glyphs[..idx].iter().map(|g| g.x_advance).sum::<f64>();
            (glyphs[idx].x, 8.0 + f64::from(advance as f32))
        })
    };
    // 期望值按 DirectWrite 的整数前进宽度推导；FreeType 模型见 tests/glyph_metrics.rs。
    let (x, cast) = pen(GlyphMetricsBackend::DirectWrite);
    assert_eq!(x, cast);
    assert_eq!(x, 357.625);
    // 相对片段原点转单精度的机制与字形度量后端无关：FreeType 的非整数前进下同样成立。
    let (x, cast) = pen(GlyphMetricsBackend::FreeType);
    assert_eq!(x, cast);
}
