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
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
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

#[test]
fn float_in_the_middle_of_text_stays_in_the_same_line_box() {
    // Blink 把行内内容中间的浮动当作 unpositioned float：前后文字仍在同一个行内格式化
    // 上下文里，放得下就放在当前行顶边，不会凭空多出一次换行。
    let flow = container(
        r#"<div style="line-height:20px"><span style="display:inline-block;width:30px;height:10px"></span> <span style="float:left;width:20px;height:10px"></span><span style="display:inline-block;width:30px;height:10px"></span></div>"#,
    );
    let div = &flow.children[0];
    assert_eq!(div.rect.height, 20., "只有一行");
    let float = &div.children[1];
    assert_eq!((float.rect.x, float.rect.y), (0., 0.));
    // 左浮动放在当前行，整行（包括浮动之前的内容）都让到浮动右侧。
    assert_eq!(div.children[0].rect.x, 20.);
}

#[test]
fn float_that_does_not_fit_beside_the_line_moves_below_it() {
    // 已有 60px 内容，再放 50px 的浮动超出 100px：推迟到本行之后，以下一行的顶边放置。
    let flow = container(
        r#"<div style="line-height:20px"><span style="display:inline-block;width:60px;height:10px"></span><span style="float:right;width:50px;height:10px"></span></div>"#,
    );
    let div = &flow.children[0];
    assert_eq!(div.rect.height, 20.);
    let float = &div.children[1];
    assert_eq!((float.rect.x, float.rect.y), (50., 20.));
    assert_eq!(div.children[0].rect.x, 0., "本行仍按全宽排版");
}

#[test]
fn float_inside_an_inline_element_does_not_split_it() {
    let flow = container(
        r#"<div style="line-height:20px"><span><b style="display:inline-block;width:10px;height:10px"></b><i style="float:left;width:10px;height:10px"></i><b style="display:inline-block;width:10px;height:10px"></b></span></div>"#,
    );
    let div = &flow.children[0];
    assert_eq!(div.rect.height, 20.);
    let span = &div.children[0];
    assert_eq!((span.children[1].rect.x, span.children[1].rect.y), (0., 0.));
    assert_eq!(
        span.children[2].rect.y, span.children[0].rect.y,
        "浮动两侧的内容同一行"
    );
}

#[test]
fn floats_after_a_block_with_only_floats_stay_block_level() {
    // 只有浮动的一段不包进匿名块（Blink `GetInlineRun`）：仍从前一块的下边框边加上
    // 待折叠的外边距开始（Blink `NextBorderEdge` 计入 margin strut）。
    let flow = container(
        r#"<div style="height:10px;margin-bottom:6px"></div><div style="float:left;width:10px;height:10px"></div><div style="height:4px;margin-top:2px"></div>"#,
    );
    let boxes = &flow.children;
    assert_eq!(boxes[1].rect.y, 16.);
    assert_eq!(boxes[2].rect.y, 16.);
}

#[test]
fn vertical_rl_float_sits_at_the_block_start_and_widens_its_formatting_context() {
    let flow = container(
        r#"<div style="writing-mode:vertical-rl;height:100px;line-height:20px"><span style="float:left;width:30px;height:40px"></span><span style="display:inline-block;width:10px;height:10px"></span></div>"#,
    );
    let div = &flow.children[0];
    // 竖排 BFC 根的自动块尺寸包含浮动。
    assert_eq!(div.rect.width, 30.);
    let float = &div.children[0];
    // float: left 是 line-left，竖排里在上方；块起始在右缘。
    assert_eq!((float.rect.x, float.rect.y), (div.rect.x, div.rect.y));
    // 第一列从浮动下方开始。
    assert!(div.children[1].rect.y >= div.rect.y + 40.);
}

