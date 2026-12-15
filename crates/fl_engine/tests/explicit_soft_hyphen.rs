//! 明示软连字符的断点、生成字形和 DOM Range 必须一致。
//! 原创用例使用 Ahem 20px（每个可见字形宽 20px），各簇对照 Chromium 158。
use fl_engine::{
    display_list::DisplayItem, layout::LayoutOutput, render_html, style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn sample(mode: &str, width: usize) -> LayoutOutput {
    let html = format!(
        r#"<!doctype html><html lang="en"><style>
        @font-face{{font-family:Square;src:url(tests/corpus/assets/ahem.woff)}}
        body{{margin:0;font-size:20px;font-family:Square;line-height:1}}
        div{{width:{width}px;{mode}}}
        </style><body><div>UV&shy;WX</div></body></html>"#
    );
    render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "explicit-shy".into(),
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
        },
    )
    .unwrap()
}

/// 每个簇列出它的所有矩形所在的行。换行时，生成的连字符会同时出现在断点两侧
/// 的 DOM Range 中，显示列表里只能画一次。
fn check(mode: &str, width: usize, expected: &[&[u32]], generated: bool) {
    let result = sample(mode, width);
    let node = &result.layout_dump.root.children[1].children[0];
    let clusters = &node.texts[0].clusters;
    assert_eq!(clusters.len(), 5);
    let lines: Vec<Vec<_>> = clusters
        .iter()
        .map(|c| {
            c.rects
                .iter()
                .map(|r| ((r.y - node.rect.y) / 20.).round() as u32)
                .collect()
        })
        .collect();
    assert_eq!(lines, expected, "{mode} width={width}");
    let shy = &clusters[2];
    assert_eq!(shy.text, "\u{00ad}");
    assert_eq!(shy.rects[0].width, 0.);
    let glyphs: Vec<_> = result
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(glyphs.len(), 4 + usize::from(generated));
    if generated {
        assert_eq!(shy.rects[1], clusters[3].rects[0]);
        assert_eq!(shy.rects[1].width, 20.);
        assert_eq!(glyphs[2].x, shy.rects[1].x);
    }
}

#[test]
fn soft_hyphen_fits_or_remains_invisible() {
    let one_line: &[&[u32]] = &[&[0], &[0], &[0], &[0], &[0]];
    for mode in [
        "",
        "word-break:break-all",
        "line-break:anywhere",
        "hyphens:none",
    ] {
        check(mode, 80, one_line, false);
    }
    check("hyphens:none", 40, one_line, false);
    check("", 60, &[&[0], &[0], &[0, 0], &[0, 1], &[1]], true);
}

#[test]
fn break_all_does_not_split_at_a_phantom_boundary_before_shy() {
    for width in [0, 21, 39] {
        check(
            "word-break:break-all",
            width,
            &[&[0], &[1], &[1, 1], &[1, 2], &[3]],
            true,
        );
    }
    // anywhere 允许在软连字符前换行。它不能与 break-all 共享后者的禁断规则。
    check(
        "line-break:anywhere",
        21,
        &[&[0], &[1], &[2], &[2], &[3]],
        false,
    );
}

#[test]
fn overflowing_generated_hyphen_rewinds_to_the_previous_opportunity() {
    for mode in ["word-break:break-all", "line-break:anywhere"] {
        check(mode, 40, &[&[0], &[1], &[1], &[1], &[2]], false);
        check(mode, 60, &[&[0], &[0], &[0], &[0], &[1]], false);
    }
}
