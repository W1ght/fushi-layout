//! 网格布局的内容贡献、分数列、对齐和视口条件。
use fl_engine::{layout::LayoutOutput, render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn render(css: &str, body: &str, width: f64) -> LayoutOutput {
    let html = format!(
        r#"<!doctype html><style>@font-face{{font-family:probe;src:url(tests/corpus/assets/ahem.woff)}}body{{margin:0;font:10px/1 probe;font-family:probe;line-height:1;font-size:10px}}section{{display:grid}}{css}</style><body><section>{body}</section>"#
    );
    render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "test".into(),
            viewport_width: width,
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
    )
    .unwrap()
}

#[test]
fn auto_width_is_shared_and_center_uses_each_row_height() {
    let out=render("section{grid-template-columns:auto 1fr;gap:4px 10px;align-items:center} .big{font-size:20px}","<span class=big>XX</span><span>X</span><span>XXXXX</span><span>X</span>",360.);
    let grid = &out.layout_dump.root.children[1].children[0];
    assert_eq!(grid.children[0].rect.width, 50.);
    assert_eq!(grid.children[1].rect.x, 60.);
    assert_eq!(grid.children[1].rect.width, 300.);
    assert_eq!(grid.children[1].rect.y, 5.);
    assert_eq!(grid.children[2].rect.y, 24.);
    assert_eq!(grid.rect.height, 34.);
}

#[test]
fn responsive_repeat_stretches_shorter_items() {
    let css="section{grid-template-columns:repeat(2,1fr);gap:6px}@media print,screen and (min-width: 40em){section{grid-template-columns:repeat(3,minmax(0,1fr))}}";
    for (vw, width) in [(360., 177.), (900., 296.)] {
        let out = render(css, "<div>X<br>X</div><div>X</div>", vw);
        let grid = &out.layout_dump.root.children[1].children[0];
        assert_eq!(grid.children[0].rect.width, width);
        assert_eq!(grid.children[1].rect.x, width + 6.);
        assert_eq!(grid.children[1].rect.height, 20.);
    }
}

#[test]
fn rtl_tracks_respect_order_bounds_and_invalid_declarations() {
    let css="section{direction:rtl;grid-template-columns:25% 1fr 2fr;grid-template-columns:repeat(1000000000,1fr)}.last{order:1}";
    let out = render(
        css,
        "<span class=last>X</span><div>X</div><span>Y</span>",
        360.,
    );
    let grid = &out.layout_dump.root.children[1].children[0];
    assert_eq!(grid.children[0].rect.width, 180.);
    assert_eq!(grid.children[0].rect.x, 0.);
    assert_eq!(grid.children[1].rect.x, 270.);
    assert_eq!(grid.children[2].rect.x, 180.);
}

#[test]
fn template_areas_place_items_out_of_source_order() {
    let css = r#"section{grid-template-columns:50px 100px;grid-template-areas:"a b" "c c"}"#;
    let out = render(
        css,
        "<div style='grid-area:c'>X</div><div style='grid-area:b'>X</div><div style='grid-area:a'>X</div>",
        360.,
    );
    let grid = &out.layout_dump.root.children[1].children[0];
    let c = &grid.children[0].rect;
    let b = &grid.children[1].rect;
    let a = &grid.children[2].rect;
    assert_eq!((c.x, c.y, c.width), (0., 10., 150.));
    assert_eq!((b.x, b.y, b.width), (50., 0., 100.));
    assert_eq!((a.x, a.y, a.width), (0., 0., 50.));
}

#[test]
fn auto_fill_and_dense_backfill() {
    let css = "section{grid-template-columns:repeat(auto-fill,100px);grid-auto-flow:row dense}.w{grid-column:span 2}";
    let out = render(
        css,
        "<div class=w>X</div><div class=w>X</div><div>X</div>",
        360.,
    );
    let grid = &out.layout_dump.root.children[1].children[0];
    // 360px 放得下 3 条 100px 轨道；第二个两格项目换行，dense 把第三项回填到第一行。
    assert_eq!(grid.children[1].rect.y, 10.);
    assert_eq!(grid.children[1].rect.x, 0.);
    assert_eq!(
        (grid.children[2].rect.x, grid.children[2].rect.y),
        (200., 0.)
    );
}

#[test]
fn negative_line_creates_leading_implicit_column() {
    let css = "section{grid-template-columns:40px 40px;grid-auto-columns:15px}div{grid-row:1}.p{grid-column:1}.n{grid-column:-4}";
    let out = render(css, "<div class=p>X</div><div class=n>X</div>", 360.);
    let grid = &out.layout_dump.root.children[1].children[0];
    // 第 -4 条线在显式网格之前，生成一条 15px 的隐式列，显式网格整体后移。
    assert_eq!(grid.children[1].rect.x, 0.);
    assert_eq!(grid.children[1].rect.width, 15.);
    assert_eq!(
        (grid.children[0].rect.x, grid.children[0].rect.width),
        (15., 40.)
    );
    assert_eq!(grid.children[0].rect.y, grid.children[1].rect.y);
}

