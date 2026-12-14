//! 多栏容器中第一栏的几何，和跨栏片段导出相互独立。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::BoxNode;
use std::path::Path;

fn layout(container: &str, children: &str) -> BoxNode {
    let html = format!(
        r#"<!DOCTYPE html><style>
        body {{ margin:0 }} section {{ width:320px; height:140px; column-fill:auto; {container} }}
        </style><section>{children}</section>"#
    );
    let opts = RenderOptions {
        case_id: "unit/multicol.html".into(),
        viewport_width: 480.,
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
    root.children[1].children[0].clone()
}

#[test]
fn column_boxes_are_independent_formatting_contexts() {
    for css in ["column-width: 480px", "column-count:1", "columns: 2"] {
        let section = layout(css, "<div style='height:20px;margin:24px 0'></div>");
        assert_eq!(section.rect.y, 0., "{css}");
        assert_eq!(section.children[0].rect.y, 24., "{css}");
    }
    let section = layout(
        "columns:1; height:auto",
        "<div style='height:20px;margin:10px 0'></div>",
    );
    assert_eq!(section.rect.height, 40.);
}

#[test]
fn used_track_width_uses_count_width_and_resolved_gap() {
    for (css, expected) in [
        ("columns: 2", 152.),
        ("column-count:2;gap:5px 0", 160.),
        ("columns:2 80px;column-gap:10%", 144.),
        ("columns:90px 6;column-gap:10px", 100.),
        ("column-width:calc(50px + 40px);gap:10px", 100.),
        ("column-count:2;columns:auto", 320.),
        ("columns:2;columns:3 4;column-count:0", 152.),
        ("columns:2;column-gap:0;column-gap:normal", 152.),
    ] {
        let section = layout(css, "<div style='height:6px'></div>");
        assert_eq!(section.rect.width, 320., "{css}");
        assert_eq!(section.children[0].rect.width, expected, "{css}");
    }
}

#[test]
fn rtl_and_positioned_children_use_their_respective_containing_blocks() {
    let section = layout(
        "direction:rtl; position:relative; columns:2; column-gap:20px; padding:0 10px",
        "<div style='width:50%;height:16px'></div><aside style='position:absolute;top:0;left:0;width:50%;height:12px'></aside>",
    );
    assert_eq!(section.children[0].rect.width, 75.);
    assert_eq!(section.children[0].rect.x, 255.);
    assert_eq!(section.children[1].rect.x, 0.);
    assert_eq!(section.children[1].rect.width, 170.);
}

#[test]
fn avoid_moves_a_box_with_its_content_and_consumes_its_margin() {
    let section = layout(
        "columns:2;column-gap:20px;height:60px",
        "<div style='height:35px'></div><div style='break-inside:avoid;margin-top:5px'><div style='height:30px'></div></div><div style='height:12px'></div>",
    );
    assert_eq!(section.children[1].rect.x, 170.);
    assert_eq!(section.children[1].rect.y, 0.);
    assert_eq!(
        section.children[1].children[0].rect,
        section.children[1].rect
    );
    assert_eq!(section.children[2].rect.y, 30.);
}

#[test]
fn tall_avoid_paragraph_splits_at_real_lines_with_paint_and_following_box() {
    use fl_engine::display_list::DisplayItem;
    let opts = RenderOptions {
        case_id: "unit/columns-lines.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = r#"<!doctype html><style>
      @font-face{font-family:Test;src:url(assets/ahem.woff)}
      body{margin:0}
      section{columns:2;column-gap:10px;column-fill:auto;width:90px;height:30px}
      p{font-family:Test;font-size:10px;line-height:10px;word-break:break-all;
        margin:0;break-inside:avoid;background-color:#112233}
    </style><section><p>XXXXXXXXXXXXXXXX</p><div style="height:5px"></div></section>"#;
    let out = render_html(html, &base, &opts).unwrap();
    let section = &out.layout_dump.root.children[1].children[0];
    let p = &section.children[0];
    // 四行分配为两行加两行，避免在第二列只剩一行。
    assert_eq!((p.rect.width, p.rect.height), (90., 30.));
    assert_eq!(
        (section.children[1].rect.x, section.children[1].rect.y),
        (50., 20.)
    );
    let clusters = &p.texts[0].clusters;
    assert_eq!(clusters.len(), 16);
    assert_eq!(clusters[0].rects[0].x, 0.);
    assert_eq!(clusters[8].rects[0].x, 50.);
    assert_eq!(clusters[8].rects[0].y, clusters[0].rects[0].y);
    let mut glyphs = Vec::new();
    let mut backgrounds = Vec::new();
    for item in &out.display_list.items {
        match item {
            DisplayItem::GlyphRun { glyphs: g, .. } => glyphs.extend(g),
            DisplayItem::FillRect {
                rect,
                color: [17, 34, 51, 255],
            } => backgrounds.push(rect.width),
            _ => {}
        }
    }
    assert_eq!(backgrounds, vec![40., 40.]);
    assert_eq!(glyphs.len(), 16);
    assert_eq!(glyphs[8].x, 50.);
    assert_eq!(glyphs[8].y, glyphs[0].y);
}

/// 取前两个子盒的 (x, y)。容器宽 320px、高 140px，两栏、栏距 20px，故第二栏起点 x = 170。
fn positions(container: &str, children: &str) -> Vec<(f64, f64)> {
    layout(container, children)
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y))
        .collect()
}

#[test]
fn forced_column_breaks_use_every_spelling_and_ignore_page_values() {
    let two = "columns:2;column-gap:20px";
    for (first, second, expected) in [
        ("", "break-before:column", (170., 0.)),
        ("break-after:column", "", (170., 0.)),
        ("-webkit-column-break-after:always", "", (170., 0.)),
        ("", "-webkit-column-break-before:always", (170., 0.)),
        // 分栏上下文里页级取值不构成强制断点（Blink IsForcedBreakValue）。
        ("", "break-before:page", (0., 20.)),
        ("page-break-after:always", "", (0., 20.)),
        ("", "break-before:left", (0., 20.)),
        // 更高优先级的避免值不会抹掉另一侧的强制断点。
        ("break-after:avoid", "break-before:column", (170., 0.)),
    ] {
        let html = format!(
            "<div style='height:20px;{first}'></div><div style='height:20px;{second}'></div>"
        );
        assert_eq!(positions(two, &html)[1], expected, "{first} | {second}");
    }
}

#[test]
fn forced_break_propagates_from_first_and_last_children() {
    let two = "columns:2;column-gap:20px";
    let section = layout(
        two,
        "<div style='height:20px'></div><div><div style='height:10px;break-before:column'></div></div>",
    );
    assert_eq!(
        (section.children[1].rect.x, section.children[1].rect.y),
        (170., 0.)
    );
    assert_eq!(section.children[1].children[0].rect.x, 170.);
    let section = layout(
        two,
        "<div><div style='height:10px;break-after:column'></div></div><div style='height:20px'></div>",
    );
    assert_eq!(
        (section.children[1].rect.x, section.children[1].rect.y),
        (170., 0.)
    );
    // 传播到多栏容器本身的 break-before 不在碎片化根上生效。
    assert_eq!(
        positions(two, "<div style='height:10px;break-before:column'></div>")[0],
        (0., 0.)
    );
}

#[test]
fn forced_break_inside_a_fitting_container_still_fragments_it() {
    let section = layout(
        "columns:2;column-gap:20px",
        "<div><div style='height:10px'></div><div style='height:10px;break-before:column'></div></div>",
    );
    let outer = &section.children[0];
    assert_eq!(
        (outer.children[1].rect.x, outer.children[1].rect.y),
        (170., 0.)
    );
    // 外层盒跨两栏，并集从第一栏顶到第二栏片段底。
    assert_eq!((outer.rect.x, outer.rect.width), (0., 320.));
}

#[test]
fn margin_after_a_forced_break_is_kept() {
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:20px'></div><div style='height:20px;margin-top:15px;break-before:column'></div>",
    );
    assert_eq!(p[1], (170., 15.));
}

