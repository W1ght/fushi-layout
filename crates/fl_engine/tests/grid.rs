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
    assert_eq!((grid.children[2].rect.x, grid.children[2].rect.y), (200., 0.));
}

#[test]
fn negative_line_creates_leading_implicit_column() {
    let css = "section{grid-template-columns:40px 40px;grid-auto-columns:15px}div{grid-row:1}.p{grid-column:1}.n{grid-column:-4}";
    let out = render(css, "<div class=p>X</div><div class=n>X</div>", 360.);
    let grid = &out.layout_dump.root.children[1].children[0];
    // 第 -4 条线在显式网格之前，生成一条 15px 的隐式列，显式网格整体后移。
    assert_eq!(grid.children[1].rect.x, 0.);
    assert_eq!(grid.children[1].rect.width, 15.);
    assert_eq!((grid.children[0].rect.x, grid.children[0].rect.width), (15., 40.));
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
