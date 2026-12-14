use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::{BoxNode, Rect};
use std::path::Path;

fn run(html: &str) -> BoxNode {
    let opts = RenderOptions {
        case_id: "table-probe".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump
        .root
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

#[test]
fn shared_edges_caption_and_colspan() {
    let root = run(
        r#"<style>body{margin:0}table{border-collapse:collapse}td{padding:2px;border:1px solid}div{width:25px;height:8px}caption{height:9px}</style><table><caption></caption><tbody><tr><td><div></div></td><td><div></div></td></tr><tr><td colspan=2><div></div></td></tr></tbody></table>"#,
    );
    let table = boxes(&root, "table")[0];
    let cells = boxes(&root, "td");
    assert_eq!((table.width, table.height), (61., 36.));
    assert_eq!((cells[0].x, cells[0].y), (0.5, 9.5));
    assert_eq!(cells[2].width, cells[0].width + cells[1].width);
    assert_eq!(boxes(&root, "caption")[0].width, table.width);
}

#[test]
fn css_roles_separate_spacing_and_row_alignment() {
    let root = run(
        r#"<style>body{margin:0}section{display:table;border-spacing:4px 3px}p{display:table-row;margin:0}span{display:table-cell;width:15px}b{display:block;height:10px}i{display:block;height:6px}</style><section><p><span><b></b></span><span><i></i></span></p></section>"#,
    );
    let table = boxes(&root, "section")[0];
    assert_eq!((table.width, table.height), (42., 16.));
    assert_eq!(boxes(&root, "span")[1].x, 23.);
    assert_eq!(boxes(&root, "i")[0].y, 5.);
}

#[test]
fn rowspan_zero_stops_at_group_boundary() {
    let root = run(
        r#"<style>body{margin:0}table{border-spacing:0}td{padding:0;width:12px;height:10px}</style><table><tbody><tr><td rowspan="0"></td><td></td></tr><tr><td></td></tr></tbody><tbody><tr><td></td><td></td></tr></tbody></table>"#,
    );
    let cells = boxes(&root, "td");
    assert_eq!(cells[0].height, 20.);
    assert_eq!(cells[2].x, 12.);
    assert_eq!(cells[3].x, 0.);
    assert_eq!(cells[3].y, 20.);
}

/// 合并边框以网格线段为单位。两行两列共 12 段，即使是非整数 DPR 也只有一份共享边。
#[test]
fn collapsed_border_is_owned_by_grid() {
    use fl_engine::{
        dom::DomTree,
        frame::Command,
        pipeline::{render_frame, Axes},
    };
    let html = r#"<style>body{margin:0}table{border-collapse:collapse}td{padding:0;border:1px solid #123456;width:12px;height:10px}</style><table><tr><td></td><td></td></tr><tr><td></td><td></td></tr></table>"#;
    let options = RenderOptions {
        case_id: "shared-edge".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.5,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new("."),
        &options,
        &Axes::default(),
    )
    .unwrap();
    let borders: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::Box {
                rect,
                widths: None,
                color: [18, 52, 86, 255],
                ..
            } => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(borders.len(), 12);
    let intersect = borders
        .iter()
        .filter(|r| r.x <= 13. && r.x + r.width > 13. && r.y < 4. && r.y + r.height > 4.)
        .count();
    assert_eq!(intersect, 1);
}

#[test]
fn row_group_background_uses_cell_fragments() {
    use fl_engine::{
        dom::DomTree,
        frame::Command,
        pipeline::{render_frame, Axes},
    };
    let html = r#"<style>body{margin:0}table{border-spacing:4px 2px}thead{background-color:#123456}td{padding:0;width:10px;height:6px}</style>
        <table><thead><tr><td></td><td></td></tr></thead></table>"#;
    let options = RenderOptions {
        case_id: "table-group".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.5,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new("."),
        &options,
        &Axes::default(),
    )
    .unwrap();
    let fills: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::Box {
                rect,
                widths: None,
                color: [18, 52, 86, 255],
                ..
            } => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(fills.len(), 2);
    assert_eq!((fills[0].x, fills[0].width, fills[1].x), (4., 10., 18.));
}

/// table-layout: fixed：首行单元格的指定宽度定列宽，auto 列平分余量，内容不参与。
#[test]
fn fixed_layout_uses_first_row_widths() {
    let root = run(
        r#"<style>body{margin:0}table{table-layout:fixed;width:100px;border-spacing:0}td{padding:0}</style><table><tr><td style="width:30px"></td><td></td><td></td></tr><tr><td>averyveryverylongword</td><td></td><td></td></tr></table>"#,
    );
    let cells = boxes(&root, "td");
    assert_eq!(boxes(&root, "table")[0].width, 100.);
    assert_eq!(
        (cells[0].width, cells[1].width, cells[2].width),
        (30., 35., 35.)
    );
}

/// 放错位置的单元格由匿名行与匿名表格包裹（CSS 2.2 §17.2.1），相邻单元格横向排列。
#[test]
fn loose_cells_get_anonymous_table() {
    let root = run(
        r#"<style>body{margin:0}span{display:table-cell;padding:0}</style><div><span style="width:20px"></span><span style="width:30px"></span></div>"#,
    );
    let cells = boxes(&root, "span");
    assert_eq!((cells[0].x, cells[1].x), (0., 20.));
    assert_eq!(cells[1].width, 30.);
}

/// 合并边框：共享边取较宽的一方，两侧单元格各占一半。
#[test]
fn collapsed_shared_edge_uses_wider_border() {
    let root = run(
        r#"<style>body{margin:0}table{border-collapse:collapse}td{padding:0;width:10px;height:10px;border:1px solid}td+td{border-left-width:5px;border-right-width:5px;border-top-width:5px;border-bottom-width:5px}</style><table><tr><td></td><td></td></tr></table>"#,
    );
    let cells = boxes(&root, "td");
    assert_eq!((cells[0].width, cells[1].width), (13., 15.));
    assert_eq!(cells[1].x, cells[0].x + cells[0].width);
}

/// 第一个 tfoot 无论在文档中的位置都排到最后，第一个 thead 排到最前。
#[test]
fn header_and_footer_groups_are_reordered() {
    let root = run(
        r#"<style>body{margin:0}table{border-spacing:0}td{padding:0;height:10px;width:10px}</style><table><tfoot><tr><td></td></tr></tfoot><tbody><tr><td></td></tr></tbody><thead><tr><td></td></tr></thead></table>"#,
    );
    assert_eq!(boxes(&root, "thead")[0].y, 0.);
    assert_eq!(boxes(&root, "tbody")[0].y, 10.);
    assert_eq!(boxes(&root, "tfoot")[0].y, 20.);
}
