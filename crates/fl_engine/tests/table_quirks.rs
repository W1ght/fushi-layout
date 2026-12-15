//! 表格的怪异模式规则、`visibility: collapse` 与 `width: max-content`（对照 Blink
//! refs/branch-heads/8127 的 table 目录）。同一片段分别以带 / 不带 DOCTYPE 排版比较。
//! 只用固定尺寸的块，不依赖字体。
use fl_engine::display_list::DisplayItem;
use fl_engine::layout::LayoutOutput;
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::{BoxNode, Rect};
use std::path::Path;

const STANDARDS: &str = "<!DOCTYPE html>";
const QUIRKS: &str = "";

fn render(doctype: &str, body: &str) -> LayoutOutput {
    let html = format!(
        "{doctype}<html><head><style>body{{margin:0}}td{{padding:0}}table{{border-spacing:0}}</style></head><body>{body}</body></html>"
    );
    let opts = RenderOptions {
        case_id: "table-quirks-probe".into(),
        viewport_width: 360.,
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
    };
    render_html(&html, Path::new("."), &opts).unwrap()
}

fn run(doctype: &str, body: &str) -> BoxNode {
    render(doctype, body).layout_dump.root
}

fn boxes(root: &BoxNode, tag: &str) -> Vec<Rect> {
    let mut result = vec![];
    if root.tag == tag {
        result.push(root.rect);
    }
    for child in &root.children {
        result.extend(boxes(child, tag));
    }
    result
}

/// quirks：带 nowrap 属性且指定宽度的单元格，最小宽度不小于指定宽度
/// （`CreateCellInlineConstraint`）。宽度为 0 的容器里表格取网格最小宽度。
#[test]
fn nowrap_cell_width_raises_min_only_in_quirks() {
    let body = r#"<div style="width:0"><table><tr><td nowrap style="width:40px"><div style="width:10px;height:5px"></div></td><td><div style="width:30px;height:5px"></div></td></tr></table></div>"#;
    let standards = run(STANDARDS, body);
    assert_eq!(boxes(&standards, "table")[0].width, 40.);
    assert_eq!(boxes(&standards, "td")[0].width, 10.);
    let quirks = run(QUIRKS, body);
    assert_eq!(boxes(&quirks, "table")[0].width, 70.);
    assert_eq!(boxes(&quirks, "td")[0].width, 40.);
}

/// 没有 nowrap 属性时 quirks 也不抬高（`white-space: nowrap` 样式不算）。
#[test]
fn nowrap_quirk_needs_the_attribute() {
    let body = r#"<div style="width:0"><table><tr><td style="width:40px;white-space:nowrap"><div style="width:10px;height:5px"></div></td></tr></table></div>"#;
    assert_eq!(boxes(&run(QUIRKS, body), "table")[0].width, 10.);
}

/// quirks：content-box 单元格的指定高度按 border-box 处理（table-cell-height-box-sizing-quirk）。
#[test]
fn cell_height_includes_padding_in_quirks() {
    let body = r#"<table><tr><td style="padding:5px;height:30px"><div style="width:10px;height:10px"></div></td></tr></table>"#;
    assert_eq!(boxes(&run(STANDARDS, body), "tr")[0].height, 40.);
    assert_eq!(boxes(&run(QUIRKS, body), "tr")[0].height, 30.);
}

/// quirks：没有行组的空表格忽略指定高度；有空 tbody 时不算空表格。
#[test]
fn empty_table_ignores_height_in_quirks() {
    let empty = r#"<table style="height:50px"></table>"#;
    assert_eq!(boxes(&run(STANDARDS, empty), "table")[0].height, 50.);
    assert_eq!(boxes(&run(QUIRKS, empty), "table")[0].height, 0.);
    let with_body = r#"<table style="height:50px"><tbody></tbody></table>"#;
    assert_eq!(boxes(&run(QUIRKS, with_body), "table")[0].height, 50.);
}

/// quirks.css：表格把字号重置为 medium，不继承 body 的字号。
#[test]
fn quirks_table_resets_font_size() {
    let body = r#"<div style="font-size:30px"><table><tr><td><div style="width:1em;height:1em"></div></td></tr></table></div>"#;
    assert_eq!(boxes(&run(STANDARDS, body), "td")[0].width, 30.);
    assert_eq!(boxes(&run(QUIRKS, body), "td")[0].width, 16.);
}

