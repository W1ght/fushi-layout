//! 字形前进宽度的字体后端模型（DirectWrite / FreeType）在排版结果上的体现。
//! 使用随库提供的 Ahem WOFF（1000 upem，所有字形前进 1000 单位），不需要下载字体。
use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::BoxNode;
use std::path::Path;

fn body(backend: GlyphMetricsBackend, css: &str, html: &str) -> BoxNode {
    let html = format!(
        r#"<!DOCTYPE html><style>@font-face{{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}}
        body{{margin:0;font-family:Probe;line-height:1}}{css}</style><body>{html}</body>"#
    );
    let opts = RenderOptions {
        case_id: "glyph-metrics.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    with_backend(backend, || {
        render_html(&html, Path::new(env!("CARGO_MANIFEST_DIR")), &opts)
    })
    .unwrap()
    .layout_dump
    .root
    .children
    .remove(1)
}

#[test]
fn freetype_inline_box_rounds_up_the_fixed_point_excess() {
    // 12px：linearHoriAdvance = 786438 / 65536 ≈ 12.0000916，行内盒宽上取整为 12.015625。
    let css = "body{font-size:12px}";
    let html = "<div><span>X</span></div>";
    let ft = body(GlyphMetricsBackend::FreeType, css, html);
    assert_eq!(ft.children[0].children[0].rect.width, 12.015625);
    let dw = body(GlyphMetricsBackend::DirectWrite, css, html);
    assert_eq!(dw.children[0].children[0].rect.width, 12.);
}

#[test]
fn freetype_ch_is_truncated_below_the_em() {
    // 20px：'0' 的前进为 1310719 / 65536 ≈ 19.9999847，`1ch` 换算为 LayoutUnit 后为 19.984375。
    let css = "body{font-size:20px}div{width:1ch;height:1px}";
    let ft = body(GlyphMetricsBackend::FreeType, css, "<div></div>");
    assert_eq!(ft.children[0].rect.width, 19.984375);
    let dw = body(GlyphMetricsBackend::DirectWrite, css, "<div></div>");
    assert_eq!(dw.children[0].rect.width, 20.);
}

#[test]
fn line_fit_rounds_each_inline_item_up() {
    // 15px 每字 983047 / 65536 ≈ 15.0000763。两个元素各自上取整：15.015625 + 30.015625
    // = 45.03125，超过 45px + 1 LayoutUnit，最后一字换行；DirectWrite 下恰好 45px 放得下。
    let css = "body{font-size:15px}div{width:45px;word-break:break-all}";
    let html = "<div><span>X</span><span>XX</span></div>";
    let ft = body(GlyphMetricsBackend::FreeType, css, html);
    assert_eq!(ft.children[0].rect.height, 30.);
    let dw = body(GlyphMetricsBackend::DirectWrite, css, html);
    assert_eq!(dw.children[0].rect.height, 15.);
}
