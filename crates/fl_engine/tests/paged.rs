//! 原生分页入口（新增 API，需 Maintainer 评审）：`@page` 的 size / margin、页面区域的碎片化、
//! 左右页空白页。第 i 页的内容与页面区域等大的分栏容器第 i 栏只差同一个平移。
use fl_engine::paged::{PageOptions, PageSide};
use fl_engine::{render_html_paged, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "unit/paged.html".into(),
        viewport_width: 200.,
        viewport_height: 100.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    }
}

fn paged(head: &str, body: &str, page: &PageOptions) -> fl_engine::paged::PagedOutput {
    let html = format!("<!doctype html><style>body{{margin:0}} {head}</style><body>{body}</body>");
    render_html_paged(&html, Path::new("."), &options(), page).unwrap()
}

#[test]
fn page_rule_size_and_margin_define_the_page_area() {
    let out = paged(
        "@page { size: 200px 100px; margin: 10px 20px }",
        &"<div style='height:30px'></div>".repeat(5),
        &PageOptions::default(),
    );
    // 只有高度的空块按块向尺寸拆开（Blink 的 consumed block size）：第三、第五个盒跨页，
    // 150px 的内容占满第 0 页的 80px，余下 70px 落在第 1 页。
    assert_eq!(out.pages.len(), 2);
    let area = out.pages[1].page_area;
    assert_eq!(
        (area.x, area.y, area.width, area.height),
        (220., 10., 160., 80.)
    );
    assert_eq!(out.pages[0].side, PageSide::Right);
    assert_eq!(out.pages[1].side, PageSide::Left);
    let body = &out.output.layout_dump.root.children[1];
    let p: Vec<_> = body.children.iter().map(|c| (c.rect.x, c.rect.y)).collect();
    // 跨页盒的矩形是各段的并集：第三个盒从第 0 页 y=70 到第 1 页 y=20，并集顶边取第 1 页的 10。
    assert_eq!(
        p,
        vec![
            (20., 10.),
            (20., 40.),
            (20., 10.),
            (220., 20.),
            (220., 50.)
        ]
    );
}

#[test]
fn caller_margins_and_gap_override_the_page_rule() {
    let out = paged(
        "@page { margin: 30px }",
        // break-inside: avoid 让第二个盒整体移到下一页，便于读出页间距。
        &"<div style='height:60px;break-inside:avoid'></div>".repeat(2),
        &PageOptions {
            page_gap: 8.,
            margin: Some([0., 0., 0., 0.]),
        },
    );
    assert_eq!(out.pages.len(), 2);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(
        (body.children[1].rect.x, body.children[1].rect.y),
        (208., 0.)
    );
}

#[test]
fn page_breaks_force_and_side_breaks_insert_blank_pages() {
    let out = paged(
        "",
        "<div style='height:10px'></div><div style='height:10px;break-before:page'></div><div style='height:10px;break-before:right'></div>",
        &PageOptions::default(),
    );
    // 第 0 页是右页；page 断到第 1 页（左页）；right 要求右页，下一页（第 2 页）正是右页，
    // 不需要空白页。
    assert_eq!(out.pages.len(), 3);
    assert!(out.pages.iter().all(|p| !p.blank));
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(body.children[1].rect.x, 200.);
    assert_eq!(body.children[2].rect.x, 400.);

    let out = paged(
        "",
        "<div style='height:10px'></div><div style='height:10px;break-before:right'></div>",
        &PageOptions::default(),
    );
    // 下一页（第 1 页）是左页，空出它，内容从第 2 页（右页）开始。
    assert_eq!(out.pages.len(), 3);
    assert!(out.pages[1].blank);
    assert_eq!(out.pages[2].side, PageSide::Right);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(body.children[1].rect.x, 400.);
}

#[test]
fn column_values_do_not_force_page_breaks() {
    let out = paged(
        "",
        "<div style='height:10px'></div><div style='height:10px;break-before:column'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 1);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(
        (body.children[1].rect.x, body.children[1].rect.y),
        (0., 10.)
    );
}

#[test]
fn corpus_page_rule_document_paginates() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = std::fs::read_to_string(base.join("fragmentation-page-rule.html")).unwrap();
    let mut opts = options();
    opts.viewport_width = 420.;
    opts.viewport_height = 300.;
    let out = render_html_paged(&html, &base, &opts, &PageOptions::default()).unwrap();
    // 语料的 @page 把页盒定为 360×240、页边距 20px 30px；`@page :first` 把首页上边距改为 60px。
    let first = &out.pages[0];
    assert_eq!((first.page_box.width, first.page_box.height), (360., 240.));
    assert_eq!(
        (first.page_area.x, first.page_area.y, first.page_area.width),
        (30., 60., 300.)
    );
    assert_eq!(out.pages[1].page_area.y, 20.);
    assert!(out.pages.len() >= 3);
    assert!(out.pages.iter().any(|p| p.blank));
}

