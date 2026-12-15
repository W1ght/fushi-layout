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
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    // 行数相关的用例在同一锁定字体下互相比较：引擎没有隐式的系统后备字体，
    // 不声明字体的文字前进量为零（整段落在一行）。
    let html = format!(
        "<!doctype html><link rel=stylesheet href=fonts.css><body style='margin:0;font-family:var(--fl-font-latin)'>{content}</body>"
    );
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    render_html(&html, &fonts, &options)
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

/// 竖排的行内轴是物理竖直方向，稳定槽在上下两侧（Blink `ComputeScrollbarsInternal` 的横向
/// 滚动条一侧，`BorderScrollbarPadding` 从内容盒扣除）。期望值为 CfT 158（--hide-scrollbars）
/// 实测：子元素相对容器边框盒的 [x, y, 宽, 高] 与容器边框盒的宽高。
#[test]
fn stable_scrollbar_gutter_in_vertical_writing_modes_takes_the_inline_ends() {
    let b = body(concat!(
        // vertical-lr RTL：行内起点在下，子元素贴住下侧槽之上。
        "<div style='writing-mode:vertical-lr;direction:rtl;overflow:hidden;scrollbar-gutter:stable both-edges;height:120px'><div style='width:10px;height:50px'></div></div>",
        // vertical-rl、指定内边距：槽在内边距与边框之间。
        "<div style='writing-mode:vertical-rl;overflow:hidden;scrollbar-gutter:stable;height:200px;width:100px;border:5px solid;padding:3px 7px'><div style='width:10px;height:150px'></div></div>",
        // 百分比高度以扣掉两侧槽的内容盒为基准。
        "<div style='writing-mode:vertical-rl;overflow:hidden;scrollbar-gutter:stable both-edges;height:100px;width:50px'><div style='width:10px;height:50px'></div><div style='height:100%;width:10px'></div></div>",
        // 正交流里 auto 高度的适应内容尺寸含槽。
        "<div style='writing-mode:vertical-lr;overflow:hidden;scrollbar-gutter:stable both-edges;width:50px;border:2px solid'><div style='width:10px;height:50px'></div></div>",
        // 弹性与网格容器同样扣槽。
        "<div style='writing-mode:vertical-lr;display:flex;overflow:hidden;scrollbar-gutter:stable both-edges;width:50px;height:100px'><div style='width:10px;flex:1'></div></div>",
        "<div style='writing-mode:vertical-lr;display:grid;overflow:hidden;scrollbar-gutter:stable;width:50px;height:100px'><div style='width:10px'></div></div>",
        // min-height 约束含槽的尺寸，再扣槽。
        "<div style='writing-mode:vertical-lr;overflow:hidden;scrollbar-gutter:stable;width:50px;height:100px;box-sizing:border-box;padding:5px;min-height:150px'><div style='width:10px;height:100%'></div></div>",
    ));
    let want: [([f64; 4], [f64; 2]); 7] = [
        ([0., 55., 10., 50.], [10., 120.]),
        ([102., 8., 10., 150.], [124., 216.]),
        ([30., 15., 10., 70.], [50., 100.]),
        ([2., 17., 10., 50.], [54., 84.]),
        ([0., 15., 10., 70.], [50., 100.]),
        ([0., 0., 10., 85.], [50., 100.]),
        ([5., 5., 10., 125.], [50., 150.]),
    ];
    for (i, (child, size)) in want.into_iter().enumerate() {
        let c = &b.children[i];
        let k = c.children.last().unwrap();
        assert_eq!(
            [
                k.rect.x - c.rect.x,
                k.rect.y - c.rect.y,
                k.rect.width,
                k.rect.height
            ],
            child,
            "第 {i} 个容器的子元素"
        );
        assert_eq!([c.rect.width, c.rect.height], size, "第 {i} 个容器");
    }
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

/// 按标签深度优先找第一个节点。
fn find<'a>(node: &'a BoxNode, tag: &str) -> Option<&'a BoxNode> {
    if node.tag == tag {
        return Some(node);
    }
    node.children.iter().find_map(|c| find(c, tag))
}

