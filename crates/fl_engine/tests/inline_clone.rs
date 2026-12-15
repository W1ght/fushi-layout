//! 行内盒的 `box-decoration-break: clone`（CSS Fragmentation 3 §5.4，对齐 Blink 的
//! `LineBreaker::RecalcClonedBoxDecorations` 与 `InlineLayoutStateStack` 的 clone 盒边）。
use fl_engine::display_list::DisplayItem;
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "unit/inline-clone.html".into(),
        viewport_width: 300.,
        viewport_height: 200.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

/// Ahem 10px、行高 20px：每个字与空格都是 10px。容器宽 120px，行内盒左右各 8px 内边距与 2px 边框。
fn render(decoration: &str) -> fl_engine::layout::LayoutOutput {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = format!(
        r#"<!doctype html><style>
      @font-face{{font-family:Test;src:url(assets/ahem.woff)}}
      body {{ margin: 0; font-family: Test; font-size: 10px; line-height: 20px }}
      div {{ width: 120px }}
      span {{ padding: 0 8px; border: 2px solid rgb(0, 0, 255); {decoration} }}
    </style><div><span>XXXX XXXX XXXX</span></div>"#
    );
    render_html(&html, &base, &options()).unwrap()
}

/// 各行（按基线）首个字形的 x。
fn line_starts(out: &fl_engine::layout::LayoutOutput) -> Vec<f64> {
    let mut lines: Vec<(f64, f64)> = Vec::new();
    for item in &out.display_list.items {
        if let DisplayItem::GlyphRun {
            glyphs, baseline_y, ..
        } = item
        {
            for g in glyphs {
                match lines.iter_mut().find(|(y, _)| y == baseline_y) {
                    Some((_, x)) => *x = x.min(g.x),
                    None => lines.push((*baseline_y, g.x)),
                }
            }
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines.into_iter().map(|(_, x)| x).collect()
}

fn span_width(out: &fl_engine::layout::LayoutOutput) -> f64 {
    let body = &out.layout_dump.root.children[1];
    body.children[0].children[0].rect.width
}

fn border_widths(out: &fl_engine::layout::LayoutOutput) -> Vec<[f64; 4]> {
    out.display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::BorderRect { widths, color, .. } if *color == [0, 0, 255, 255] => {
                Some(*widths)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn slice_leaves_the_broken_edges_open() {
    let out = render("");
    // 第一行：起始边 10 + "XXXX XXXX" 90 = 100；第二行从内容盒左缘开始，没有盒边。
    assert_eq!(line_starts(&out), vec![10., 0.]);
    // 片段 0..100 与 0..50 的并集。
    assert_eq!(span_width(&out), 100.);
    assert_eq!(
        border_widths(&out),
        vec![[2., 0., 2., 2.], [2., 2., 2., 0.]]
    );
}

#[test]
fn clone_repeats_both_edges_on_every_line() {
    for decoration in [
        "box-decoration-break: clone",
        "-webkit-box-decoration-break: clone",
    ] {
        let out = render(decoration);
        // 续行开头重复起始边（内边距 8 + 边框 2），第二行的字从 10 开始。
        assert_eq!(line_starts(&out), vec![10., 10.], "{decoration}");
        // 第一行在断开处另有结束边：0..110；第二行 0..60。
        assert_eq!(span_width(&out), 110., "{decoration}");
        // 每段各是完整的盒，四边都有边框。
        assert_eq!(border_widths(&out), vec![[2.; 4], [2.; 4]], "{decoration}");
    }
}

#[test]
fn clone_start_edge_takes_space_when_breaking_lines() {
    // 容器宽 95：首行 10 + "XXXX" 40 = 50，再加 " XXXX" 到 100 放不下。续行开头先占 10，
    // "XXXX XXXX" 要到 100，同样放不下，所以每行一个词，共四行。起始边计入断行（Blink
    // RecalcClonedBoxDecorations）；若不计入，第二行能放下两个词（90 ≤ 95），只排三行。
    // 结束边不计入断行（BoxDecorationBreakCloneLineBreaking 在 Chrome 158 未启用）。
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = r#"<!doctype html><style>
      @font-face{font-family:Test;src:url(assets/ahem.woff)}
      body { margin: 0; font-family: Test; font-size: 10px; line-height: 20px }
      div { width: 95px }
      span { padding: 0 8px; border: 2px solid; box-decoration-break: clone }
    </style><div><span>XXXX XXXX XXXX XXXX</span></div>"#;
    let out = render_html(html, &base, &options()).unwrap();
    assert_eq!(line_starts(&out), vec![10.; 4]);
}
