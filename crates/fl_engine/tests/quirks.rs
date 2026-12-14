//! HTML 文档模式对 UA 边距的影响；不依赖字体或浏览器。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn first_top(doctype: &str, before: &str, css: &str) -> f64 {
    let html = format!(
        "{doctype}<style>body{{margin:0;padding-top:1px}} p{{height:12px;{css}}}</style><body>{before}<p><span></span></p></body>"
    );
    let opts = RenderOptions {
        case_id: "unit/mode.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let root = render_html(&html, Path::new("."), &opts)
        .unwrap()
        .layout_dump
        .root;
    root.children[1].children.last().unwrap().rect.y
}

#[test]
fn parser_controls_ua_margins_without_overriding_author_styles() {
    assert_eq!(first_top("", "\n <!-- 注释 --> \t", ""), 1.);
    assert_eq!(first_top("", "", "margin-top:1em"), 17.);
    assert_eq!(first_top("", "", "margin-block-start:9px"), 10.);
    assert_eq!(first_top("<!doctype html>", "", ""), 17.);
    assert_eq!(
        first_top(
            r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "x.dtd">"#,
            "",
            ""
        ),
        17.
    );
    assert_eq!(first_top("", "<div style='height:4px'></div>", ""), 21.);
}
