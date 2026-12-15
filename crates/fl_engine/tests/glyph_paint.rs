//! 排版完成后切变、压缩与断字必须完整出现在绘制帧中。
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
    </style><body>{body}</body>"#
    );
    render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "glyphs.html".into(),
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
        &Axes::default(),
    )
    .unwrap()
    .2
}
fn runs(frame: &Frame) -> Vec<([f64; 4], usize)> {
    frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::GlyphRun { linear, glyphs, .. } => Some((*linear, glyphs.len())),
            _ => None,
        })
        .collect()
}
#[test]
fn italic_uses_local_coordinates_and_respects_synthesis() {
    let f = render(
        r#"<i>A<b>B</b><span style="font-style:normal">C</span></i><em style="font-synthesis:none">D</em>"#,
    );
    let list = runs(&f);
    assert_eq!(list.len(), 4);
    for (m, _) in &list[..2] {
        assert_eq!(*m, [1., 0., -0.25, 1.]);
    }
    for (m, _) in &list[2..] {
        assert_eq!(*m, [1., 0., 0., 1.]);
    }
}
#[test]
fn oblique_angle_precedes_element_scale() {
    // Blink 8127 `FontPlatformData::CreateSkFont`：合成斜体一律 `setSkewX(-1/4)`，
    // 与 `oblique` 的角度无关；切变先于元素缩放作用在字形局部坐标中。
    let f = render(r#"<div style="font-style:oblique 45deg;transform:scale(2,3)">A</div>"#);
    let m = runs(&f)[0].0;
    assert_eq!([m[0], m[1], m[3]], [2., 0., 3.]);
    assert!((m[2] + 0.5).abs() < 1e-8);
}
#[test]
fn oblique_below_the_italic_threshold_is_not_synthesized() {
    // `CSSSegmentedFontFace::GetFontData`：请求倾斜角不足 14 度时不合成斜体。
    let f = render(
        r#"<div style="font-style:oblique 10deg">A</div><div style="font-style:oblique -20deg">A</div>"#,
    );
    for (m, _) in runs(&f) {
        assert_eq!(m, [1., 0., 0., 1.]);
    }
}
#[test]
fn bold_request_on_a_regular_face_marks_synthetic_bold_in_the_frame() {
    let f = render(r#"<b>A</b><span style="font-weight:600;font-synthesis:style">B</span>"#);
    let bold: Vec<bool> = f
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::GlyphRun { font, .. } => Some(f.fonts[*font].synthetic_bold),
            _ => None,
        })
        .collect();
    assert_eq!(bold, [true, false]);
}
#[test]
fn combine_compresses_outlines_in_addition_to_advances() {
    let f = render(
        r#"<div style="writing-mode:vertical-rl"><span style="text-combine-upright:all">ABCD</span></div>"#,
    );
    let list = runs(&f);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].1, 4);
    assert!((list[0].0[0] - 0.275).abs() < 1e-6);
    assert_eq!(list[0].0[3], 1.);
}
#[test]
fn broken_soft_hyphen_paints_once_at_the_first_line_end() {
    let fit = render("<p style='margin:0;width:100px'>XX&shy;XX</p>");
    let wrap = render("<p style='margin:0;width:60px'>XX&shy;XX</p>");
    let glyphs = |f: &Frame| {
        f.commands
            .iter()
            .filter_map(|cmd| match cmd {
                Command::GlyphRun { glyphs, .. } => Some(glyphs.iter().map(|g| (g.x, g.y))),
                _ => None,
            })
            .flatten()
            .collect::<Vec<_>>()
    };
    let a = glyphs(&fit);
    let b = glyphs(&wrap);
    assert_eq!(a.len(), 4);
    assert_eq!(b.len(), 5);
    assert_eq!(b[2], (40., b[0].1));
    assert_eq!(b[3], (0., b[0].1 + 20.));
}

#[test]
fn inline_padding_follows_the_snapped_border_box() {
    let page = render(r#"<span style="padding-top:0.25px">A</span>B"#);
    let ys = page
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::GlyphRun { glyphs, .. } => Some(glyphs[0].y),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ys.len(), 2);
    assert_eq!(ys[0] - ys[1], 0.25);
}

#[test]
fn horizontal_emphasis_shares_the_line_origin() {
    let ys = |padding: f64| {
        let page = render(&format!(
            r#"<div style="padding-top:{padding}px"><span style="text-emphasis:'X'">A</span></div>"#
        ));
        page.commands
            .into_iter()
            .filter_map(|cmd| match cmd {
                Command::GlyphRun { glyphs, .. } => Some(glyphs[0].y),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let initial = ys(0.);
    assert_eq!(initial.len(), 2);
    assert_eq!(initial, ys(0.25));
}