#[test]
fn vertical_lr_clear_moves_the_block_past_the_float() {
    let flow = container(
        r#"<div style="writing-mode:vertical-lr;height:100px"><div style="float:left;width:30px;height:40px"></div><div style="clear:left;width:5px"></div></div>"#,
    );
    let div = &flow.children[0];
    let cleared = &div.children[1];
    assert_eq!(cleared.rect.x, div.rect.x + 30.);
}

#[test]
fn monolithic_float_that_misses_the_column_moves_to_the_next_column_top() {
    // 第二行上的 30px 高图片在 40px 高的栏里放不下：断在它之前，进入第二栏栏顶，
    // 原栏的第二行按全宽排版。
    let flow = container(
        r#"<div style="column-count:2;column-gap:0;column-fill:auto;height:40px;line-height:20px"><span style="display:inline-block;width:5px;height:5px"></span><br><span style="display:inline-block;width:5px;height:5px"></span><img style="float:left;width:20px;height:30px"><br><span style="display:inline-block;width:5px;height:5px"></span></div>"#,
    );
    let mc = &flow.children[0];
    let img = mc.children.iter().find(|c| c.tag == "img").unwrap();
    assert_eq!((img.rect.x, img.rect.y), (50., 0.));
    assert_eq!(mc.children[2].rect.x, 0., "第二行不再让出浮动的宽度");
}

/// 60×40 的左浮动配不同的 shape-outside，形状右缘都在 x = 30：行内块紧贴形状右缘。
fn line_start_beside_shape(shape: &str) -> f64 {
    let flow = container(&format!(
        r#"<div style="line-height:20px"><span style="float:left;width:60px;height:40px;shape-outside:{shape}"></span><span style="display:inline-block;width:20px;height:10px"></span></div>"#
    ));
    flow.children[0].children[1].rect.x
}

#[test]
fn rect_and_xywh_shapes_compute_to_inset() {
    assert_eq!(line_start_beside_shape("rect(0 30px 100% 0)"), 30.);
    assert_eq!(line_start_beside_shape("rect(0 50% auto auto)"), 30.);
    assert_eq!(line_start_beside_shape("xywh(0 0 30px 100%)"), 30.);
    assert_eq!(line_start_beside_shape("xywh(10px 0 20px 100%)"), 30.);
}

#[test]
fn path_shape_is_rasterized_in_the_reference_box() {
    assert_eq!(
        line_start_beside_shape(r#"path(&quot;M0,0 L30,0 L30,40 L0,40 Z&quot;)"#),
        30.
    );
    assert_eq!(
        line_start_beside_shape(r#"path(nonzero, &quot;M0 0 H30 V40 H0 Z&quot;)"#),
        30.
    );
}

#[test]
fn gradient_shape_uses_its_alpha_channel() {
    assert_eq!(
        line_start_beside_shape("linear-gradient(to right, black 50%, transparent 50%)"),
        30.
    );
    // 阈值高于整张渐变的 alpha：形状为空，行内块回到行首。
    assert_eq!(
        line_start_beside_shape(
            "linear-gradient(rgba(0,0,0,.4), rgba(0,0,0,.4)); shape-image-threshold: 0.5"
        ),
        0.
    );
}

#[test]
fn margin_box_shape_does_not_grow_the_border_radius() {
    // Blink ContouredBorder：margin-box 的圆角就是 border-radius（按参照盒尺寸约束），
    // 不按外边距外扩。参照盒 80×80，右上角半径 20、圆心 (60, 20)；第一行 y∈[0,10)
    // 取到 y = 10 处的 60 + √(20² − 10²) ≈ 77.3。若外扩成半径 30（圆心 (50, 30)），
    // 会得到 50 + √(30² − 20²) ≈ 72.4。
    let flow = container(
        r#"<div style="line-height:10px;font-size:8px"><span style="float:left;width:60px;height:60px;margin:10px;border-radius:20px;shape-outside:margin-box"></span><span style="display:inline-block;width:10px;height:5px;vertical-align:top"></span></div>"#,
    );
    let x = flow.children[0].children[1].rect.x;
    assert!(x > 77. && x < 78., "x = {x}");
}
