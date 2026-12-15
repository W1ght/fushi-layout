//! `::first-letter`、`::first-line`、`initial-letter`、`::placeholder`、`::selection` 与 `::marker`
//! 的排版回归。Ahem 每个字形都是 1em 见方（ascent 0.8em、descent 0.2em、大写高度 0.8em），
//! 尺寸可以直接从字号推出。
use fl_engine::display_list::DisplayItem;
use fl_engine::layout::LayoutOutput;
use fl_engine::style::MatrixInjection;
use fl_engine::{render_html, RenderOptions};
use fl_tree::{BoxNode, Rect};
use std::path::Path;

fn render(css: &str, body: &str) -> LayoutOutput {
    let html = format!(
        r#"<!DOCTYPE html><html lang="en"><style>
        @font-face {{font-family:test; src:url("tests/corpus/assets/ahem.woff")}}
        body {{margin:0; font-family:test; font-size:10px; line-height:10px}}
        p {{margin:0}}
        {css}</style><body>{body}</body>"#
    );
    fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::DirectWrite,
        || {
            render_html(
                &html,
                Path::new(env!("CARGO_MANIFEST_DIR")),
                &RenderOptions {
                    case_id: "pseudo".into(),
                    viewport_width: 360.0,
                    viewport_height: 640.0,
                    device_pixel_ratio: 1.0,
                    font_size_px: 16.0,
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
        },
    )
}

fn body(out: &LayoutOutput) -> &BoxNode {
    &out.layout_dump.root.children[1]
}

/// 第 `i` 个块子盒首个文本节点里第 `c` 个字素簇的首个矩形。
fn cluster(out: &LayoutOutput, i: usize, c: usize) -> Rect {
    body(out).children[i].texts[0].clusters[c].rects[0]
}

#[test]
fn first_letter_keeps_source_clusters_and_takes_its_own_size() {
    let out = render("p::first-letter{font-size:20px}", "<p>Abc</p>");
    let clusters = &body(&out).children[0].texts[0].clusters;
    // 首字母片段并回源文本节点：仍是 3 个字素簇。
    assert_eq!(clusters.len(), 3);
    assert_eq!(clusters[0].rects[0].width, 20.);
    assert_eq!(clusters[1].rects[0].x, 20.);
    assert_eq!(clusters[1].rects[0].width, 10.);
}

#[test]
fn first_letter_includes_surrounding_punctuation() {
    let out = render("p::first-letter{font-size:20px}", "<p>(A). bc</p>");
    // `(`、`A`、`)`、`.` 都属于首字母；随后的空格是词分隔符。
    assert_eq!(cluster(&out, 0, 3).x, 60.);
    assert_eq!(cluster(&out, 0, 3).width, 20.);
    assert_eq!(cluster(&out, 0, 5).x, 90.);
}

#[test]
fn first_letter_ignores_properties_outside_its_subset() {
    let plain = render("p::first-letter{font-size:20px}", "<p>Abc</p>");
    let extra = render(
        "p::first-letter{font-size:20px;display:block;width:90px;position:absolute}",
        "<p>Abc</p>",
    );
    assert_eq!(plain.display_list, extra.display_list);
}

#[test]
fn first_line_breaks_with_first_line_metrics() {
    let css = "p{width:100px} p::first-line{font-size:20px}";
    let out = render(css, "<p>aaaa bbbb cccc</p>");
    // 首行 20px：只放得下 `aaaa `；按普通字号本可放下 `aaaa bbbb`。
    assert_eq!(cluster(&out, 0, 1).x, 20.);
    let b = cluster(&out, 0, 5);
    assert_eq!((b.x, b.y), (0., 10.));
    // 第二行回到 10px。
    assert_eq!(cluster(&out, 0, 10).x, 50.);
}

#[test]
fn inline_children_inherit_from_first_line() {
    let css = "p{width:300px} p::first-line{font-size:20px}";
    let out = render(css, "<p>aa <span>bb</span> cc</p>");
    let span = &body(&out).children[0].children[0];
    assert_eq!(span.texts[0].clusters[0].rects[0].width, 20.);
}

#[test]
fn floated_first_letter_releases_lines_below_its_bottom() {
    let css = "p{width:100px} p::first-letter{float:left;font-size:30px;line-height:30px}";
    let out = render(css, "<p>Abbbbbbb ccccccc ddddddd eeeeeee</p>");
    // 前三行与 30px 高的浮动重叠，让出 30px；第四行越过浮动底边回到行首。
    assert_eq!(cluster(&out, 0, 1).x, 30.);
    let c = cluster(&out, 0, 9);
    assert_eq!((c.x, c.y), (30., 10.));
    let e = cluster(&out, 0, 25);
    assert_eq!((e.x, e.y), (0., 30.));
}

#[test]
fn initial_letter_sizes_from_cap_height_and_excludes_lines() {
    let css = "p{width:105px} p::first-letter{initial-letter:3}";
    let out = render(css, "<p>Abbbbbbb ccccccc ddddddd eeeeeee fffffff</p>");
    // 目标大写高度 10×2 + 8 = 28px，Ahem 大写高度 0.8em → 35px 字号，盒宽 35px。
    let letter = cluster(&out, 0, 0);
    assert_eq!((letter.x, letter.width), (0., 35.));
    assert_eq!(cluster(&out, 0, 1).x, 35.);
    // 35px 高的排除区覆盖前四行（y = 0、10、20、30），第五行回到行首。
    let e = cluster(&out, 0, 25);
    assert_eq!((e.x, e.y), (35., 30.));
    let f = cluster(&out, 0, 33);
    assert_eq!((f.x, f.y), (0., 40.));
}

fn glyph_colors(out: &LayoutOutput) -> Vec<[u8; 4]> {
    out.display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun { color, .. } => Some(*color),
            _ => None,
        })
        .collect()
}

#[test]
fn placeholder_renders_only_for_empty_controls() {
    let css = "input{display:block;width:100px;height:20px}";
    let shown = render(css, r#"<input placeholder="ab">"#);
    assert!(glyph_colors(&shown).contains(&[0x75, 0x75, 0x75, 255]));
    let filled = render(css, r#"<input placeholder="ab" value="x">"#);
    assert!(!glyph_colors(&filled).contains(&[0x75, 0x75, 0x75, 255]));
    let author = render(
        &format!("{css} input::placeholder{{color:#070}}"),
        r#"<input placeholder="ab">"#,
    );
    assert!(glyph_colors(&author).contains(&[0, 0x77, 0, 255]));
}

#[test]
fn selection_rules_are_accepted_without_effect() {
    let html = "<p>Selection text</p>";
    let plain = render("", html);
    let selected = render(
        "::selection{background:red;color:#fff;font-size:40px} p::selection{margin:9px}",
        html,
    );
    assert_eq!(plain.display_list, selected.display_list);
}

#[test]
fn marker_drops_box_properties() {
    let html = "<ul><li>item</li></ul>";
    let plain = render("", html);
    let boxed = render(
        "li::marker{background:red;margin-left:40px;padding:9px;display:block}",
        html,
    );
    assert_eq!(plain.display_list, boxed.display_list);
}
