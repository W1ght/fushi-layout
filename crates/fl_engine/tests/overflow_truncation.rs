//! 行内截断（`text-overflow` / `-webkit-line-clamp` 的省略号）在绘制帧中的结果。
//! 使用 Ahem（每个字形 1em 见方），横排与竖排的截断量可以直接比较。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn render(body: &str) -> Frame {
    let html = format!(
        r#"<!doctype html><style>
    @font-face{{font-family:Square;src:url(tests/corpus/assets/ahem.woff)}}
    body{{margin:0;font-family:Square;font-size:20px;line-height:1}}
    .t{{white-space:nowrap;overflow:hidden;text-overflow:ellipsis}}
    </style><body>{body}</body>"#
    );
    render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "truncation.html".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        },
        &Axes::default(),
    )
    .unwrap()
    .2
}

/// 帧中全部文字字形数。
fn glyph_count(frame: &Frame) -> usize {
    frame
        .commands
        .iter()
        .map(|cmd| match cmd {
            Command::GlyphRun { glyphs, .. } => glyphs.len(),
            _ => 0,
        })
        .sum()
}

#[test]
fn vertical_text_overflow_truncates_like_horizontal() {
    let text = "XXXXXXXXXX";
    let horizontal = render(&format!("<div class='t' style='width:100px'>{text}</div>"));
    let vertical = render(&format!(
        "<div class='t' style='writing-mode:vertical-rl;height:100px'>{text}</div>"
    ));
    let h = glyph_count(&horizontal);
    // 10 个 20px 字形放不进 100px：截断后加省略号，总字形数少于原文。
    assert!(h < text.len(), "{h}");
    assert_eq!(glyph_count(&vertical), h);
}

#[test]
fn vertical_text_without_overflow_is_not_truncated() {
    let frame = render("<div class='t' style='writing-mode:vertical-rl;height:100px'>XXX</div>");
    assert_eq!(glyph_count(&frame), 3);
}

#[test]
fn vertical_first_character_is_kept_when_nothing_fits() {
    // 可用 10px 连一个字形都放不下：行首字符仍保留（CSS UI 4 §text-overflow）。
    let frame = render("<div class='t' style='writing-mode:vertical-rl;height:10px'>XXXX</div>");
    let horizontal = render("<div class='t' style='width:10px'>XXXX</div>");
    assert_eq!(glyph_count(&frame), glyph_count(&horizontal));
    assert!(glyph_count(&frame) < 4);
}

#[test]
fn vertical_line_clamp_paints_an_ellipsis_on_the_clamped_column() {
    let clamp = "display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2";
    let words = "XX XX XX XX XX XX";
    let clamped = render(&format!(
        "<div style='writing-mode:vertical-rl;height:60px;overflow:hidden;{clamp}'>{words}</div>"
    ));
    let horizontal = render(&format!(
        "<div style='width:60px;overflow:hidden;{clamp}'>{words}</div>"
    ));
    // 两种书写模式截断在同一位置，省略号数量也相同。
    assert_eq!(glyph_count(&clamped), glyph_count(&horizontal));
}
