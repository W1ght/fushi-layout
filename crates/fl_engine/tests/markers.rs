//! 验证生成的列表标记只参与排版和绘制，不改变 fl-tree/2 的 DOM 路径和文本。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    layout::LayoutOutput,
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn page(content: &str) -> (LayoutOutput, Frame) {
    let html = format!(
        r#"<!doctype html><html lang="en"><head><style>
        @font-face{{font-family:A;src:url("tests/corpus/assets/ahem.woff")}}
        body{{margin:0;font-family:A;font-size:10px;line-height:1}}
        ol,ul{{margin:0}}
        </style></head><body>{content}</body></html>"#
    );
    let opts = RenderOptions {
        case_id: "markers.html".into(),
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
    };
    let (out, _, frame) = render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    (out, frame)
}

#[test]
fn implicit_summary_has_same_marker_and_label_as_visible_summary() {
    for open in ["", " open"] {
        let (a, actual) = page(&format!("<details{open}><div>Hidden</div></details>"));
        let (_, reference) = page(&format!(
            "<details{open}><summary>Details</summary><div>Hidden</div></details>"
        ));
        assert_eq!(actual, reference);
        let details = &a.layout_dump.root.children[1].children[0];
        assert_eq!(details.children.len(), 1);
        assert_eq!(details.children[0].tag, "div");
    }
}

#[test]
fn generated_markers_respect_order_and_inside_position() {
    let (out,_)=page("<ol start=9 style='list-style-position:inside'><li>X</li><li>X</li><li value=3>X</li></ol><ol reversed start=10 style='list-style-position:inside'><li>X</li><li>X</li></ol>");
    let lists = &out.layout_dump.root.children[1].children;
    let positions = |i: usize| {
        lists[i]
            .children
            .iter()
            .map(|item| item.texts[0].clusters[0].rects[0].x)
            .collect::<Vec<_>>()
    };
    assert_eq!(positions(0), [70., 80., 70.]);
    assert_eq!(positions(1), [80., 70.]);
}

#[test]
fn marker_content_color_and_suppression() {
    let (out, frame) = page(
        r#"<style>li::marker {color:red;content:"M "}li:last-child::marker{content:none}</style><ul><li>X</li><li>Y</li></ul>"#,
    );
    let list = &out.layout_dump.root.children[1].children[1];
    assert_eq!(list.children.len(), 2);
    assert_eq!(list.children[0].texts[0].clusters[0].rects[0].x, 40.);
    let red: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::GlyphRun {
                color: [255, 0, 0, 255],
                glyphs,
                ..
            } => Some(glyphs[0].x),
            _ => None,
        })
        .collect();
    assert_eq!(red, [20.]);
    let (_, f) = page("<details><summary style='list-style:none'>A</summary></details>");
    assert!(f
        .commands
        .iter()
        .all(|c| matches!(c, Command::GlyphRun { .. } | Command::Box { .. })));
}

#[test]
fn inside_bullets_use_marker_metrics_and_gap() {
    let (out,frame)=page("<ul style='list-style-position:inside'><li>X</li><li style='list-style-type:square'>Y</li><li style='list-style-type:circle'>Z</li></ul>");
    let list = &out.layout_dump.root.children[1].children[0];
    assert!(list
        .children
        .iter()
        .all(|n| n.texts[0].clusters[0].rects[0].x == 54.));
    assert!(frame.commands.len() >= 6);
}

#[test]
fn disclosure_markers_reuse_vector_resources_and_obey_direction() {
    let (_,frame)=page("<details><summary>X</summary></details><details><summary>Y</summary></details><details open><summary>X</summary></details><details dir='rtl'><summary>X</summary></details>");
    assert_eq!(frame.images.len(), 3);
    assert!(frame
        .images
        .iter()
        .all(|s| s.starts_with("data:image/svg+xml;base64,")
            && fl_engine::images::Image::from_data_url(s)
                .unwrap()
                .rasterize(12, 12)
                .is_ok()));
    assert_eq!(
        frame
            .commands
            .iter()
            .filter(|c| matches!(c, Command::Image { .. }))
            .count(),
        4
    );
}

#[test]
fn marker_counter_tracks_start_and_value_without_exposing_synthetic_nodes() {
    let (out, _) = page(
        r#"<style>li::marker{content:counter(list-item) ". "}</style><ol start=9 style="list-style-position:inside"><li>A</li><li>B</li><li value=2>C</li></ol>"#,
    );
    let list = &out.layout_dump.root.children[1].children[1];
    assert_eq!(
        list.children
            .iter()
            .map(|item| item.texts[0].clusters[0].rects[0].x)
            .collect::<Vec<_>>(),
        [70., 80., 70.]
    );
}

#[test]
fn centered_disclosure_follows_its_line_box() {
    let (out, frame) = page("<details><summary style='text-align:center'>X</summary></details>");
    let summary = &out.layout_dump.root.children[1].children[0].children[0];
    let text = summary.texts[0].clusters[0].rects[0];
    let triangle = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::Image { rect, .. } => Some(rect),
            _ => None,
        })
        .unwrap();
    assert!((text.x - triangle.x - triangle.width * 0.75 - 4.).abs() <= 1. / 64.);
}

#[test]
fn marker_size_grows_first_line_before_and_after_baseline_by_position() {
    let (out, _) = page(
        r#"<style>li::marker{font-size:20px}</style><ol><li>X</li><li style="list-style-position:inside">Y</li></ol>"#,
    );
    let items = &out.layout_dump.root.children[1].children[1].children;
    assert_eq!(items[0].rect.height, 18.);
    assert_eq!(items[1].rect.height, 20.);
}

#[test]
fn fractional_marker_baselines_follow_the_first_text_line() {
    // DPR=2 时也要先把半像素基线对齐到 CSS 像素。
    let (_, frame) = page("<ol style='padding-top:0.5px'><li>X</li><li>X</li></ol>");
    let runs: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|op| match op {
            Command::GlyphRun { glyphs, .. } => Some(glyphs[0].y),
            _ => None,
        })
        .collect();
    assert_eq!(runs.len(), 4);
    assert_eq!(runs[0], runs[1]);
    assert_eq!(runs[2], runs[3]);
    assert_eq!(runs[0].fract(), 0.);
}

#[test]
fn summary_disclosure_uses_same_baseline_snap_as_generated_label() {
    let (_, frame) = page("<div style='height:4.5px'></div><details></details>");
    let triangle = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::Image { rect, .. } => Some(rect),
            _ => None,
        })
        .unwrap();
    let label = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::GlyphRun { glyphs, .. } => Some(glyphs[0].y),
            _ => None,
        })
        .unwrap();
    assert_eq!(triangle.y + triangle.height * 0.75, label);
    assert_eq!(label, 13.);
}