#[test]
fn avoid_after_heading_moves_it_with_the_following_box() {
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:100px'></div><div style='height:20px;break-after:avoid'></div><div style='height:30px;break-inside:avoid'></div>",
    );
    assert_eq!(p[1], (170., 0.));
    assert_eq!(p[2], (170., 20.));
    // 两个连续的 avoid 一起回退到最近的可断点。
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:90px'></div><div style='height:10px;break-after:avoid'></div><div style='height:20px;break-after:avoid'></div><div style='height:30px;break-inside:avoid'></div>",
    );
    assert_eq!(p[1], (170., 0.));
    assert_eq!(p[2], (170., 10.));
    assert_eq!(p[3], (170., 30.));
    // 回退到栏顶也找不到可断点时放宽 avoid，原地断开。
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:120px;break-after:avoid'></div><div style='height:30px;break-inside:avoid'></div>",
    );
    assert_eq!(p[0], (0., 0.));
    assert_eq!(p[1], (170., 0.));
    // avoid-page 在分栏上下文里不要求避免断开。
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:100px'></div><div style='height:20px;break-after:avoid-page'></div><div style='height:30px;break-inside:avoid'></div>",
    );
    assert_eq!(p[1], (0., 100.));
    assert_eq!(p[2], (170., 0.));
}