#[test]
fn webkit_line_clamp_in_vertical_writing_mode_cuts_the_block_width() {
    let words = "a a a a a a a a a a a a a a a a a a a a a a a a";
    let b = body(&format!(
        "<div style='writing-mode:vertical-rl;display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;height:60px'>{words}</div><div style='writing-mode:vertical-rl;height:60px'>a<br>a</div><div style='writing-mode:vertical-rl;height:60px'>{words}</div>"
    ));
    let two_columns = b.children[1].rect.width;
    assert_eq!(b.children[0].rect.width, two_columns);
    assert!(b.children[2].rect.width > two_columns);
}

#[test]
fn vertical_line_clamp_keeps_the_block_start_side() {
    let words = "a a a a a a a a a a a a a a a a a a a a a a a a";
    let b = body(&format!(
        "<div style='writing-mode:vertical-rl;display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:1;height:60px'><p style='margin:0'>{words}</p></div>"
    ));
    // vertical-rl 的块轴起点在右：截断后段落的右边仍贴住截断根内容盒的右边。
    let root = &b.children[0];
    let p = &root.children[0];
    assert_eq!(p.rect.x + p.rect.width, root.rect.x + root.rect.width);
    assert_eq!(p.rect.width, root.rect.width);
}

#[test]
fn stable_scrollbar_gutter_shrinks_flex_and_grid_containers() {
    let b = body(concat!(
        "<div style='display:flex;overflow:auto;scrollbar-gutter:stable;width:200px;height:50px'><div style='flex:1;height:10px'></div></div>",
        "<div style='display:flex;overflow:hidden;scrollbar-gutter:stable both-edges;width:200px;height:50px'><div style='flex:1;height:10px'></div></div>",
        "<div dir='rtl' style='display:flex;overflow:auto;scrollbar-gutter:stable;width:200px;height:50px'><div style='flex:1;height:10px'></div></div>",
        "<div style='display:grid;overflow:auto;scrollbar-gutter:stable;width:200px;height:50px'><div style='height:10px'></div></div>",
    ));
    check(&b.children[0].children[0], [0., 0., 185., 10.]);
    check(&b.children[1].children[0], [15., 50., 170., 10.]);
    check(&b.children[2].children[0], [15., 100., 185., 10.]);
    check(&b.children[3].children[0], [0., 150., 185., 10.]);
    // 容器自身的边框盒不变。
    check(&b.children[0], [0., 0., 200., 50.]);
}

/// 表格与第一个单元格（及第一个行组）相对表格边框盒的矩形。
fn table_parts(table_style: &str, cell: &str) -> ([f64; 4], [f64; 4], [f64; 4]) {
    let b = body(&format!(
        "<table style='{table_style}'><tbody><tr><td style='padding:0'>{cell}</td></tr></tbody></table>"
    ));
    let t = find(&b, "table").unwrap().rect;
    let rel = |r: Rect| [r.x - t.x, r.y - t.y, r.width, r.height];
    (
        [0., 0., t.width, t.height],
        rel(find(&b, "td").unwrap().rect),
        rel(find(&b, "tbody").unwrap().rect),
    )
}

