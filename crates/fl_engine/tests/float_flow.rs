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

#[test]
fn clearfix_empty_block_grows_its_parent_past_the_float() {
    let flow = container(
        r#"<div><div style="float:left;width:10px;height:30px"></div><div style="clear:both"></div></div><div style="height:2px"></div>"#,
    );
    let boxes = &flow.children;
    assert_eq!(boxes[0].rect.height, 30.);
    assert_eq!(boxes[1].rect.y, 30.);
}

#[test]
fn float_hanging_out_of_its_parent_is_avoided_and_cleared_by_later_siblings() {
    // 浮动属于整个 BFC：父块高度为 0，后续的新格式化上下文从旁边让开，clear 推到浮动下方。
    let flow = container(
        r#"<div><div style="float:left;width:40px;height:30px"></div></div><div style="overflow:hidden;height:10px"></div><div style="clear:left;height:5px"></div>"#,
    );
    let boxes = &flow.children;
    assert_eq!(boxes[0].rect.height, 0.);
    assert_eq!((boxes[1].rect.x, boxes[1].rect.y), (40., 0.));
    assert_eq!(boxes[1].rect.width, 60.);
    assert_eq!(boxes[2].rect.y, 30.);
}

#[test]
fn fixed_width_formatting_context_moves_below_floats_it_cannot_fit_beside() {
    let flow = container(
        r#"<div style="float:right;width:50px;height:20px"></div><div style="display:flow-root;width:70px;height:4px"></div>"#,
    );
    let boxes = &flow.children;
    assert_eq!((boxes[1].rect.x, boxes[1].rect.y), (0., 20.));
}

#[test]
fn flow_root_and_zero_min_height_follow_margin_collapsing_rules() {
    let flow = container(
        r#"<div style="display:flow-root"><div style="margin-top:10px;height:5px"></div></div><div style="min-height:0;margin:10px 0"></div><div style="height:1px"></div>"#,
    );
    let boxes = &flow.children;
    // flow-root 不与子盒折叠上外边距。
    assert_eq!(boxes[0].rect.height, 15.);
    assert_eq!(boxes[0].children[0].rect.y, 10.);
    // min-height: 0 的空块仍然穿透，上下外边距折叠成 10px。
    assert_eq!(boxes[2].rect.y, 25.);
}

#[test]
fn shrink_to_fit_sums_adjacent_floats() {
    let flow = container(
        r#"<div style="float:left"><div style="float:left;width:20px;height:5px"></div><div style="float:left;width:30px;height:5px"></div></div>"#,
    );
    assert_eq!(flow.children[0].rect.width, 50.);
    assert_eq!(flow.children[0].children[1].rect.x, 20.);
}