#[test]
fn counter_scope_skips_hidden_and_restores_outer_value() {
    let out = render(
        r#"
        section{display:block;counter-reset:n 8}
        div{counter-increment:n}
        div::before{content:counter(n,decimal) ". "}
        aside{counter-reset:n}
        "#,
        "<div>X</div><article><aside><div>X</div></aside></article><div style='display:none'>X</div><div>X</div>",
        360.,
    );
    let section = &out.layout_dump.root.children[1].children[0];
    assert_eq!(section.children[0].texts[0].clusters[0].rects[0].x, 30.);
    assert_eq!(
        section.children[1].children[0].children[0].texts[0].clusters[0].rects[0].x,
        30.
    );
    assert_eq!(section.children[3].texts[0].clusters[0].rects[0].x, 40.);
}

#[test]
fn fractional_tracks_carry_remainder_forward_and_keep_the_first_origin() {
    for (tracks, widths) in [
        ("repeat(3, 1fr)", [33.328125, 33.328125, 33.328125]),
        ("repeat(3, auto)", [33.328125, 33.328125, 33.34375]),
        ("1fr 2fr 3fr", [16.65625, 33.34375, 50.]),
    ] {
        let result = render(
            &format!("section{{grid-template-columns:{tracks}}}"),
            "<div></div><div></div><div></div>",
            100.,
        );
        let grid = &result.layout_dump.root.children[1].children[0];
        for (i, &w) in widths.iter().enumerate() {
            assert_eq!(grid.children[i].rect.width, w, "{tracks} 第 {} 轨", i + 1);
            assert_eq!(grid.children[i].rect.x, widths[..i].iter().sum::<f64>());
        }
    }
}

#[test]
fn negative_free_space_keeps_space_around_and_evenly_at_the_start() {
    // 三条 50px 轨道放进 100px：剩余 -50。space-around / evenly 回退为 safe center，溢出时从起点排。
    for mode in ["space-around", "space-evenly"] {
        let out = render(
            &format!("section{{width:100px;grid-template-columns:repeat(3,50px);justify-content:{mode}}}"),
            "<div>X</div><div>X</div><div>X</div>",
            360.,
        );
        let grid = &out.layout_dump.root.children[1].children[0];
        assert_eq!(grid.children[0].rect.x, 0., "{mode}");
        assert_eq!(grid.children[1].rect.x, 50., "{mode}");
    }
}

#[test]
fn percent_heights_resolve_against_the_grid_area() {
    let css = "section{height:300px;grid-template-columns:50px;grid-template-rows:100px 80px}.a{height:50%}.p{height:50%}";
    let out = render(
        css,
        "<div class=a></div><div><div class=p></div></div>",
        360.,
    );
    let grid = &out.layout_dump.root.children[1].children[0];
    // 自身百分比按区域 100px，而不是网格容器的 300px。
    assert_eq!(grid.children[0].rect.height, 50.);
    // 被拉伸的项目高度确定（80px），子元素的 50% 以它为基准。
    assert_eq!(grid.children[1].rect.height, 80.);
    assert_eq!(grid.children[1].children[0].rect.height, 40.);
}

#[test]
fn absolute_child_uses_its_grid_area_as_containing_block() {
    let css = "section{position:relative;padding:7px;gap:5px;grid-template-columns:30px 40px 50px;grid-template-rows:20px 30px}.o{position:absolute;grid-column:2/4;grid-row:2;inset:0}.s{position:absolute;grid-column:2;grid-row:2;width:10px;height:10px}";
    let out = render(css, "<div class=o></div><div class=s></div>", 360.);
    let grid = &out.layout_dump.root.children[1].children[0];
    let o = &grid.children[0].rect;
    // 列 2 起点 = 内边距 7 + 30 + 5；止线 4 是末线，取末轨道终点 7 + 130。
    // `grid-row:2` 的止线是 auto，绝对定位项目的 auto 线取内边距边（CSS Grid 1 §9.1）：
    // 行起点 7 + 25 = 32，止于内边距盒底 7 + 55 + 7 = 69，高 37（Chrome 159 实测一致）。
    assert_eq!((o.x, o.y, o.width, o.height), (42., 32., 95., 37.));
    // 偏移全 auto：静态位置在区域起点。
    let s = &grid.children[1].rect;
    assert_eq!((s.x, s.y), (42., 32.));
}

