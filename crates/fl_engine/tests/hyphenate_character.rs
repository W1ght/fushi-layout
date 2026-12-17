//! `hyphenate-character`、`hyphenate-limit-chars` 与内置断字词典。
//! 原创用例使用 Ahem 20px（每个可见字形宽 20px），不依赖 Chromium 的 hyphen-data 目录。
use fl_engine::{
    display_list::DisplayItem, layout::LayoutOutput, render_html, style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn render(div_style: &str, lang: &str, body: &str) -> LayoutOutput {
    let html = format!(
        r#"<!doctype html><html lang="{lang}"><style>
        @font-face{{font-family:Square;src:url(tests/corpus/assets/ahem.woff)}}
        body{{margin:0;font-size:20px;font-family:Square;line-height:1}}
        div{{{div_style}}}
        </style><body><div>{body}</div></body></html>"#
    );
    render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "hyphenate-character".into(),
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

fn glyph_count(out: &LayoutOutput) -> usize {
    out.display_list
        .items
        .iter()
        .map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => glyphs.len(),
            _ => 0,
        })
        .sum()
}

/// 每个簇自身字形所在的行号。
///
/// 断字处生成的连字符串是行尾一个独立片段，断点前后两个字素簇的 `getClientRects()`
/// 都包含它（见 `layout.rs` 行尾连字符一节）：断点后的簇先拿到上一行末的连字符矩形，
/// 排到下一行时才追加自身矩形。所以取最后一个矩形——它总是簇自身所在的那一行。
fn cluster_lines(out: &LayoutOutput) -> Vec<u32> {
    let node = &out.layout_dump.root.children[1].children[0];
    node.texts[0]
        .clusters
        .iter()
        .filter_map(|c| c.rects.last())
        .map(|r| ((r.y - node.rect.y) / 20.).round() as u32)
        .collect()
}

/// 多字符连字符串整体计入行宽：「UV==」恰好 80px 放得下，`W` 进第二行，多出两个字形。
#[test]
fn multi_character_string_is_shaped_and_measured() {
    for prop in ["hyphenate-character", "-webkit-hyphenate-character"] {
        let out = render(&format!("width:80px;{prop}:\"==\""), "en", "UV&shy;WXY");
        assert_eq!(glyph_count(&out), 5 + 2, "{prop}");
        assert_eq!(cluster_lines(&out)[3], 1, "{prop}");
    }
}

/// 空串：断字处不插入字符、宽度为 0，所以 40px 也能在软连字符处断开。
#[test]
fn empty_string_breaks_without_a_glyph() {
    let out = render("width:40px;hyphenate-character:\"\"", "en", "UV&shy;WX");
    assert_eq!(glyph_count(&out), 4);
    let clusters = &out.layout_dump.root.children[1].children[0].texts[0].clusters;
    let mark = clusters[2].rects.last().unwrap();
    assert_eq!(mark.width, 0.);
    assert_eq!(mark.x, 40.);
    assert_eq!(mark.height, 20.);
    assert_eq!(clusters[3].rects.len(), 2);
    assert_eq!(&clusters[3].rects[0], mark);
    assert_eq!(cluster_lines(&out)[3], 1);
}

/// 无效值整条丢弃，继续用继承下来的值。
#[test]
fn invalid_values_are_ignored() {
    let out = render(
        "width:80px;hyphenate-character:\"==\";hyphenate-character:\"a\" \"b\"",
        "en",
        "UV&shy;WXY",
    );
    assert_eq!(glyph_count(&out), 5 + 2);
}

/// 不给 `--hyphen-data` 也用内置词典断字；`hyphenate-limit-chars` 的最短词长高于词长时不断。
#[test]
fn builtin_dictionary_and_minimum_word_length() {
    let word = "internationalization";
    let auto = render("width:200px;hyphens:auto", "en", word);
    assert!(
        cluster_lines(&auto).iter().any(|&l| l > 0),
        "内置 en-us 词典应断开"
    );
    let limited = render(
        "width:200px;hyphens:auto;hyphenate-limit-chars:21",
        "en",
        word,
    );
    assert!(cluster_lines(&limited).iter().all(|&l| l == 0));
}
