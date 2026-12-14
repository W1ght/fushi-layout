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
    assert_eq!(out.pages.len(), 3);
    let area = out.pages[1].page_area;
    assert_eq!(
        (area.x, area.y, area.width, area.height),
        (220., 10., 160., 80.)
    );
    assert_eq!(out.pages[0].side, PageSide::Right);
    assert_eq!(out.pages[1].side, PageSide::Left);
    let body = &out.output.layout_dump.root.children[1];
    let p: Vec<_> = body.children.iter().map(|c| (c.rect.x, c.rect.y)).collect();
    assert_eq!(
        p,
        vec![
            (20., 10.),
            (20., 40.),
            (220., 10.),
            (220., 40.),
            (420., 10.)
        ]
    );
}

#[test]
fn caller_margins_and_gap_override_the_page_rule() {
    let out = paged(
        "@page { margin: 30px }",
        &"<div style='height:60px'></div>".repeat(2),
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
    // 语料的 @page 把页盒定为 360×240、页边距 20px 30px。
    let first = &out.pages[0];
    assert_eq!((first.page_box.width, first.page_box.height), (360., 240.));
    assert_eq!(
        (first.page_area.x, first.page_area.y, first.page_area.width),
        (30., 20., 300.)
    );
    assert!(out.pages.len() >= 3);
    assert!(out.pages.iter().any(|p| p.blank));
}
