//! 绘制坐标与 DOM 几何的量化时机不同。
use fl_engine::{
    dom::DomTree,
    frame::Command,
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "precision".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.5,
        font_size_px: 15.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

#[test]
fn image_paint_snaps_both_css_edges_without_moving_the_layout_box() {
    let dom = DomTree::parse(
        r#"<!doctype html><style>body{margin:0}img{display:block;width:12.5px;height:10.5px;margin-left:2.75px;margin-top:3.125px}</style><body><img src="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='12'%20height='10'/%3E">"#,
    );
    let (out, _, frame) = render_frame(dom, Path::new("."), &options(), &Axes::default()).unwrap();
    let layout = out.layout_dump.root.children[1].children[0].rect;
    assert_eq!((layout.x, layout.width), (2.75, 12.5));
    let draw = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::Image { rect, .. } => Some(rect),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (draw.x, draw.y, draw.width, draw.height),
        (3., 3., 12., 11.)
    );
}

#[test]
#[ignore = "需要锁定的 Noto Serif"]
fn pair_adjustment_rounds_separately_from_the_nominal_advance() {
    let dom = DomTree::parse(
        r#"<!doctype html><style>@font-face{font-family:test;src:url(../../conformance/fonts/files/NotoSerif.ttf)}body{margin:0;font-family:test}</style><body>Fo</body>"#,
    );
    // 期望值按 DirectWrite 的标称前进（单精度缩放后截断到 16.16）推导；FreeType 模型见
    // tests/glyph_metrics.rs。
    let (_, _, frame) = fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::DirectWrite,
        || {
            render_frame(
                dom,
                Path::new(env!("CARGO_MANIFEST_DIR")),
                &options(),
                &Axes::default(),
            )
        },
    )
    .unwrap();
    let pos = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::GlyphRun { glyphs, .. } => Some(glyphs[1].x),
            _ => None,
        })
        .unwrap();
    let nominal = (590.0f64 * 15. / 1000. * 65536.).trunc();
    let kern = (-40.0f64 * 15. / 1000. * 65536.).round();
    assert_eq!(pos, (nominal + kern) / 65536.);
    assert!(pos < 8.25);
}
