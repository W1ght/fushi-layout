//! 通过正常层叠入口检查绘制属性，避免各自解析通过但相互覆盖错误。
use fl_engine::{
    dom::DomTree,
    fonts::FontRegistry,
    style::{load_document_styles, ComputedStyle, Overflow},
};
use std::path::Path;

fn style(parent: &str, child: &str) -> ComputedStyle {
    let dom = DomTree::parse(&format!(
        r#"<!doctype html><style>body {{ {parent} }} div {{ {child} }}</style><div></div>"#
    ));
    let mut fonts = FontRegistry::new();
    let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
    let mut all = engine.compute_tree_with_viewport(&dom, 360., 640.);
    let id = all
        .keys()
        .copied()
        .find(|&id| dom.tag_name(id) == Some("div"))
        .unwrap();
    all.remove(&id).unwrap()
}

#[test]
fn effects_need_explicit_inheritance() {
    let parent = "opacity:42%; overflow:hidden clip; font-size:16px; border-radius:1em / 25%";
    let regular = style(parent, "font-size:32px");
    assert_eq!(regular.opacity, 1.);
    assert!(!regular.overflow_x.clips() && !regular.overflow_y.clips());
    assert_eq!(regular.resolved_border_radii(100., 40.), [[0.; 2]; 4]);

    let inherited = style(
        parent,
        "font-size:32px; opacity:inherit; overflow:inherit; border-radius:inherit",
    );
    assert_eq!(inherited.opacity, 0.42);
    assert_eq!(inherited.overflow_x, Overflow::Hidden);
    assert_eq!(inherited.overflow_y, Overflow::Hidden);
    assert_eq!(inherited.resolved_border_radii(100., 40.), [[16., 10.]; 4]);
    let unset=style(parent,"opacity:0; opacity:unset; overflow:auto; overflow:unset; border-radius:2em; border-radius:initial");
    assert_eq!(unset.opacity, 1.);
    assert!(!unset.overflow_scroll_or_clip);
    assert_eq!(unset.resolved_border_radii(10., 10.), [[0.; 2]; 4]);
}

#[test]
fn overflow_pair_converts_only_after_cascade() {
    let a = style("", "overflow: hidden; overflow-x:visible; overflow-y:clip");
    assert_eq!(a.overflow_x, Overflow::Visible);
    assert_eq!(a.overflow_y, Overflow::Clip);
    assert!(!a.overflow_scroll_or_clip);
    assert!(a.overflow_y.clips());
    let b = style("", "overflow-x:scroll; overflow:clip garbage");
    assert_eq!(b.overflow_x, Overflow::Scroll);
    assert_eq!(b.overflow_y, Overflow::Auto);
    assert!(b.overflow_scroll_or_clip);
    let c = style(
        "",
        "overflow-inline:clip; overflow-block:visible; writing-mode:vertical-rl",
    );
    assert_eq!(c.overflow_x, Overflow::Visible);
    assert_eq!(c.overflow_y, Overflow::Clip);
}

#[test]
fn radii_resolve_in_border_box_and_share_one_reduction_factor() {
    let a = style("", "border-radius:80% 45% 15% / 10px 20px 5px 5px");
    assert_eq!(
        a.resolved_border_radii(100., 50.),
        [[64., 8.], [36., 16.], [12., 4.], [36., 4.]]
    );
    let b = style(
        "",
        "border-radius:10px / 20px; border:solid; border-width:1px 2px 3px 4px",
    );
    assert_eq!(
        b.resolved_padding_radii(100., 50.),
        [[6., 19.], [8., 19.], [8., 17.], [6., 17.]]
    );
}

#[test]
fn logical_corners_and_invalid_shorthands() {
    let a=style("","border-radius:1px; border-start-start-radius:12px 5px; direction:rtl; writing-mode:vertical-rl; border-radius:5px -2px");
    assert_eq!(
        a.resolved_border_radii(100., 50.),
        [[1., 1.], [1., 1.], [12., 5.], [1., 1.]]
    );
    let b=style("--r:calc(50% - 2px)","border-radius: var(--r) / calc(50% / 2); border-radius:1px / 2px / 3px; border-top-right-radius: 0 8px");
    assert_eq!(
        b.resolved_border_radii(80., 40.),
        [[38., 10.], [0., 0.], [38., 10.], [38., 10.]]
    );
}

#[test]
fn opacity_clips_and_cascades() {
    assert_eq!(style("", "opacity:-2;opacity:NaN").opacity, 0.);
    assert_eq!(style("", "opacity:130%").opacity, 1.);
    assert_eq!(
        style("--alpha:25%", "opacity:var(--alpha) !important; opacity:1").opacity,
        0.25
    );
}

#[test]
fn inherited_current_color_uses_the_childs_foreground() {
    let a = style(
        "background: currentColor; border:3px solid; border-left-color:purple; color:red",
        "background-color:inherit; border:inherit; color:blue",
    );
    assert_eq!(a.border_width, [3.; 4]);
    assert_eq!(a.background_color, [0, 0, 255, 255]);
    assert_eq!(
        a.border_colors(),
        [
            [0, 0, 255, 255],
            [0, 0, 255, 255],
            [0, 0, 255, 255],
            [128, 0, 128, 255]
        ]
    );
    let b = style(
        "color:green",
        "border-top:2px solid currentColor; border-bottom:2px solid red",
    );
    assert_eq!(b.border_color, [0, 128, 0, 255]);
    assert_eq!(b.border_colors()[2], [255, 0, 0, 255]);
}

#[test]
fn invalid_border_values_do_not_reset_valid_sides() {
    let a=style("","border:2px solid black; border-color:red blue #00ff00; border-left:4px solid red blue; border-width:-1px 3px; border-color:orange invalid; border-style:solid invalid;");
    assert_eq!(a.border_width, [2.; 4]);
    assert_eq!(
        a.border_colors(),
        [
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255]
        ]
    );
}

#[test]
fn logical_colors_map_to_physical_sides_after_writing_mode() {
    let a=style("","border:solid; border-block-color:blue yellow; border-inline-color:red green; direction:rtl; writing-mode:vertical-rl; border-right-color:purple !important; border-block-start-color:black");
    assert_eq!(
        a.border_colors(),
        [
            [0, 128, 0, 255],
            [128, 0, 128, 255],
            [255, 0, 0, 255],
            [255, 255, 0, 255]
        ]
    );
    let b = style(
        "",
        "border:solid blue; border-inline:1px solid red; border-inline-end:initial; direction:rtl",
    );
    assert_eq!(b.border_width, [3., 1., 3., 0.]);
    assert_eq!(b.border_colors()[1], [255, 0, 0, 255]);
}
