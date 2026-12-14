//! 粘性定位、包含块、滚动条占位、尺寸包含、content-visibility 与 -webkit-line-clamp 的几何。
//! 只用不依赖字体的盒尺寸，或在同一字体下互相比较。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::{BoxNode, Rect};
use std::path::Path;

fn body(content: &str) -> BoxNode {
    let options = RenderOptions {
        case_id: "overflow-position".into(),
        viewport_width: 400.,
        viewport_height: 300.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let html = format!("<!doctype html><body style='margin:0'>{content}</body>");
    render_html(&html, Path::new("."), &options)
        .unwrap()
        .layout_dump
        .root
        .children
        .into_iter()
        .find(|n| n.tag == "body")
        .unwrap()
}

fn check(box_node: &BoxNode, [x, y, width, height]: [f64; 4]) {
    assert_eq!(
        box_node.rect,
        Rect {
            x,
            y,
            width,
            height
        },
        "{}",
        box_node.path
    );
}

#[test]
fn sticky_bottom_is_pushed_into_the_viewport() {
    let b = body("<div style='height:400px'></div><div style='position:sticky;bottom:10px;height:20px'></div>");
    // 约束：视口底边 300 - 10 = 290；正常位置 [400, 420]，上移 130。
    check(&b.children[1], [0., 270., 400., 20.]);
}

#[test]
fn sticky_offset_is_limited_by_the_containing_block() {
    let b = body("<div style='margin-top:400px;height:60px'><div style='height:20px'></div><div style='position:sticky;bottom:10px;height:20px'></div></div>");
    // 粘性容器内容盒 [400, 460]，最多上移到容器顶边。
    check(&b.children[0].children[1], [0., 400., 400., 20.]);
}

#[test]
fn sticky_top_inside_a_scroll_container_uses_its_content_box() {
    let b = body("<div style='overflow:hidden;height:100px;padding:10px'><div style='height:5px'></div><div style='position:sticky;top:30px;height:20px'></div><div style='height:200px'></div></div>");
    // 约束矩形为滚动容器内容盒 [10, 110]，top 限 40；正常位置 15，下移 25。
    check(&b.children[0].children[1], [10., 40., 380., 20.]);
}

#[test]
fn sticky_without_violation_stays_in_flow() {
    let b = body(
        "<div style='height:100px'></div><div style='position:sticky;top:10px;height:20px'></div>",
    );
    check(&b.children[1], [0., 100., 400., 20.]);
}

#[test]
fn filter_and_containment_establish_containing_blocks() {
    let cases = [
        "filter:blur(1px)",
        "backdrop-filter:blur(2px)",
        "perspective:100px",
        "translate:0",
        "will-change:transform",
        "contain:paint",
        "contain:layout",
        "content-visibility:auto",
    ];
    for decl in cases {
        let b = body(&format!(
            "<div style='margin-top:20px;height:50px;{decl}'><div style='position:fixed;top:5px;left:6px;width:10px;height:10px'></div></div>"
        ));
        check(&b.children[0].children[0], [6., 25., 10., 10.]);
    }
}

#[test]
fn will_change_position_contains_only_absolute_descendants() {
    let b = body("<div style='margin-top:20px;height:50px;will-change:position'><div style='position:absolute;top:5px;left:6px;width:10px;height:10px'></div><div style='position:fixed;top:5px;left:6px;width:10px;height:10px'></div></div>");
    check(&b.children[0].children[0], [6., 25., 10., 10.]);
    check(&b.children[0].children[1], [6., 5., 10., 10.]);
}

#[test]
fn container_type_does_not_establish_a_containing_block() {
    let b = body("<div style='margin-top:20px;height:50px;container-type:inline-size'><div style='position:absolute;top:5px;left:6px;width:10px;height:10px'></div></div>");
    check(&b.children[0].children[0], [6., 5., 10., 10.]);
}

#[test]
fn stable_scrollbar_gutter_shrinks_the_content_box() {
    let b = body(concat!(
        "<div style='overflow:auto;scrollbar-gutter:stable;width:200px;height:50px'><div style='height:10px'></div></div>",
        "<div style='overflow:hidden;scrollbar-gutter:stable both-edges;width:200px;height:50px'><div style='height:10px'></div></div>",
        "<div style='overflow:auto;scrollbar-gutter:stable;scrollbar-width:thin;width:200px;height:50px'><div style='height:10px'></div></div>",
        "<div style='overflow:visible;scrollbar-gutter:stable;width:200px;height:50px'><div style='height:10px'></div></div>",
        "<div dir='rtl' style='overflow:auto;scrollbar-gutter:stable;width:200px;height:50px'><div style='height:10px'></div></div>",
    ));
    check(&b.children[0].children[0], [0., 0., 185., 10.]);
    check(&b.children[1].children[0], [15., 50., 170., 10.]);
    check(&b.children[2].children[0], [0., 100., 190., 10.]);
    check(&b.children[3].children[0], [0., 150., 200., 10.]);
    check(&b.children[4].children[0], [15., 200., 185., 10.]);
}

#[test]
fn absolute_containing_block_excludes_the_gutter() {
    let b = body("<div style='position:relative;overflow:auto;scrollbar-gutter:stable;width:200px;height:50px'><div style='position:absolute;right:0;top:0;width:20px;height:10px'></div></div>");
    check(&b.children[0].children[0], [165., 0., 20., 10.]);
}

#[test]
fn size_containment_uses_contain_intrinsic_size() {
    let b = body("<div style='position:absolute;contain:size;contain-intrinsic-size:50px 30px'><div style='width:300px;height:100px'></div></div>");
    check(&b.children[0], [0., 0., 50., 30.]);
}

#[test]
fn content_visibility_hidden_collapses_to_intrinsic_size() {
    let b = body("<div style='content-visibility:hidden'><div style='height:100px'></div></div><div style='height:5px'></div>");
    check(&b.children[0], [0., 0., 400., 0.]);
    check(&b.children[1], [0., 0., 400., 5.]);
}

#[test]
fn content_visibility_auto_skips_only_far_from_the_viewport() {
    let near = body("<div style='height:350px'></div><div style='content-visibility:auto;contain-intrinsic-size:auto 40px'><div style='height:100px'></div></div>");
    check(&near.children[1], [0., 350., 400., 100.]);
    let far = body("<div style='height:1000px'></div><div style='content-visibility:auto;contain-intrinsic-size:auto 40px'><div style='height:100px'></div></div>");
    check(&far.children[1], [0., 1000., 400., 40.]);
}

#[test]
fn webkit_line_clamp_cuts_the_block_after_the_clamped_line() {
    let words = "a a a a a a a a a a a a a a a a a a a a a a a a";
    let b = body(&format!(
        "<div style='display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;width:60px'>{words}</div><div style='width:60px'>a<br>a</div><div style='width:60px'>{words}</div>"
    ));
    let two_lines = b.children[1].rect.height;
    assert_eq!(b.children[0].rect.height, two_lines);
    assert!(b.children[2].rect.height > two_lines);
}

#[test]
fn webkit_line_clamp_without_following_content_does_not_clamp() {
    let b = body("<div style='display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;width:200px'><p style='margin:0'>one</p><p style='margin:0'>two</p></div><div style='width:200px'><p style='margin:0'>one</p><p style='margin:0'>two</p></div>");
    assert_eq!(b.children[0].rect.height, b.children[1].rect.height);
}

#[test]
fn unprefixed_line_clamp_is_ignored() {
    let words = "a a a a a a a a a a a a a a a a a a a a a a a a";
    let b = body(&format!(
        "<div style='line-clamp:2;width:60px'>{words}</div><div style='width:60px'>{words}</div>"
    ));
    assert_eq!(b.children[0].rect.height, b.children[1].rect.height);
}
