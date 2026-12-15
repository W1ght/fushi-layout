//! 回退字体与行内片段有各自的边界。使用仓库自带的 Ahem，测试不依赖本机字体。
use fl_engine::{display_list::DisplayItem, render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn positions(text: &str) -> Vec<(String, f64, f64)> {
    let html = format!(
        r#"<!doctype html><style>
        @font-face{{font-family:latin;src:url("tests/corpus/assets/ahem.woff");unicode-range:U+0041}}
        @font-face{{font-family:other;src:url("tests/corpus/assets/ahem.woff")}}
        body{{margin:0;font-family:latin,other;font-size:16.1px}}
        </style><body>{text}</body>"#
    );
    let out = render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "fallback".into(),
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
    .unwrap();
    let mut result = Vec::new();
    for item in out.display_list.items {
        if let DisplayItem::GlyphRun {
            font_family,
            glyphs,
            ..
        } = item
        {
            for g in glyphs {
                result.push((font_family.clone(), g.x, g.x_advance));
            }
        }
    }
    result
}

#[test]
fn font_fallback_preserves_fractional_advances_in_a_single_fragment() {
    let runs = positions("AΔAΔA");
    assert_eq!(
        runs.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["latin", "other", "latin", "other", "latin"]
    );
    assert_ne!((runs[0].2 * 64.).fract(), 0.);
    for pair in runs.windows(2) {
        assert_eq!(pair[0].1 + pair[0].2, pair[1].1);
    }
}

#[test]
fn new_script_uses_its_own_fragment_origin_after_fallback() {
    for sample in ["<span>ΔAΔ</span>A", "ΔAΔ<!-- gap -->A"] {
        let runs = positions(sample);
        assert_eq!(runs.len(), 4);
        let total = runs[..3].iter().map(|r| r.2).sum::<f64>();
        assert_ne!((total * 64.).fract(), 0.);
        assert_eq!(runs[3].1, (total * 64.).ceil() / 64.);
        assert_eq!(runs[2].1, runs[0].2 + runs[1].2);
    }
}

#[test]
fn element_boundary_restarts_pen_even_when_the_font_changes() {
    // 中性符号不切换文字系统。单个文本节点内的回退段沿用精确笔尖；
    // 符号独占一个行内元素时，它和后文各自从 LayoutUnit 上取整后的片段原点起笔。
    let ceil = |x: f64| (x * 64.).ceil() / 64.;
    let single = positions("A&amp;A");
    assert_eq!(
        single.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["latin", "other", "latin"]
    );
    assert_eq!(single[1].1, single[0].2);
    assert_eq!(single[2].1, single[1].1 + single[1].2);

    let split = positions("A<span>&amp;</span>A");
    assert_eq!(
        split.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["latin", "other", "latin"]
    );
    assert_ne!((split[0].2 * 64.).fract(), 0.);
    assert_eq!(split[1].1, ceil(split[0].2));
    // 行内位置按各片段的 SnappedWidth 累加。
    assert_eq!(split[2].1, split[1].1 + ceil(split[1].2));
}
