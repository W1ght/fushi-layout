//! `font-size` 绝对尺寸关键字与 `monospace` 通用族的字号重缩放（Blink `FontBuilder`）。
//! 期望值全部来自 Chrome for Testing 158.0.8127.88（Linux，默认字号设置）的 getComputedStyle 实测。
use fl_engine::{
    dom::DomTree,
    fonts::FontRegistry,
    render_html,
    style::{load_document_styles, MatrixInjection},
    RenderOptions,
};
use fl_tree::BoxNode;
use std::{collections::BTreeMap, path::Path};

fn sizes(html: &str) -> BTreeMap<String, f64> {
    let tree = DomTree::parse(html);
    let mut fonts = FontRegistry::new();
    let engine = load_document_styles(&tree, Path::new("."), None, &mut fonts).unwrap();
    engine
        .compute_tree_with_viewport(&tree, 800., 600.)
        .into_iter()
        .filter_map(|(node, style)| Some((tree.attr(node, "id")?.to_owned(), style.font_size)))
        .collect()
}

/// 每项：(id, 片段, 根字号为初始值 medium 时, 根字号由矩阵注入为 20px 时)。
const CASES: &[(&str, &str, f64, f64)] = &[
    // UA 样式表的 monospace 元素。
    ("pre", "<pre id=pre></pre>", 13., 20.),
    ("code", "<code id=code></code>", 13., 20.),
    ("kbd", "<kbd id=kbd></kbd>", 13., 20.),
    ("samp", "<samp id=samp></samp>", 13., 20.),
    ("tt", "<tt id=tt></tt>", 13., 20.),
    (
        "pre-serif",
        r#"<pre><span id=pre-serif style="font-family:serif"></span></pre>"#,
        16.,
        20.,
    ),
    ("pre-code", "<pre><code id=pre-code></code></pre>", 13., 20.),
    (
        "pre-code-inherit",
        r#"<pre><code id=pre-code-inherit style="font-family:inherit;font-size:0.92em"></code></pre>"#,
        11.96,
        18.4,
    ),
    (
        "small-pre",
        r#"<div style="font-size:small"><pre id=small-pre></pre></div>"#,
        12.,
        12.,
    ),
    (
        "larger-pre",
        r#"<div style="font-size:larger"><pre id=larger-pre></pre></div>"#,
        15.6,
        24.,
    ),
    (
        "px-2em-pre",
        r#"<div style="font-size:20px"><div style="font-size:2em"><pre id=px-2em-pre></pre></div></div>"#,
        40.,
        40.,
    ),
    (
        "mono",
        r#"<div id=mono style="font-family:monospace"></div>"#,
        13.,
        20.,
    ),
    (
        "upper",
        r#"<div id=upper style="font-family:MONOSPACE"></div>"#,
        13.,
        20.,
    ),
    (
        "mono-serif",
        r#"<div id=mono-serif style="font-family:monospace, serif"></div>"#,
        16.,
        20.,
    ),
    (
        "mono-mono",
        r#"<div id=mono-mono style="font-family:monospace, monospace"></div>"#,
        16.,
        20.,
    ),
    (
        "quoted",
        r#"<div id=quoted style="font-family:'monospace'"></div>"#,
        16.,
        20.,
    ),
    (
        "named",
        r#"<div id=named style="font-family:'Courier New', monospace"></div>"#,
        16.,
        20.,
    ),
    (
        "small",
        r#"<div id=small style="font-size:small"></div>"#,
        13.,
        13.,
    ),
    (
        "small-mono",
        r#"<div id=small-mono style="font-size:small;font-family:monospace"></div>"#,
        12.,
        12.,
    ),
    (
        "xx-large-mono",
        r#"<div id=xx-large-mono style="font-size:xx-large;font-family:monospace"></div>"#,
        26.,
        26.,
    ),
    (
        "xxx-large-mono",
        r#"<div id=xxx-large-mono style="font-size:xxx-large;font-family:monospace"></div>"#,
        39.,
        39.,
    ),
    (
        "medium-mono",
        r#"<div id=medium-mono style="font-size:medium;font-family:monospace"></div>"#,
        13.,
        13.,
    ),
    (
        "initial-mono",
        r#"<div id=initial-mono style="font-family:monospace;font-size:initial"></div>"#,
        13.,
        13.,
    ),
    (
        "kw-then-mono",
        r#"<div style="font-size:large"><div id=kw-then-mono style="font-family:monospace"></div></div>"#,
        16.,
        16.,
    ),
    (
        "mono-then-serif",
        r#"<div style="font-size:small;font-family:monospace"><span id=mono-then-serif style="font-family:serif"></span></div>"#,
        13.,
        13.,
    ),
    (
        "back-to-serif",
        r#"<div style="font-family:monospace"><span id=back-to-serif style="font-family:serif"></span></div>"#,
        16.,
        20.,
    ),
    (
        "px-parent",
        r#"<div style="font-size:20px"><div id=px-parent style="font-family:monospace"></div></div>"#,
        20.,
        20.,
    ),
    (
        "px-medium",
        r#"<div style="font-size:20px"><div style="font-size:medium"><div id=px-medium style="font-family:monospace"></div></div></div>"#,
        13.,
        13.,
    ),
    (
        "em-mono",
        r#"<div id=em-mono style="font-family:monospace;font-size:2em"></div>"#,
        26.,
        40.,
    ),
    (
        "pct-mono",
        r#"<div id=pct-mono style="font-family:monospace;font-size:150%"></div>"#,
        19.5,
        30.,
    ),
    (
        "larger-mono",
        r#"<div id=larger-mono style="font-family:monospace;font-size:larger"></div>"#,
        15.6,
        24.,
    ),
    (
        "rem-mono",
        r#"<div id=rem-mono style="font-family:monospace;font-size:1rem"></div>"#,
        16.,
        20.,
    ),
    (
        "calc-mono",
        r#"<div id=calc-mono style="font-family:monospace;font-size:calc(2em)"></div>"#,
        32.,
        40.,
    ),
    (
        "var-mono",
        r#"<div id=var-mono style="--e:2em;font-family:monospace;font-size:var(--e)"></div>"#,
        26.,
        40.,
    ),
    (
        "small-2em-mono",
        r#"<div style="font-size:small"><div style="font-size:2em"><div id=small-2em-mono style="font-family:monospace"></div></div></div>"#,
        21.125,
        21.125,
    ),
    (
        "inherit-kw",
        r#"<div style="font-size:medium"><div id=inherit-kw style="font-size:inherit;font-family:monospace"></div></div>"#,
        13.,
        13.,
    ),
    (
        "family-inherit",
        r#"<div style="font-family:monospace"><div id=family-inherit style="font-family:inherit"></div></div>"#,
        13.,
        20.,
    ),
    ("legacy-2", r#"<font id=legacy-2 size=2></font>"#, 13., 13.),
    (
        "legacy-2-mono",
        r#"<div style="font-family:monospace"><font id=legacy-2-mono size=2></font></div>"#,
        12.,
        12.,
    ),
    (
        "legacy-7-mono",
        r#"<div style="font-family:monospace"><font id=legacy-7-mono size=7></font></div>"#,
        39.,
        39.,
    ),
];

fn page(doctype: &str, root: &str) -> String {
    let body: String = CASES.iter().map(|c| c.1).collect();
    format!("{doctype}<html><head><meta charset=utf-8>{root}</head><body>{body}</body></html>")
}

#[test]
fn keyword_sizes_follow_monospace_generic_family() {
    let initial = sizes(&page("<!DOCTYPE html>", ""));
    let injected = sizes(&page(
        "<!DOCTYPE html>",
        "<style>@layer __fl_matrix_base { :where(html) { font-size: 20px; } }</style>",
    ));
    for &(id, _, at_medium, at_20) in CASES {
        // 计算字号按 Blink 存为 float。
        assert_eq!(
            initial[id] as f32, at_medium as f32,
            "#{id}（根字号 medium）"
        );
        assert_eq!(injected[id] as f32, at_20 as f32, "#{id}（根字号 20px）");
    }
}

/// quirks 模式的关键字表不同：monospace 的 x-small / small / xxx-large 为 9 / 10 / 40，
/// 普通族的 x-small 仍为 10。用 `width: 1em` 的行内块读出字号（quirks 只在完整渲染管线里判定）。
#[test]
fn quirks_mode_uses_quirks_keyword_table() {
    let probe = r#"<span style="display:inline-block;width:1em;height:1px"></span>"#;
    let html = format!(
        r#"<html><body style="margin:0"><div style="font-family:monospace">
        <font size=1>{probe}</font><font size=2>{probe}</font><font size=7>{probe}</font></div>
        <div style="font-size:x-small">{probe}</div></body></html>"#
    );
    let opts = RenderOptions {
        case_id: "unit/font-size-quirks.html".into(),
        viewport_width: 800.,
        viewport_height: 600.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::None,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let dump = render_html(&html, Path::new("."), &opts)
        .unwrap()
        .layout_dump;
    fn widths(node: &BoxNode, out: &mut Vec<f64>) {
        if node.tag == "span" {
            out.push(node.rect.width);
        }
        for child in &node.children {
            widths(child, out);
        }
    }
    let mut found = Vec::new();
    widths(&dump.root, &mut found);
    assert_eq!(found, [9., 10., 40., 10.]);
}

/// 根元素的父级是初始样式（medium、非等宽），所以 `html { font-family: monospace }` 也会缩到 13px；
/// 矩阵注入的 px 根字号是绝对的，不缩放。`rem` 跟随根元素的计算字号。
#[test]
fn root_element_rescales_from_initial_style() {
    let html = |root: &str| {
        format!(
            r#"<!DOCTYPE html><html id=html><head>{root}<style>html {{ font-family: monospace }}</style></head>
            <body id=body><div id=rem style="font-family:serif;font-size:1rem"></div></body></html>"#
        )
    };
    let initial = sizes(&html(""));
    assert_eq!(
        (initial["html"], initial["body"], initial["rem"]),
        (13., 13., 13.)
    );
    let injected = sizes(&html(
        "<style>@layer __fl_matrix_base { :where(html) { font-size: 20px; } }</style>",
    ));
    assert_eq!(
        (injected["html"], injected["body"], injected["rem"]),
        (20., 20., 20.)
    );
}