#[test]
fn page_selectors_give_each_page_its_own_area() {
    // :first 加大首页上边距，:left 把左页的版心右移；各页的块向尺寸与位置随之不同。
    let out = paged(
        "@page { size: 200px 100px; margin: 10px }
         @page :first { margin-top: 40px }
         @page :left { margin-left: 20px; margin-right: 0 }
         div { height: 25px; break-inside: avoid }",
        &"<div></div>".repeat(7),
        &PageOptions::default(),
    );
    let areas: Vec<_> = out
        .pages
        .iter()
        .map(|p| (p.page_area.x, p.page_area.y, p.page_area.width, p.page_area.height))
        .collect();
    assert_eq!(
        areas,
        vec![
            (10., 40., 180., 50.),
            (220., 10., 180., 80.),
            (410., 10., 180., 80.)
        ]
    );
    let body = &out.output.layout_dump.root.children[1];
    let p: Vec<_> = body.children.iter().map(|c| (c.rect.x, c.rect.y)).collect();
    assert_eq!(
        p,
        vec![
            (10., 40.),
            (10., 65.),
            (220., 10.),
            (220., 35.),
            (220., 60.),
            (410., 10.),
            (410., 35.)
        ]
    );
}

#[test]
fn page_rules_cascade_by_specificity_before_source_order() {
    // Blink SpecificityForPage：:right（1）高于无选择器（0），即使后者出现在后面。
    let out = paged(
        "@page :right { margin-top: 1px } @page { margin-top: 2px }",
        "<div style='height:10px'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages[0].page_area.y, 1.);
    // :first（2）高于 :right（1）。
    let out = paged(
        "@page :first { margin-top: 3px } @page :right { margin-top: 1px }",
        "<div style='height:10px'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages[0].page_area.y, 3.);
    // 选择器非法时整条规则无效。
    let out = paged(
        "@page :nth(1) { margin-top: 9px }",
        "<div style='height:10px'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages[0].page_area.y, 0.);
}

#[test]
fn blank_pages_match_the_blank_pseudo_class() {
    let out = paged(
        "@page :blank { margin-top: 20px }",
        "<div style='height:10px'></div><div style='height:10px;break-before:right'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 3);
    assert!(out.pages[1].blank);
    assert_eq!(out.pages[1].page_area.y, 20.);
    assert_eq!(out.pages[0].page_area.y, 0.);
    assert_eq!(out.pages[2].page_area.y, 0.);
}

#[test]
fn named_pages_force_breaks_and_select_their_rules() {
    let out = paged(
        "@page wide { size: 300px 100px } section { page: wide }",
        "<div style='height:20px'></div><section style='height:20px'></section><div style='height:20px'></div>",
        &PageOptions::default(),
    );
    // 页名改变处强制分页（css-page-3 §4.2）；回到无名页时再分页一次。
    assert_eq!(out.pages.len(), 3);
    assert_eq!(out.pages[0].name, None);
    assert_eq!(out.pages[1].name.as_deref(), Some("wide"));
    assert_eq!(out.pages[2].name, None);
    assert_eq!(out.pages[1].page_box.width, 300.);
    assert_eq!(out.pages[2].page_box.x, 500.);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!((body.children[1].rect.x, body.children[1].rect.y), (200., 0.));
    assert_eq!((body.children[2].rect.x, body.children[2].rect.y), (500., 0.));
}

#[test]
fn root_with_vertical_body_paginates_as_a_whole() {
    // html 为初始的 horizontal-tb、body 为 vertical-rl：根元素按传播来的主书写模式（CSS Writing
    // Modes 3 §8）参与分页，不再被当作正交的不可分盒、只拆子盒。页面向左推进。
    let out = paged(
        "@page { size: 100px 100px } body { writing-mode: vertical-rl }
         div { width: 30px; break-inside: avoid }",
        &"<div></div>".repeat(5),
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 2);
    assert_eq!(out.pages[0].side, PageSide::Left);
    assert_eq!(out.pages[1].page_box.x, -100.);
    let html = &out.output.layout_dump.root;
    // 根元素跨两页，并集伸进第 1 页（x < 0）。
    assert!(html.rect.x < 0.);
    let body = &html.children[1];
    let x: Vec<_> = body.children.iter().map(|c| c.rect.x).collect();
    assert_eq!(x, vec![70., 40., 10., -30., -60.]);
}

#[test]
fn margin_boxes_are_laid_out_per_page_with_page_counters() {
    use fl_engine::display_list::DisplayItem;
    // Ahem 10px：每个字 10px 宽。@top-center 只有居中盒时占满整条上边（x 20..180），
    // 文字按 UA 的 text-align: center 居中，vertical-align: middle 在 20px 高的盒里居中。
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = r#"<!doctype html><style>
      @font-face{font-family:Test;src:url(assets/ahem.woff)}
      @page { size: 200px 100px; margin: 20px;
        @top-center { content: "P" counter(page) "/" counter(pages);
          font-family: Test; font-size: 10px; line-height: 10px }
        @bottom-left-corner { content: none } }
      body { margin: 0 }
    </style><div style="height:10px"></div><div style="height:10px;break-before:page"></div>"#;
    let out = render_html_paged(html, &base, &options(), &PageOptions::default()).unwrap();
    assert_eq!(out.pages.len(), 2);
    let mut glyphs = Vec::new();
    for item in &out.output.display_list.items {
        if let DisplayItem::GlyphRun { glyphs: g, .. } = item {
            glyphs.extend(g.iter().map(|g| (g.x, g.y)));
        }
    }
    // 每页 "P1/2"、"P2/2" 四个字，居中：起点 20 + (160 - 40) / 2 = 80；第 1 页再右移 200。
    let xs: Vec<f64> = glyphs.iter().map(|g| g.0).collect();
    assert_eq!(xs, vec![80., 90., 100., 110., 280., 290., 300., 310.]);
    // 基线在上边距盒内（0..20）。
    assert!(glyphs.iter().all(|g| g.1 > 0. && g.1 < 20.));
}