/// 折叠行：高度为 0，行组内折叠行前不加间距；跨行单元格跳过折叠行。
#[test]
fn collapsed_row_takes_no_space() {
    let body = r#"<table style="border-spacing:4px"><tr><td><div style="width:5px;height:10px"></div></td><td rowspan=3><div style="width:5px;height:5px"></div></td></tr><tr style="visibility:collapse"><td><div style="width:5px;height:20px"></div></td></tr><tr><td><div style="width:5px;height:30px"></div></td></tr></table>"#;
    let root = run(STANDARDS, body);
    let rows = boxes(&root, "tr");
    assert_eq!((rows[0].y, rows[0].height), (4., 10.));
    assert_eq!((rows[1].y, rows[1].height), (14., 0.));
    assert_eq!((rows[2].y, rows[2].height), (18., 30.));
    assert_eq!(boxes(&root, "table")[0].height, 52.);
    // 第二个 td 是跨三行的单元格：10 + 4 + 30。
    assert_eq!(boxes(&root, "td")[1].height, 44.);
}

/// 行组折叠时，行即使写了 `visibility: visible` 也一并折叠（is_section_collapsed）。
#[test]
fn collapsed_section_collapses_visible_rows() {
    let body = r#"<table><tbody><tr><td><div style="width:5px;height:10px"></div></td></tr></tbody><tbody style="visibility:collapse"><tr style="visibility:visible"><td><div style="width:5px;height:20px"></div></td></tr></tbody></table>"#;
    let root = run(STANDARDS, body);
    assert_eq!(boxes(&root, "tr")[1].height, 0.);
    assert_eq!(boxes(&root, "table")[0].height, 10.);
}

/// 折叠列：宽 0、不占间距，表格行内尺寸随之收缩。
#[test]
fn collapsed_column_shrinks_table() {
    let body = r#"<table style="border-spacing:4px"><col><col style="visibility:collapse"><col><tr><td><div style="width:10px;height:5px"></div></td><td><div style="width:20px;height:5px"></div></td><td><div style="width:30px;height:5px"></div></td></tr></table>"#;
    let root = run(STANDARDS, body);
    assert_eq!(boxes(&root, "table")[0].width, 52.);
    let cells = boxes(&root, "td");
    assert_eq!((cells[0].x, cells[0].width), (4., 10.));
    assert_eq!(cells[1].width, 0.);
    assert_eq!((cells[2].x, cells[2].width), (18., 30.));
}

/// `width: max-content` 时列百分比不参与推算最大宽度（`AllowColumnPercentages`）。
#[test]
fn max_content_table_ignores_column_percentages() {
    let cells = r#"<tr><td style="width:50%"><div style="width:20px;height:5px"></div></td><td><div style="width:30px;height:5px"></div></td></tr>"#;
    let auto = run(STANDARDS, &format!("<table>{cells}</table>"));
    // 50% 列加 30px 的非百分比列：100 / (100 - 50) × 30 = 60。
    assert_eq!(boxes(&auto, "table")[0].width, 60.);
    let keyword = run(
        STANDARDS,
        &format!(r#"<table style="width:max-content">{cells}</table>"#),
    );
    assert_eq!(boxes(&keyword, "table")[0].width, 50.);
}

fn fills(output: &LayoutOutput, color: [u8; 4]) -> usize {
    output
        .display_list
        .items
        .iter()
        .filter(|item| matches!(item, DisplayItem::FillRect { color: c, .. } if *c == color))
        .count()
}

/// 折叠行的单元格不绘制；`visibility: hidden` 不绘制自身，但可见的后代照常绘制。
#[test]
fn hidden_boxes_do_not_paint() {
    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 128, 0, 255];
    let table = render(
        STANDARDS,
        r#"<table><tr><td style="background:green"><div style="width:5px;height:5px"></div></td></tr><tr style="visibility:collapse"><td style="background:red"><div style="width:5px;height:5px"></div></td></tr></table>"#,
    );
    assert_eq!(fills(&table, RED), 0);
    assert_eq!(fills(&table, GREEN), 1);
    let hidden = render(
        STANDARDS,
        r#"<div style="visibility:hidden;background:red;padding:2px"><div style="visibility:visible;background:green;height:5px"></div></div>"#,
    );
    assert_eq!(fills(&hidden, RED), 0);
    assert_eq!(fills(&hidden, GREEN), 1);
}
