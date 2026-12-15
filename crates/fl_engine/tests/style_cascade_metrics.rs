//! 字体相对单位、旧式换行与条件规则必须在级联之后生效。用固定测试字体区分 ch、ex 和 em。
use fl_engine::{
    dom::DomTree,
    fonts::FontRegistry,
    style::{load_document_styles, ComputedStyle, LengthOrAuto, OverflowWrap},
};
use std::{collections::BTreeMap, path::Path};

fn computed(html: &str) -> BTreeMap<String, ComputedStyle> {
    let tree = DomTree::parse(html);
    let mut fonts = FontRegistry::new();
    let engine = load_document_styles(
        &tree,
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/corpus/assets")
            .as_path(),
        None,
        &mut fonts,
    )
    .unwrap();
    // 期望值按 DirectWrite 的整数前进宽度推导；FreeType 模型见 tests/glyph_metrics.rs。
    let styles = fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::DirectWrite,
        || engine.compute_tree_with_viewport(&tree, 600., 400.),
    );
    styles
        .into_iter()
        .filter_map(|(node, style)| Some((tree.attr(node, "id")?.to_owned(), style)))
        .collect()
}

#[test]
fn adjusted_metrics_do_not_compound_in_children() {
    let map = computed(
        r#"<style>
        @font-face { font-family: square; src: url(ahem.woff) }
        #a { width: calc(2ch + 1ex); padding: 1em 2ch; font-size-adjust: .9; font-family: square; font-size: 40px }
        #c { font-size-adjust: none; width: 1ch }
        #d { font-size: 50%; width: 2ex }
    </style><div id=a><span id=b></span><span id=c></span><span id=d></span></div>"#,
    );
    assert_eq!(map["a"].font_size, 45.);
    assert_eq!(map["a"].width, LengthOrAuto::Px(126.));
    assert_eq!(map["a"].padding, [40., 90., 40., 90.]);
    assert_eq!(map["b"].font_size, 45.);
    assert_eq!(map["c"].font_size, 40.);
    assert_eq!(map["c"].width, LengthOrAuto::Px(40.));
    assert_eq!(map["d"].font_size, 22.5);
    assert_eq!(map["d"].width, LengthOrAuto::Px(36.));
}

#[test]
fn axis_and_legacy_break_word_do_not_overwrite_other_inherited_properties() {
    let map = computed(
        r#"<style>
        div { font-variation-settings: 'wght' 912; font-weight: 50; word-break:break-word; overflow-wrap:normal; }
        #c { font-variation-settings: normal; word-break:normal; }
    </style><div id=a><span id=b></span><span id=c></span></div>"#,
    );
    assert_eq!(map["a"].font_weight, 912);
    assert_eq!(map["b"].font_weight, 912);
    assert_eq!(map["c"].font_weight, 50);
    assert_eq!(map["a"].overflow_wrap, OverflowWrap::Anywhere);
    assert_eq!(map["b"].overflow_wrap, OverflowWrap::Anywhere);
    assert_eq!(map["c"].overflow_wrap, OverflowWrap::Normal);
}

#[test]
fn conditional_rules_keep_layer_order_and_current_color() {
    let map = computed(
        r#"<style>
        @layer base { @supports (color: red) { #c { color: red; } } }
        div { background: currentColor no-repeat; border: 1px solid; color: orange; }
        @supports (display: flex) and (not (color: invalid)) { #b { color: #0008 } }
        @supports (display: unknown) { #a { color: red } }
    </style><div id=a></div><div id=b></div><div id=c></div>"#,
    );
    assert_eq!(map["a"].color, [255, 165, 0, 255]);
    assert_eq!(map["a"].background_color, map["a"].color);
    assert_eq!(map["b"].border_color, [0, 0, 0, 136]);
    assert_eq!(map["c"].color, map["a"].color);
}

#[test]
fn emphasis_marks_are_separate_from_text_and_follow_axis_and_color() {
    use fl_engine::{
        display_list::DisplayItem, render_html, style::MatrixInjection, RenderOptions,
    };
    let opts = RenderOptions {
        case_id: "test/emphasis.html".into(),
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
    let html = r#"<style>
        @font-face {font-family:square;src:url(ahem.woff)}
        body {font-family:square; font-size:20px; line-height:4}
        .marked {text-emphasis: 'x' #fa08; text-emphasis-position:under left}
        .off {text-emphasis:none}
        .vertical {writing-mode:vertical-rl;height:4em}
    </style><div class="marked">x x<span class="off">x</span></div><div class="marked vertical">x</div>"#;
    let frame = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/assets"),
        &opts,
    )
    .unwrap();
    let mut marks = Vec::new();
    let mut bases = Vec::new();
    for item in &frame.display_list.items {
        if let DisplayItem::GlyphRun {
            color,
            font_size,
            glyphs,
            ..
        } = item
        {
            if *color == [255, 170, 0, 136] {
                assert_eq!(*font_size, 10.);
                marks.extend(glyphs);
            } else {
                bases.extend(glyphs);
            }
        }
    }
    assert_eq!(marks.len(), 3);
    assert!(marks[0].y > bases[0].y);
    assert!(marks[2].x < bases.last().unwrap().x);
}

/// Chrome 158 在锁定 Ahem 的基线：空白行距足够时借用已有空间，否则每侧扩展半个 em。
#[test]
fn emphasis_overflow_reserves_only_the_missing_space() {
    use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
    let options = RenderOptions {
        case_id: "test/emphasis-space.html".into(),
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
    let html = r#"<!doctype html><html lang="ja"><meta charset="utf-8">
        <style>
            @font-face {font-family:square;src:url(ahem.woff)}
            body{margin:0;font-family:square;font-size:20px;line-height:1}
            .above{text-emphasis:'x'}
            .below{text-emphasis:'x';text-emphasis-position:under}
        </style>
        <body><div>UU</div><div class="above">UU</div><div class="below">UU</div>
        <div><span class="above">UU</span><span class="below">UU</span></div>
        <div style="line-height:3" class="below">UU</div></body></html>"#;
    let output = render_html(
        html,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/assets"),
        &options,
    )
    .unwrap();
    let body = &output.layout_dump.root.children[1];
    assert_eq!(
        body.children
            .iter()
            .map(|c| (c.rect.y, c.rect.height))
            .collect::<Vec<_>>(),
        [(0., 20.), (20., 30.), (50., 30.), (80., 40.), (120., 60.)]
    );
}

#[test]
fn hyperlinks_use_the_element_scheme_without_following_urls() {
    let map = computed(
        r#"<style>
        #b:link {color:inherit}
        div{color-scheme:dark;}
        section{color:green}
        a:any-link.plain {text-decoration:none;color:red}
        a:visited {color:#911}
    </style>
    <section><a id=a href="entry://word">a</a><a id=b href='#'>b</a><a id=c>c</a></section>
    <div><a id=d href="sound://test">d</a><a id=e href="" class=plain>e</a></div>
    <p id=f style="color:LinkText">text</p>"#,
    );
    assert_eq!(map["a"].color, [0, 0, 238, 255]);
    assert!(map["a"].text_underline);
    assert_eq!(map["b"].color, [0, 128, 0, 255]);
    assert_eq!(map["c"].color, map["b"].color);
    assert!(!map["c"].text_underline);
    assert_eq!(map["d"].color, [158, 158, 255, 255]);
    assert_eq!(map["e"].color, [255, 0, 0, 255]);
    assert!(!map["e"].text_underline);
    assert_eq!(map["f"].color, [0, 102, 204, 255]);
}
