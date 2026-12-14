//! 浮动直接子盒的收缩包裹、相向放置、清除及自动高度。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::BoxNode;
use std::path::Path;

fn container(html: &str) -> BoxNode {
    let options = RenderOptions {
        case_id: "test/floats.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let html=format!("<!DOCTYPE html><style>body{{margin:0}} section{{display:flow-root;width:100px}}</style><section>{html}</section>");
    let output = render_html(&html, Path::new("."), &options).unwrap();
    output.layout_dump.root.children[1].children[0].clone()
}

#[test]
fn shrink_wrap_and_non_floating_block_keep_their_own_geometry() {
    let flow = container(
        r#"<div style="float:left;height:40px"><div style="width:20px"></div></div>
        <div style="float:right;width:30px;height:20px"></div>
        <div style="width:100px;height:5px"></div>"#,
    );
    let boxes = &flow.children;
    assert_eq!(boxes[0].rect.width, 20.);
    assert_eq!(boxes[1].rect.x, 70.);
    assert_eq!(boxes[2].rect.y, 0.);
    assert_eq!(flow.rect.height, 40.);
}

#[test]
fn clear_and_collision_respect_margin_edges() {
    let flow = container(
        r#"<div style="float:left;width:60px;height:40px;margin:5px"></div>
        <div style="float:right;width:31px;height:20px"></div>
        <div style="clear:both;height:3px"></div>"#,
    );
    let boxes = &flow.children;
    assert_eq!(boxes[0].rect.x, 5.);
    assert_eq!(boxes[0].rect.y, 5.);
    assert_eq!(boxes[1].rect.x, 69.);
    assert_eq!(boxes[1].rect.y, 50.);
    assert_eq!(boxes[2].rect.y, 70.);
    assert_eq!(flow.rect.height, 73.);
}
