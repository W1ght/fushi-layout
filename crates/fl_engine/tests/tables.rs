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
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump
        .root
}

/// 以 conformance/fonts 为基准目录排版，页面可链接 `fonts.css`。
fn run_with_fonts(html: &str) -> BoxNode {
    let opts = RenderOptions {
        case_id: "table-probe".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    render_html(html, &base, &opts).unwrap().layout_dump.root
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
    // 两个单元格都没有行盒，基线取内容盒块末端（CSS 2 §17.5.3）：b 格 10px、i 格 6px，
    // 按基线对齐后 i 格内容下移 4px，即 3（行间距）+ 4 = 7。Chrome 158 带 / 不带 DOCTYPE 实测均为 7。
    assert_eq!(boxes(&root, "i")[0].y, 7.);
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
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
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
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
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

/// 所有文本簇矩形（文档顺序）。
fn clusters(root: &BoxNode) -> Vec<Rect> {
    let mut out: Vec<Rect> = root
        .texts
        .iter()
        .flat_map(|t| t.clusters.iter().flat_map(|c| c.rects.iter().copied()))
        .collect();
    for child in &root.children {
        out.extend(clusters(child));
    }
    out
}

/// 固定 width 不抬高单元格最小宽度：表格放不下时两列都回落到内容最小宽度，
/// 在「指定」猜测档按（指定 − 最小）比例分配（Blink `CreateCellInlineConstraint`）。
#[test]
fn fixed_width_does_not_raise_cell_minimum() {
    let root = run(
        r#"<style>body{margin:0}table{width:50px;border-spacing:0}td{padding:0}div{width:20px;height:5px}</style><table><tr><td style="width:200px"><div></div></td><td style="width:200px"><div></div></td></tr></table>"#,
    );
    let cells = boxes(&root, "td");
    assert_eq!((cells[0].width, cells[1].width), (25., 25.));
}

/// `max-width` 小于内容最小宽度时同时压低单元格的最小与最大宽度。
#[test]
fn max_width_caps_cell_minimum() {
    let root = run(
        r#"<style>body{margin:0}table{width:100px;border-spacing:0}td{padding:0}</style><table><tr><td style="max-width:20px"><div style="width:40px;height:5px"></div></td><td><div style="width:10px;height:5px"></div></td></tr></table>"#,
    );
    let cells = boxes(&root, "td");
    // 超出最大猜测：auto 列按最大宽度比例增长（MulDiv 截断，余量补给最后一列）。
    assert_eq!(cells[0].width, 4266. / 64.);
    assert_eq!(cells[1].width, 2134. / 64.);
}

/// 跨行单元格的多余高度优先平分给区间内（首行以外）另起跨行单元格的行；
/// 被包含的跨行单元格先分配（Blink `DistributeExcessBlockSizeToRows` 第 2 步）。
#[test]
fn rowspan_excess_goes_to_rows_with_rowspan_start() {
    let root = run(
        r#"<style>body{margin:0}table{border-spacing:0}td{padding:0;vertical-align:top}div{width:10px;height:10px}</style><table><tr><td rowspan="3" style="height:120px"></td><td><div></div></td></tr><tr><td><div></div></td><td rowspan="2"><div></div></td></tr><tr><td><div></div></td></tr></table>"#,
    );
    let rows = boxes(&root, "tr");
    assert_eq!(
        (rows[0].height, rows[1].height, rows[2].height),
        (10., 100., 10.)
    );
    assert_eq!(boxes(&root, "td")[3].height, 110.);
}

/// 表格高度先分给行组：第一个 thead 之外的 thead 也按 tbody 对待
/// （Blink `DistributeTableBlockSizeToSections` 与 `TreatAsTBody`）。
#[test]
fn table_height_grows_every_body_like_section() {
    let root = run(
        r#"<style>body{margin:0}table{height:100px;border-spacing:0}td{padding:0}div{width:10px;height:10px}</style><table><thead><tr><td><div></div></td></tr></thead><thead><tr><td><div></div></td></tr></thead><tbody><tr><td><div></div></td></tr></tbody></table>"#,
    );
    let rows = boxes(&root, "tr");
    assert_eq!(
        (rows[0].height, rows[1].height, rows[2].height),
        (10., 45., 45.)
    );
}

/// 固定布局的跨列单元格把宽度按 float 除法平分（截断），余量给最后一列；
/// auto 列分剩余（Blink `DistributeColspanCellToColumnsFixed`）。
#[test]
fn fixed_colspan_splits_with_float_division() {
    let root = run(
        r#"<style>body{margin:0}table{table-layout:fixed;width:300px;border-spacing:0}td{padding:0}</style><table><tr><td colspan="3" style="width:100px"></td><td></td></tr><tr><td></td><td></td><td></td><td></td></tr></table>"#,
    );
    let cells = boxes(&root, "td");
    assert_eq!(
        (
            cells[2].width,
            cells[3].width,
            cells[4].width,
            cells[5].width
        ),
        (2133. / 64., 2133. / 64., 2134. / 64., 200.)
    );
}

/// 固定布局中由 `<col>` 指定宽度的列忽略首行单元格的宽度（`Column::Encompass`）。
#[test]
fn fixed_layout_col_width_wins_over_cells() {
    let root = run(
        r#"<style>body{margin:0}table{table-layout:fixed;width:260px;border-spacing:0}td{padding:0}</style><table><col style="width:50px"><col><tr><td style="width:150px"></td><td></td></tr></table>"#,
    );
    let cells = boxes(&root, "td");
    assert_eq!((cells[0].width, cells[1].width), (50., 210.));
}

/// auto 宽度的 `<col>` 不阻止列合并：没有单元格起始的列不分宽度也不占间距。
#[test]
fn auto_col_elements_stay_mergeable() {
    let root = run(
        r#"<style>body{margin:0}table{border-spacing:5px}td{padding:0}</style><table><col><col><col style="width:40px"><tr><td colspan="3"><div style="width:100px;height:5px"></div></td><td><div style="width:10px;height:5px"></div></td></tr></table>"#,
    );
    assert_eq!(boxes(&root, "table")[0].width, 125.);
    let cells = boxes(&root, "td");
    assert_eq!((cells[0].width, cells[1].x), (100., 110.));
}

/// 网格之外的 auto `<col>` 被裁掉，不增加间距。
#[test]
fn trailing_mergeable_cols_are_trimmed() {
    let root = run(
        r#"<style>body{margin:0}table{border-spacing:4px}td{padding:0}div{width:10px;height:5px}</style><table><col span="5"><tr><td><div></div></td><td><div></div></td></tr></table>"#,
    );
    assert_eq!(boxes(&root, "table")[0].width, 32.);
}

/// `<col>` / `<colgroup>` 的矩形：行内取列几何（含表格边框、内边距与一份间距），
/// 块轴取行组并集（Blink `LayoutTableColumn::ForAllSynthesizedFragments`）。
#[test]
fn column_elements_get_synthesized_rects() {
    let root = run(
        r#"<style>body{margin:0}table{border:3px solid;padding:5px;border-spacing:4px 6px}td{padding:0}div{width:10px;height:10px}</style><table><colgroup><col><col span="2"></colgroup><col><tr><td><div></div></td><td><div></div></td><td><div></div></td><td><div></div></td></tr></table>"#,
    );
    let group = boxes(&root, "colgroup")[0];
    assert_eq!(
        (group.x, group.y, group.width, group.height),
        (12., 14., 38., 10.)
    );
    let cols = boxes(&root, "col");
    assert_eq!((cols[1].x, cols[1].width), (26., 24.));
    assert_eq!((cols[2].x, cols[2].y, cols[2].height), (54., 14., 10.));
}

/// 竖排表格的 `vertical-align: baseline` 按 central 基线对齐：字号不同的两个单元格，
/// 首个字形的中线在同一物理 x 上（以前按 top 处理，相差半个字号差）。
#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn vertical_table_cells_align_central_baselines() {
    let root = run_with_fonts(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css"><style>body{margin:0;font-family:var(--fl-font-japanese);line-height:1}table{writing-mode:vertical-rl;border-spacing:0}td{padding:0;vertical-align:baseline}</style><table><tr><td style="font-size:16px">あ</td><td style="font-size:32px">い</td></tr></table>"#,
    );
    let glyphs = clusters(&root);
    let center = |r: &Rect| r.x + r.width / 2.;
    assert!((center(&glyphs[0]) - center(&glyphs[1])).abs() < 0.5);
}