#[test]
fn vertical_grid_wraps_bare_text_in_an_anonymous_item() {
    let css = "section{writing-mode:vertical-rl;height:100px;grid-template-columns:40px 60px}";
    let out = render(css, "AB<div>C</div>", 360.);
    let grid = &out.layout_dump.root.children[1].children[0];
    // 文本占第一列（物理竖直 0..40），元素项目落在第二列并被拉伸到 60px。
    assert_eq!(grid.children[0].rect.y, 40.);
    assert_eq!(grid.children[0].rect.height, 60.);
}

#[test]
fn vertical_grid_shares_central_baseline_and_stretches_horizontal_items() {
    let css = "section{writing-mode:vertical-rl;height:100px;grid-template-columns:50px 50px;align-items:baseline}.a{padding-right:6px}";
    let out = render(css, "<div class=a>X</div><div>X</div>", 360.);
    let grid = &out.layout_dump.root.children[1].children[0];
    // a 的基线距块起点（右边）6 + 5；b 只有 5，要向块终点（左）让出 6px，两者右缘相差 6。
    let a = &grid.children[0].rect;
    let b = &grid.children[1].rect;
    assert_eq!(a.x + a.width - (b.x + b.width), 6.);
    assert_eq!(b.x, 0.);

    let css = "section{writing-mode:vertical-rl;height:100px;grid-template-columns:100px}div{writing-mode:horizontal-tb}";
    let out = render(css, "<div>X</div>", 360.);
    let grid = &out.layout_dump.root.children[1].children[0];
    // 横排项目沿网格行内轴（它的块轴）拉伸到区域高度。
    assert_eq!(grid.children[0].rect.height, 100.);
}

#[test]
fn subgrid_own_gap_splits_the_difference_into_adjacent_tracks() {
    let css = "section{grid-template-columns:50px 50px 50px;column-gap:10px}.s{display:grid;grid-column:1/-1;grid-template-columns:subgrid;column-gap:20px}";
    let out = render(
        css,
        "<div class=s><div></div><div></div><div></div></div>",
        360.,
    );
    let sub = &out.layout_dump.root.children[1].children[0].children[0];
    // 差额 10 的一半记到内侧间隙两边：45 | 20 | 40 | 20 | 45。
    let xs: Vec<(f64, f64)> = sub
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.width))
        .collect();
    assert_eq!(xs, vec![(0., 45.), (65., 40.), (125., 45.)]);
}

#[test]
fn subgrid_inherits_parent_line_names_and_fills_auto_fill_names() {
    let css = "section{grid-template-columns:[a] 40px [b] 40px [c] 40px [d]}.s{display:grid;grid-column:1/-1;grid-template-columns:subgrid}.k{grid-column:b/d}";
    let out = render(css, "<div class=s><div class=k></div></div>", 360.);
    let k = &out.layout_dump.root.children[1].children[0].children[0].children[0].rect;
    assert_eq!((k.x, k.width), (40., 80.));

    // 跨 3 轨 = 4 条线：[x] 之后 auto-fill 重复 3 次 [y]，第 2、3 个 y 是第 3、4 条线。
    let css = "section{grid-template-columns:40px 40px 40px}.s{display:grid;grid-column:1/-1;grid-template-columns:subgrid [x] repeat(auto-fill,[y])}.k{grid-column:y 2/y 3}";
    let out = render(css, "<div class=s><div class=k></div></div>", 360.);
    let k = &out.layout_dump.root.children[1].children[0].children[0].children[0].rect;
    assert_eq!((k.x, k.width), (80., 40.));
}

#[test]
fn orthogonal_and_vertical_subgrids_follow_parent_tracks() {
    // 横排父网格里的 vertical-lr 子网格：它的行轴（物理水平、自左向右）沿用父网格的列。
    let css = "section{grid-template-columns:30px 50px}.s{display:grid;grid-column:1/-1;writing-mode:vertical-lr;grid-template-rows:subgrid;height:60px}";
    let out = render(css, "<div class=s><div>X</div><div>X</div></div>", 360.);
    let sub = &out.layout_dump.root.children[1].children[0].children[0];
    assert_eq!(
        (sub.children[0].rect.x, sub.children[0].rect.width),
        (0., 30.)
    );
    assert_eq!(
        (sub.children[1].rect.x, sub.children[1].rect.width),
        (30., 50.)
    );

    // 竖排父网格里的竖排子网格：列轴（物理竖直）沿用父网格的 40px / 60px。
    let css = "section{writing-mode:vertical-rl;height:100px;grid-template-columns:40px 60px}.s{display:grid;grid-column:1/-1;grid-template-columns:subgrid}";
    let out = render(css, "<div class=s><div>X</div><div>X</div></div>", 360.);
    let sub = &out.layout_dump.root.children[1].children[0].children[0];
    assert_eq!(
        (sub.children[1].rect.y, sub.children[1].rect.height),
        (40., 60.)
    );
}