#[test]
fn stable_scrollbar_gutter_on_tables_follows_the_hidden_only_rule() {
    // 期望值均为 CfT 158（Linux，--hide-scrollbars，即参考端启动参数）的 getBoundingClientRect 实测。
    // Blink `TableLayoutAlgorithm::Layout` 用不含滚动条的 `BorderPadding()` 求列宽与表格尺寸，
    // `GenerateFragment` 才用 `BorderScrollbarPadding()` 放置行组：槽不让列变窄，只把网格往行内终点推，
    // 行组的宽度扣掉槽。表格只保留 overflow: hidden（滚动容器）；auto / scroll 计算为 visible。
    let block = "<div style='height:10px'></div>";
    let base = "border-spacing:0;width:200px;scrollbar-gutter:stable";
    for (overflow, section) in [("hidden", 185.), ("auto", 200.), ("scroll", 200.)] {
        let (table, td, tbody) = table_parts(&format!("{base};overflow:{overflow}"), block);
        assert_eq!(table, [0., 0., 200., 10.], "overflow:{overflow}");
        assert_eq!(td, [0., 0., 200., 10.], "overflow:{overflow}");
        assert_eq!(tbody, [0., 0., section, 10.], "overflow:{overflow}");
    }
    // both-edges：行内起点一侧的槽把单元格右移 15，宽度不变（溢出表格）；行组宽 200 - 30。
    let gutter = "border-spacing:0;overflow:hidden;scrollbar-gutter:stable both-edges";
    let (table, td, tbody) = table_parts(&format!("{gutter};width:200px"), block);
    assert_eq!(table, [0., 0., 200., 10.]);
    assert_eq!(td, [15., 0., 200., 10.]);
    assert_eq!(tbody, [15., 0., 170., 10.]);
    // 边框 5、内边距 3：border-box 与 content-box 都不为槽多留宽度。
    let edges = "border:5px solid;padding:3px";
    let (table, td, tbody) = table_parts(
        &format!("{gutter};width:200px;box-sizing:border-box;{edges}"),
        block,
    );
    assert_eq!(table, [0., 0., 200., 26.]);
    assert_eq!(td, [23., 8., 184., 10.]);
    assert_eq!(tbody, [23., 8., 154., 10.]);
    let (table, td, tbody) = table_parts(
        &format!("{gutter};width:200px;box-sizing:content-box;{edges}"),
        block,
    );
    assert_eq!(table, [0., 0., 216., 26.]);
    assert_eq!(td, [23., 8., 200., 10.]);
    assert_eq!(tbody, [23., 8., 170., 10.]);
    // 合并边框：外缘半宽 2.5，内边距不生效。
    let (table, td, _) = table_parts(
        &format!("{gutter};width:200px;border-collapse:collapse;border:5px solid"),
        block,
    );
    assert_eq!(table, [0., 0., 200., 20.]);
    assert_eq!(td, [17.5, 2.5, 195., 15.]);
    // 间距 4、内边距 2、auto 宽度：槽不计入内在尺寸。
    let wide = "<div style='width:100px;height:10px'></div>";
    let (table, td, _) = table_parts(&format!("{gutter};border-spacing:4px;padding:2px"), wide);
    assert_eq!(table, [0., 0., 112., 22.]);
    assert_eq!(td, [21., 6., 100., 10.]);
    // 竖排：行内轴为竖直方向，槽在上下两侧，单元格下移 15，高度不变。
    let square = "<div style='width:100px;height:100px'></div>";
    let (table, td, tbody) = table_parts(
        &format!("{gutter};writing-mode:vertical-rl;height:200px"),
        square,
    );
    assert_eq!(table, [0., 0., 100., 200.]);
    assert_eq!(td, [0., 15., 100., 200.]);
    assert_eq!(tbody, [0., 15., 100., 170.]);
    // RTL：槽在左侧（行内终点一侧），网格从右边起排、单元格（列宽仍按 200）伸出到左侧槽外 0..200，
    // 行组 [15, 200]。Blink `UpdateScrollOrigin` 把左侧的槽计入滚动原点，可见尺寸不扣槽，所以
    // scrollLeft 的取值区间是 [−15, −15]（both-edges 为 [−30, −30]），初始偏移 0 被夹成 −15 / −30，
    // 内容整体右移：CfT 158 实测 stable 下 td = [15, 0, 200, 10]、tbody = [30, 0, 185, 10]、
    // scrollLeft = −15；both-edges 下 td = [15, 0, 200, 10]、tbody = [45, 0, 170, 10]、scrollLeft = −30。
    let rtl = "border-spacing:0;overflow:hidden;width:200px;direction:rtl";
    let (table, td, tbody) = table_parts(&format!("{rtl};scrollbar-gutter:stable"), block);
    assert_eq!(table, [0., 0., 200., 10.]);
    assert_eq!(td, [15., 0., 200., 10.]);
    assert_eq!(tbody, [30., 0., 185., 10.]);
    let (table, td, tbody) =
        table_parts(&format!("{rtl};scrollbar-gutter:stable both-edges"), block);
    assert_eq!(table, [0., 0., 200., 10.]);
    assert_eq!(td, [15., 0., 200., 10.]);
    assert_eq!(tbody, [45., 0., 170., 10.]);
}

#[test]
fn rtl_stable_gutter_moves_the_initial_scroll_position() {
    // CfT 158（--hide-scrollbars）实测的子元素相对容器边框盒的位置：dir=rtl、overflow:hidden、
    // width:200px、border:5px。stable：内容 190 宽时 scrollLeft = −5，子元素在 x = 20；内容 150 宽
    // 时没有溢出，scrollLeft = 0，子元素在 55；内容 250 宽时 scrollLeft = −15，子元素在 −30。
    // both-edges：内容 190 宽时 scrollLeft = −20，子元素在 20。LTR both-edges 不动（20）。
    let b = body(concat!(
        "<div dir=rtl style='overflow:hidden;scrollbar-gutter:stable;width:200px;border:5px solid'><div style='width:190px;height:10px'></div></div>",
        "<div dir=rtl style='overflow:hidden;scrollbar-gutter:stable;width:200px;border:5px solid'><div style='width:150px;height:10px'></div></div>",
        "<div dir=rtl style='overflow:hidden;scrollbar-gutter:stable;width:200px;border:5px solid'><div style='width:250px;height:10px'></div></div>",
        "<div dir=rtl style='overflow:hidden;scrollbar-gutter:stable both-edges;width:200px;border:5px solid'><div style='width:190px;height:10px'></div></div>",
        "<div dir=ltr style='overflow:hidden;scrollbar-gutter:stable both-edges;width:200px;border:5px solid'><div style='width:250px;height:10px'></div></div>",
    ));
    for (i, x) in [20., 55., -30., 20., 20.].into_iter().enumerate() {
        let c = &b.children[i];
        let k = &c.children[0];
        assert_eq!(
            [k.rect.x - c.rect.x, k.rect.y - c.rect.y],
            [x, 5.],
            "第 {i} 个容器"
        );
    }
}

#[test]
fn content_visibility_auto_uses_a_150_percent_viewport_margin() {
    // 视口 300 高：锁定矩形 [600, 640] 外扩 450 后与视口相交，解锁。
    let b = body("<div style='height:600px'></div><div style='content-visibility:auto;contain-intrinsic-size:auto 40px'><div style='height:100px'></div></div>");
    check(&b.children[1], [0., 600., 400., 100.]);
}

#[test]
fn content_visibility_auto_intersection_is_judged_on_the_locked_layout() {
    // 先按全部锁定排版：第二个元素锁定时位于 40，与视口相交，所以两者都解锁；
    // 解锁后它被第一个元素推到 1000，也不会在首帧重新锁定。
    let b = body(concat!(
        "<div style='content-visibility:auto;contain-intrinsic-size:auto 40px'><div style='height:1000px'></div></div>",
        "<div style='content-visibility:auto;contain-intrinsic-size:auto 40px'><div style='height:100px'></div></div>",
    ));
    check(&b.children[0], [0., 0., 400., 1000.]);
    check(&b.children[1], [0., 1000., 400., 100.]);
}

#[test]
fn nested_content_visibility_auto_is_observed_after_its_ancestor_unlocks() {
    let b = body("<div style='content-visibility:auto;contain-intrinsic-size:auto 10px'><div style='content-visibility:auto;contain-intrinsic-size:auto 20px'><div style='height:100px'></div></div></div>");
    check(&b.children[0].children[0], [0., 0., 400., 100.]);
    check(&b.children[0], [0., 0., 400., 100.]);
}
