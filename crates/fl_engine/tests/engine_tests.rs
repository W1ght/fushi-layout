use std::path::{Path, PathBuf};

use fl_conformance::diff;
use fl_engine::dom::{DomTree, NodeKind};
use fl_engine::fonts::FontMetrics;
use fl_engine::hyphenation::HyphenationRegistry;
use fl_engine::ruby::{
    compute_ruby_overhang, distribute_ruby_space_around, horizontal_rt_vertical_span,
    vertical_rl_rt_horizontal_span,
};
use fl_engine::style::{LineBreak, MatrixInjection, TextTransform, WhiteSpace, WordBreak};
use fl_engine::text::{
    apply_text_transform, is_vertical_upright, is_word_separator, line_break_opportunities,
    line_break_opportunities_for_lang, line_break_opportunities_with_white_space,
    segment_graphemes,
};
use fl_engine::vertical_orientation::{vertical_orientation, VerticalOrientation};
use fl_engine::{render_file, render_html, RenderOptions};
use fl_tree::{BoxNode, LayoutDump};

#[test]
fn html5_parser_preserves_paths_entities_and_implicit_structure() {
    let dom = DomTree::parse("<!DOCTYPE html><html lang='de'><p>Donau&shy;dampf</p></html>");
    let root = dom.document_element().expect("应自动存在 html 根");
    assert_eq!(dom.tag_name(root), Some("html"));
    assert_eq!(dom.effective_lang(root).as_deref(), Some("de"));

    let opts = RenderOptions {
        case_id: "unit/basic.html".to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let out = render_html(
        "<!DOCTYPE html><html><head><title>T</title></head><body><p>Hello</p></body></html>",
        Path::new("."),
        &opts,
    )
    .unwrap();
    let roundtrip = LayoutDump::from_json(&out.layout_dump.to_json()).unwrap();
    assert_eq!(roundtrip, out.layout_dump);
    assert_eq!(out.layout_dump.root.tag, "html");
    assert_eq!(out.layout_dump.root.children[0].tag, "head");
    assert_eq!(out.layout_dump.root.children[1].tag, "body");
    assert!(out.layout_dump.root.children[0].texts.is_empty());
}

#[test]
fn empty_lang_blocks_inherited_text_transform_locale() {
    let dom = DomTree::parse(
        r#"<!DOCTYPE html><html lang="tr">
        <p id="inherited">I</p>
        <p id="empty" lang="">I<span id="nested">I</span><span id="override" lang="TR">I</span></p>
        </html>"#,
    );

    for (id, expected) in [
        ("inherited", "ı"),
        ("empty", "i"),
        ("nested", "i"),
        ("override", "ı"),
    ] {
        let element = dom
            .nodes
            .iter()
            .find(|node| dom.attr(node.id, "id") == Some(id))
            .expect("应存在要检查的元素");
        let lang = dom.effective_lang(element.id);
        assert_eq!(
            apply_text_transform("I", TextTransform::Lowercase, lang.as_deref()),
            expected,
            "元素 #{id} 的小写结果"
        );
    }
}

#[test]
fn turkic_case_mapping_respects_dot_context() {
    for lang in ["tr", "tr-TR", "az", "az-Latn"] {
        let lower = |text| apply_text_transform(text, TextTransform::Lowercase, Some(lang));
        assert_eq!(lower("I\u{307}"), "i");
        assert_eq!(lower("İI"), "iı");
        // 下加点（CCC 220）可跨过，上加锐音（230）和新基字符（0）会阻断。
        assert_eq!(lower("I\u{323}\u{307}"), "i\u{323}");
        assert_eq!(lower("I\u{301}\u{307}"), "ı\u{301}\u{307}");
        assert_eq!(lower("IA\u{307}"), "ıa\u{307}");
        assert_eq!(lower("I\u{307}\u{307}"), "i\u{307}");
        assert_eq!(
            apply_text_transform("iı", TextTransform::Uppercase, Some(lang)),
            "İI"
        );
    }
    for lang in [None, Some("en"), Some("aze")] {
        assert_eq!(
            apply_text_transform("I\u{307}", TextTransform::Lowercase, lang),
            "i\u{307}"
        );
    }
}

/// 回归语料 `turkic-dotted-i.html` 走 DOM 的 `lang` 继承（`tr` 根 / `az-Latn` / `az`，取值统一为小写）后再做
/// text-transform。L1 不比较变换后的字形，这里锁住「继承来的语言标签 → 土耳其语大小写映射」整条路径。
#[test]
fn turkic_dotted_i_corpus_uses_inherited_lang() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/turkic-dotted-i.html");
    let dom = DomTree::parse(&std::fs::read_to_string(path).expect("读取 turkic-dotted-i.html"));
    let divs: Vec<_> = dom
        .nodes
        .iter()
        .filter(|n| dom.tag_name(n.id) == Some("div"))
        .collect();
    let expected = [
        (Some("tr"), TextTransform::Lowercase, "i i ı"),
        (Some("az-latn"), TextTransform::Lowercase, "i i ı"),
        (Some("az"), TextTransform::Uppercase, "İ I"),
    ];
    assert_eq!(divs.len(), expected.len());
    for (div, (lang, transform, out)) in divs.iter().zip(expected) {
        let text: String = div
            .children
            .iter()
            .filter_map(|&c| match &dom.node(c).kind {
                NodeKind::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let effective = dom.effective_lang(div.id);
        assert_eq!(effective.as_deref(), lang);
        assert_eq!(
            apply_text_transform(&text, transform, effective.as_deref()),
            out,
            "lang={lang:?} 文本 {text:?}"
        );
    }
}

#[test]
fn text_graphemes_utf16_turkish_transform_and_thai_dictionary_break() {
    // Emoji 占 2 个 UTF-16 code units，后面字符偏移应为 2。
    let clusters = segment_graphemes("😀a");
    assert_eq!(clusters.len(), 2);
    assert_eq!(clusters[0].utf16_offset, 0);
    assert_eq!(clusters[1].utf16_offset, 2);

    // 土耳其语大小写规则：i -> İ
    assert_eq!(
        apply_text_transform("istanbul ılık", TextTransform::Uppercase, Some("tr")),
        "İSTANBUL ILIK"
    );

    // 泰文无空格词典断行：应产出多处词间断点。
    let thai = "ภาษาไทยเขียนติดกันโดยไม่มีช่องว่างระหว่างคำ";
    let breaks = line_break_opportunities(thai, LineBreak::Normal, WordBreak::Normal);
    assert!(
        breaks.len() >= 6,
        "ICU4X 泰文词典断行应产生多处词边界，实际仅 {} 处",
        breaks.len()
    );

    // UAX #50 竖排直立判定：汉字/假名/谚文/全宽拉丁直立，ASCII 侧转。
    assert!(is_vertical_upright('漢'));
    assert!(is_vertical_upright('あ'));
    assert!(is_vertical_upright('한'));
    assert!(is_vertical_upright('Ａ'));
    assert!(!is_vertical_upright('a'));
    assert!(!is_vertical_upright(' '));
}

#[test]
fn ruby_space_around_overhang_and_rt_cross_axis_metrics() {
    // 「かんじ」(3 个 8px 假名) 在 32px 上均分：12 + 10.6667 + 9.3333 = 32。
    let (advs, inset) = distribute_ruby_space_around(&["か", "ん", "じ"], &[8.0, 8.0, 8.0], 32.0);
    assert!((advs[0] - 12.0).abs() < 1e-6);
    assert!((advs[1] - (8.0 + 8.0 / 3.0)).abs() < 1e-6);
    assert!((advs[2] - (8.0 + 4.0 / 3.0)).abs() < 1e-6);
    assert!((inset - 4.0 / 3.0).abs() < 1e-6);

    // 拉丁整词无内部机会：首尾各分得一半额外宽度。
    let (latin_advs, latin_inset) = distribute_ruby_space_around(&["z", "ì"], &[3.8, 2.2], 16.0);
    assert!((latin_inset - 5.0).abs() < 1e-6);
    assert!((latin_advs[0] - 8.8).abs() < 1e-6);
    assert!((latin_advs[1] - 7.2).abs() < 1e-6);

    // 「東京」配「とうきょう」(40px > 32px)：base_inset = 2.0，首侧可探出 2.0，尾侧无邻接为 0。
    let (start_oh, end_oh) = compute_ruby_overhang(2.0, 8.0, true, false);
    assert!((start_oh - 2.0).abs() < 1e-6);
    assert!((end_oh - 0.0).abs() < 1e-6);

    // 水平与竖排 <rt> 交叉轴定位（含空 <rt></rt> 基线高度为 0）。
    let base_m = FontMetrics {
        ascent: 19.0,
        descent: 5.0,
        line_gap: 0.0,
        line_height_normal: 24.0,
        typo_ascent: 14.0,
        typo_descent: 1.0,
    };
    let rt_m = FontMetrics {
        ascent: 9.0,
        descent: 2.0,
        line_gap: 0.0,
        line_height_normal: 11.0,
        typo_ascent: 7.0,
        typo_descent: 0.0,
    };
    assert_eq!(
        horizontal_rt_vertical_span(104.0, base_m, rt_m, false, false),
        (98.0, 11.0)
    );
    assert_eq!(
        horizontal_rt_vertical_span(104.0, base_m, rt_m, true, false),
        (107.0, 0.0)
    );
    assert_eq!(
        vertical_rl_rt_horizontal_span(256.0, 24.0, 16.0, 8.0, rt_m, false, false),
        (274.5, 11.0)
    );
    assert_eq!(
        vertical_rl_rt_horizontal_span(256.0, 24.0, 16.0, 8.0, rt_m, false, true),
        (250.5, 11.0)
    );
}

#[test]
fn vertical_rl_logical_margins_and_root_right_alignment() {
    let opts = RenderOptions {
        case_id: "unit/vertical.html".to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let html = r#"<!DOCTYPE html><html><head><style>
        body { margin: 8px; writing-mode: vertical-rl; height: 20em; }
        p { width: 48px; }
    </style></head><body><p></p><p></p></body></html>"#;
    let out = render_html(html, Path::new("."), &opts).unwrap();
    // 两个 48px 宽段落，中间逻辑 margin-block: 1em = 16px 折叠，首尾与 body 8px 折叠为 16px：
    // body 宽 = 48 + 16 + 48 = 112，html 宽 = 16 + 112 + 16 = 144，靠右对齐 x = 360 - 144 = 216。
    assert_eq!(out.layout_dump.root.rect.x, 216.0);
    assert_eq!(out.layout_dump.root.rect.width, 144.0);
    assert_eq!(out.layout_dump.root.rect.height, 640.0);
    let body = &out.layout_dump.root.children[1];
    assert_eq!(body.rect.x, 232.0);
    assert_eq!(body.rect.width, 112.0);
    assert_eq!(body.rect.height, 320.0);
}

/// 单元测试用渲染参数（基准 16px / normal，等同参考端默认）。
fn unit_opts(case_id: &str) -> RenderOptions {
    RenderOptions {
        case_id: case_id.to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    }
}

fn render(html: &str) -> LayoutDump {
    render_html(html, Path::new("."), &unit_opts("unit/case.html"))
        .unwrap()
        .layout_dump
}

/// 按 `path` 取节点（与 fl-tree 的 path 一致，如 "1/0/2"）。
fn node<'a>(dump: &'a LayoutDump, path: &str) -> &'a BoxNode {
    fn find<'a>(n: &'a BoxNode, path: &str) -> Option<&'a BoxNode> {
        if n.path == path {
            return Some(n);
        }
        n.children.iter().find_map(|c| find(c, path))
    }
    find(&dump.root, path).unwrap_or_else(|| panic!("找不到节点 {path}"))
}

#[test]
fn under_ruby_extends_only_the_missing_descent() {
    // 无外部字体时引擎的 20px 基文度量为 16 + 4，10px 注音为 8 + 2。
    // 24px 行高各分 2px 行距。基线在 18px，基文下沿在 22px，下置注音再占 10px。
    // 同行两列只占一层，已有的下行距可容纳时不再增高。
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; font-size: 20px; line-height: 24px; ruby-position: under }
        </style><body>
        <div><ruby>山<rt>やま</rt></ruby><ruby>川<rt>かわ</rt></ruby></div>
        <div style="line-height: 48px"><ruby>日<rt>ひ</rt></ruby></div>
        <div><ruby>木<rt></rt></ruby></div>
        </body>"#,
    );
    assert_eq!(node(&dump, "1/0").rect.height, 32.0);
    assert_eq!(node(&dump, "1/0/0").rect.y, 2.0);
    assert_eq!(node(&dump, "1/0/0/0").rect.y, 22.0);
    assert_eq!(node(&dump, "1/0/1/0").rect.y, 22.0);
    assert_eq!(node(&dump, "1/1").rect.y, 32.0);
    assert_eq!(node(&dump, "1/1").rect.height, 48.0);
    assert_eq!(node(&dump, "1/2").rect.height, 24.0);
}

#[test]
fn max_inline_size_limits_the_content_box_before_layout() {
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; width: 200px; font-size: 10px }
        div { max-inline-size: 12em }
        </style><body><div style="padding: 2px"><section style="width: 100%"></section></div>
        <div style="width: 180px; max-inline-size: 40%"></div>
        <div style="width: 60px"></div>
        <div style="max-inline-size: -10px; max-inline-size: auto"></div>
        <div style="max-inline-size: none"></div>
        <div style="max-inline-size: 0"></div></body>"#,
    );
    assert_eq!(node(&dump, "1/0").rect.width, 124.0);
    assert_eq!(node(&dump, "1/0/0").rect.width, 120.0);
    assert_eq!(node(&dump, "1/1").rect.width, 80.0);
    assert_eq!(node(&dump, "1/2").rect.width, 60.0);
    assert_eq!(node(&dump, "1/3").rect.width, 120.0);
    assert_eq!(node(&dump, "1/4").rect.width, 200.0);
    assert_eq!(node(&dump, "1/5").rect.width, 0.0);
}

#[test]
fn vertical_rl_max_inline_size_limits_height() {
    let dump = render(
        r#"<!doctype html><style>
        html { writing-mode: vertical-rl }
        body { margin: 0; height: 200px }
        div { width: 70px; height: 160px; max-inline-size: 25% }
        </style><body><div></div></body>"#,
    );
    let rect = &node(&dump, "1/0").rect;
    assert_eq!(rect.width, 70.0);
    assert_eq!(rect.height, 50.0);
}

#[test]
fn nested_var_fallback_preserves_width() {
    let dump = render(include_str!("corpus/nested-var-fallback.html"));
    assert_eq!(node(&dump, "1/0").rect.width, 80.0);
    assert_eq!(node(&dump, "1/1").rect.width, 80.0);
    assert_eq!(node(&dump, "1/2").rect.width, 42.0);
}

/// 审查项 4：块容器里文本与块兄弟并列时包进匿名块盒（CSS 2 §9.2.1.1），文本不丢、占行高。
#[test]
fn anonymous_block_boxes_keep_text_around_block_siblings() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; line-height: 20px; } p { margin: 0; height: 30px; }
        </style></head><body><div>Hello <p></p> world</div></body></html>"#,
    );
    let div = node(&dump, "1/0");
    // 匿名块（20）+ p（30）+ 匿名块（20）。
    assert_eq!(div.rect.height, 70.0);
    assert_eq!(node(&dump, "1/0/0").rect.y, 20.0);
    assert_eq!(
        div.texts.len(),
        2,
        "Hello 与 world 两个文本节点都应出现在转储里"
    );
}

/// 审查项 5：与块兄弟并列的行内元素进匿名块按行内排，宽度不是容器宽。
#[test]
fn inline_element_beside_block_sibling_stays_inline() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; line-height: 20px; } div { width: 320px; } p { margin: 0; height: 10px; }
        </style></head><body><div><span></span><p></p></div></body></html>"#,
    );
    let span = node(&dump, "1/0/0");
    assert_eq!(span.rect.width, 0.0, "空 span 宽应为 0 而非 320");
    assert_eq!(
        node(&dump, "1/0").rect.height,
        10.0,
        "只含空行内元素的匿名块不产生行盒"
    );
}

/// 审查项 6：`<br>` 强制断行；inline-block 的 width / padding / border 计入原子盒。
#[test]
fn br_forces_line_break_and_inline_block_uses_its_width() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; line-height: 20px; }
        .ib { display: inline-block; width: 80px; height: 30px; padding: 3px; border: 2px solid; }
        </style></head><body><p style="margin:0">a<br>b<br><br>c</p><p style="margin:0"><span class="ib"></span></p></body></html>"#,
    );
    assert_eq!(
        node(&dump, "1/0").rect.height,
        80.0,
        "a / b / 空行 / c 共 4 行"
    );
    // 第二个 <br> 在第 2 行：矩形顶 = 行顶 20 + 半行距 (20 - 16) / 2 = 22（无字体时回退度量 13 + 3）。
    assert_eq!(node(&dump, "1/0/1").rect.y, 22.0);
    let ib = node(&dump, "1/1/0");
    assert_eq!(ib.rect.width, 90.0);
    assert_eq!(ib.rect.height, 40.0);
}

/// 审查项 7：空块的上下外边距穿透折叠（CSS 2 §8.3.1），并与前后兄弟一起折叠。
#[test]
fn empty_block_margins_collapse_through() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; } .wrap { border-top: 1px solid; }
        .a { margin: 10px 0; height: 10px; } .e { margin: 30px 0 20px; } .n { margin-top: -12px; }
        </style></head><body><div class="wrap"><div class="a"></div><div class="e"></div><div class="a"></div><div class="e"><div class="n"></div></div><div class="a"></div></div></body></html>"#,
    );
    // 第一个 .a：1 + 10 = 11；与空块折叠 max(10, 30, 20, 10) = 30 → 第二个 .a 在 11 + 10 + 30 = 51。
    assert_eq!(node(&dump, "1/0/0").rect.y, 11.0);
    assert_eq!(node(&dump, "1/0/2").rect.y, 51.0);
    // 第二个空块含负外边距子块：正最大 30 + 负最小 -12 = 18 → 第三个 .a 在 51 + 10 + 18 = 79。
    assert_eq!(node(&dump, "1/0/4").rect.y, 79.0);
}

#[test]
fn unitless_line_height_uses_the_childs_rounded_font_size() {
    let dump = render(
        r#"<!doctype html><style>body { margin: 0; line-height: 2 }</style><body>
        <div style="font-size: 15.4px">a<br>b<br>c</div>
        <div style="font-size: 16.1px">a<br>b<br>c</div>
        <div style="font-size: 18.4px; line-height: 1.75">a<br>b<br>c</div>
        <div style="font-size: 15.4px; line-height: 28px">a<br>b</div></body>"#,
    );
    // 三个小数字号分别覆盖进位、舍去和倍率乘积仍有不足一个布局单位的尾数。
    assert_eq!(node(&dump, "1/0").rect.height, 3.0 * 30.8125);
    assert_eq!(node(&dump, "1/1").rect.height, 3.0 * 32.1875);
    assert_eq!(node(&dump, "1/2").rect.height, 3.0 * 32.203125);
    assert_eq!(node(&dump, "1/3").rect.height, 56.0);
}

/// 审查项 8：行盒高度由支柱与各行内盒（自身字号、半行距）按基线对齐取并集，大字号内容撑高行盒。
#[test]
fn line_box_grows_with_larger_inline_content() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>body { margin: 0; } p { margin: 0; width: 300px; }</style></head>
        <body><p>a</p><p>a<span style="font-size:2em">B</span></p><p style="line-height:20px">a<span style="font-size:2em">B</span></p></body></html>"#,
    );
    let plain = node(&dump, "1/0").rect.height;
    let big = node(&dump, "1/1").rect.height;
    assert!(big > plain, "2em 内容应撑高 normal 行盒：{big} <= {plain}");
    // 固定 line-height 下，行内盒高度 = 20px 但基线对齐后 32px 字号的半行距为负，行盒仍 ≥ 20。
    assert!(node(&dump, "1/2").rect.height >= 20.0);
}

/// 审查项 9：word-spacing 作用于全部 CSS 词分隔符（含 NBSP）。
#[test]
fn word_separators_include_nbsp() {
    for ch in [
        '\u{0020}',
        '\u{00A0}',
        '\u{1361}',
        '\u{10100}',
        '\u{10101}',
        '\u{1039F}',
        '\u{1091F}',
    ] {
        assert!(is_word_separator(ch), "U+{:04X} 应为词分隔符", ch as u32);
    }
    for ch in ['\u{3000}', '\t', 'a', '\u{2009}'] {
        assert!(!is_word_separator(ch), "U+{:04X} 不是词分隔符", ch as u32);
    }
}

/// 审查项 10：UAX #50 表由 Unicode 17.0.0 VerticalOrientation.txt 生成。
#[test]
fn vertical_orientation_table_matches_unicode_data() {
    assert_eq!(vertical_orientation('a'), VerticalOrientation::Rotated);
    assert_eq!(vertical_orientation('漢'), VerticalOrientation::Upright);
    assert_eq!(vertical_orientation('§'), VerticalOrientation::Upright);
    assert_eq!(vertical_orientation('©'), VerticalOrientation::Upright);
    assert_eq!(vertical_orientation('←'), VerticalOrientation::Rotated);
    assert_eq!(
        vertical_orientation('、'),
        VerticalOrientation::TransformedUpright
    );
    assert_eq!(
        vertical_orientation('ー'),
        VerticalOrientation::TransformedRotated
    );
    assert_eq!(
        vertical_orientation('（'),
        VerticalOrientation::TransformedRotated
    );
    assert_eq!(vertical_orientation('😀'), VerticalOrientation::Upright);
    // 未分配的 CJK 扩展平面默认 U。
    assert_eq!(
        vertical_orientation('\u{3FFFD}'),
        VerticalOrientation::Upright
    );
    // Blink IsUprightInMixedVertical：VO ≠ R 即直立（Tr 用 vert 替换字形直立排）。
    assert!(is_vertical_upright('、'));
    assert!(is_vertical_upright('ー'));
    assert!(!is_vertical_upright('←'));
}

/// 审查项 1：`@layer` 与 `:where()` 按 CSS Cascade 5 处理；两种矩阵注入方式按各自的层叠位置生效。
#[test]
fn cascade_layers_where_and_both_matrix_injections() {
    // 未分层作者样式胜过分层样式，与特异性无关。
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        @layer base { body div#x { width: 100px; } }
        div { width: 50px; }
        :where(div) { height: 7px; }
        div { height: 9px; }
        </style></head><body><div id="x"></div></body></html>"#,
    );
    assert_eq!(node(&dump, "1/0").rect.width, 50.0);
    assert_eq!(node(&dump, "1/0").rect.height, 9.0);

    // `:where(html)` 特异性为 0：普通 <style> 注入（html，特异性 1）胜出；@layer 注入输给未分层作者样式。
    let html = r#"<!DOCTYPE html><html><head><style>:where(html) { font-size: 10px; } div { width: 10em; }</style></head><body><div></div></body></html>"#;
    let mut opts = unit_opts("unit/inject.html");
    opts.font_size_px = 20.0;
    opts.matrix_injection = MatrixInjection::Layer;
    let layer = render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump;
    assert_eq!(node(&layer, "1/0").rect.width, 100.0);
    opts.matrix_injection = MatrixInjection::StyleElement;
    let style_el = render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump;
    assert_eq!(node(&style_el, "1/0").rect.width, 200.0);
    // 普通 <style> 注入真的出现在 <head> 首位（参考端 DOM 也会有这个元素）。
    assert_eq!(style_el.root.children[0].children[0].tag, "style");
    opts.matrix_injection = MatrixInjection::None;
    let none = render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump;
    assert_eq!(node(&none, "1/0").rect.width, 100.0);
}

/// 审查项 13：基础 flex（伸缩、gap、对齐、换行、列方向）。
#[test]
fn flex_container_distributes_main_axis_and_aligns_cross_axis() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; }
        .row { display: flex; width: 320px; gap: 8px; }
        .g1 { flex: 1; height: 10px; } .g2 { flex: 2; height: 20px; } .fx { width: 60px; flex-shrink: 0; height: 30px; }
        .c { display: flex; width: 300px; height: 50px; justify-content: center; align-items: center; }
        .c > div { width: 40px; height: 10px; }
        .w { display: flex; flex-wrap: wrap; width: 300px; } .w > div { width: 120px; height: 10px; }
        .col { display: flex; flex-direction: column; height: 100px; } .col > div { height: 10px; } .col .g1 { flex: 1; }
        </style></head><body>
        <div class="row"><div class="g1"></div><div class="g2"></div><div class="fx"></div></div>
        <div class="c"><div></div><div></div></div>
        <div class="w"><div></div><div></div><div></div></div>
        <div class="col"><div></div><div class="g1"></div><div></div></div>
        </body></html>"#,
    );
    // 320 - 60 - 2×8 = 244 按 1:2 分：81.33 / 162.67。
    let g1 = node(&dump, "1/0/0").rect;
    let g2 = node(&dump, "1/0/1").rect;
    let fx = node(&dump, "1/0/2").rect;
    assert!((g1.width - 244.0 / 3.0).abs() < 1.0 / 32.0);
    assert!((g2.width - 488.0 / 3.0).abs() < 1.0 / 32.0);
    assert_eq!(fx.x, 260.0);
    // 默认 align-items: stretch：自动高度项目拉伸到行高 30，显式高度不变。
    assert_eq!(node(&dump, "1/0").rect.height, 30.0);
    assert_eq!(g1.height, 10.0);
    // 居中：主轴 (300 - 80) / 2 = 110，交叉轴 (50 - 10) / 2 = 20。
    let c0 = node(&dump, "1/1/0").rect;
    assert_eq!((c0.x, c0.y - node(&dump, "1/1").rect.y), (110.0, 20.0));
    // 换行：两项一行，第三项换到第二行。
    assert_eq!(node(&dump, "1/2").rect.height, 20.0);
    assert_eq!(node(&dump, "1/2/2").rect.x, 0.0);
    // 列方向：100 - 20 = 80 给 flex:1 的中间项。
    assert_eq!(node(&dump, "1/3/1").rect.height, 80.0);
    assert_eq!(
        node(&dump, "1/3/2").rect.y - node(&dump, "1/3").rect.y,
        90.0
    );
}

/// 审查项 3：hyphens:auto 用 Chromium 自带的 `hyph-*.hyb`（minikin 格式）断字，规则同 Blink。
/// 词典随 Chromium 发布、不进本仓库；用 `FL_HYPHEN_DATA=<chrome>/hyphen-data cargo test -- --ignored` 运行。
#[test]
#[ignore = "需要 Chromium 的 hyphen-data 目录：设置 FL_HYPHEN_DATA 后用 --ignored 运行"]
fn hyphenation_matches_blink_with_chromium_dictionaries() {
    let dir = std::env::var("FL_HYPHEN_DATA")
        .expect("未设置 FL_HYPHEN_DATA（Chromium hyphen-data 目录）");
    let reg = HyphenationRegistry::from_dir(Path::new(&dir)).expect("读取 hyphen-data 失败");
    let de = reg.for_lang(Some("de")).expect("缺 de 词典");
    let word = "Rechtsschutzversicherungsgesellschaften";
    let cuts: Vec<&str> = de
        .hyphen_locations(word)
        .iter()
        .map(|&i| &word[..i])
        .collect();
    assert!(
        cuts.contains(&"Rechtsschutzversicherungsgesell"),
        "{cuts:?}"
    );
    // Blink：英语不断首字母大写的词；词长 < 5 不断；前缀 ≥ 2、后缀 ≥ 2。
    let en = reg.for_lang(Some("en")).expect("缺 en 词典");
    assert!(en.hyphen_locations("Internationalization").is_empty());
    assert!(!en.hyphen_locations("internationalization").is_empty());
    assert!(en.hyphen_locations("abcd").is_empty());
    for loc in en.hyphen_locations("internationalization") {
        assert!(loc >= 2 && "internationalization".len() - loc >= 2);
    }
    // 词首引号 / 词尾标点不参与断字，但偏移仍按原串计。
    let quoted = "«Достопримечательности».";
    let ru = reg.for_lang(Some("ru")).expect("缺 ru 词典");
    assert!(ru
        .hyphen_locations(quoted)
        .iter()
        .any(|&i| &quoted[..i] == "«Достопри"));
}

/// 将文本按允许的断行字节边界用 `|` 连接，便于与 UAX #14 / CSS Text 3 规范样例对照。
fn join_breaks(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
    lang: Option<&str>,
) -> String {
    let breaks = line_break_opportunities_for_lang(text, line_break, word_break, lang);
    let mut parts: Vec<&str> = Vec::new();
    let mut prev: usize = 0;
    for pos in breaks {
        if pos > prev && pos <= text.len() {
            parts.push(&text[prev..pos]);
            prev = pos;
        }
    }
    if prev < text.len() {
        parts.push(&text[prev..]);
    }
    parts.join("|")
}

/// UAX #14（Unicode 15.1+ LB19/LB19a）与 CSS Text 3 §5.3 / ICU4C CJ 规则单测：
/// 覆盖简中/港繁/日/韩/英文下 auto/normal/strict/loose/anywhere 及 word-break 组合。
#[test]
fn cjk_line_break_uax14_lb19a_and_css_text3_rules() {
    // 1. 波浪号（U+301C）与双连字符（U+30A0）：中文 auto/normal 允许前断，strict 禁断；
    //    日文显式 normal 允许前断、auto 走 line_normal 禁断、strict 禁断；英文均禁断。
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "少|女|〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "少|女|〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "少|女〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-HK")
        ),
        "少|女|〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("ja")
        ),
        "少|女|〜|少|年"
    );
    assert_eq!(
        join_breaks("少女〜少年", LineBreak::Auto, WordBreak::Normal, Some("ja")),
        "少|女〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("ja")
        ),
        "少|女〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("en")
        ),
        "少|女〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女゠少年",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "少|女|゠|少|年"
    );

    // 2. 引号 QU：strict 走 UAX #14 LB19/LB19a（依赖两侧 EA ∈ {F, W, H}）；
    //    中文 auto/normal 走 ICU4C line_normal_cj（“ 按非东亚宽 OP 遵守 LB30，” 按 CL）。
    assert_eq!(
        join_breaks(
            "English“中文”English",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "English“中|文”|English"
    );
    assert_eq!(
        join_breaks(
            "English“中文”English",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "English“中|文”English"
    );
    assert_eq!(
        join_breaks(
            "中“English”文字",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|“English”|文|字"
    );
    assert_eq!(
        join_breaks(
            "中“English”文字",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中“English”文|字"
    );
    assert_eq!(
        join_breaks(
            "汉字“A”汉字",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "汉|字“A”汉|字"
    );
    assert_eq!(
        join_breaks(
            "中文“”中文",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|文“”中|文"
    );
    assert_eq!(
        join_breaks(
            "中文“”中文",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|文|“”|中|文"
    );
    assert_eq!(
        join_breaks(
            "‘单引号’测试",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "‘单|引|号’|测|试"
    );
    assert_eq!(
        join_breaks(
            "‘单引号’测试",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "‘单|引|号’|测|试"
    );
    assert_eq!(
        join_breaks(
            "中‘English’文字",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中‘English’文|字"
    );
    // QU_Other（ASCII 直引号）两侧均禁断；QU_Pi/QU_Pf（法语尖引号）在东亚宽字符间可断。
    assert_eq!(
        join_breaks(
            "中\"文\"字",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中\"文\"字"
    );
    assert_eq!(
        join_breaks(
            "中«文»字",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|«文»|字"
    );
    // LB9 组合字符透明吸收：基字符的东亚宽度决定 LB19a。
    assert_eq!(
        join_breaks(
            "e\u{0301}“中”e\u{0301}",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "e\u{0301}“中”e\u{0301}"
    );
    assert_eq!(
        join_breaks(
            "中\u{0301}“文”中",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中\u{0301}|“文”|中"
    );

    // 3. 破折号（B2）与小假名（CJ）。
    assert_eq!(
        join_breaks(
            "测试——断行",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "测|试|——|断|行"
    );
    assert_eq!(
        join_breaks(
            "中——“文”——中",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|——“文”——|中"
    );
    assert_eq!(
        join_breaks(
            "中——“文”——中",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|——|“文”|——|中"
    );
    assert_eq!(
        join_breaks(
            "ぁあぃいっ",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "ぁ|あ|ぃ|い|っ"
    );
    assert_eq!(
        join_breaks(
            "ぁあぃいっ",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "ぁ|あぃ|いっ"
    );
    assert_eq!(
        join_breaks(
            "ぁあぃいっ",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("ko")
        ),
        "ぁ|あ|ぃ|い|っ"
    );

    // 4. CSS Text 3 §5.3 loose：IN 仅在 IN 之间可断（略…|…，不断 略|…），迭代符、居中标点、
    //    ID 后连字符与东亚宽 PO/PR 按规范放开，且不得短路破坏 LB14（OP ×）。
    assert_eq!(
        join_breaks("略……", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "略…|…"
    );
    assert_eq!(
        join_breaks("略……测试", LineBreak::Loose, WordBreak::Normal, Some("ja")),
        "略…|…|测|试"
    );
    assert_eq!(
        join_breaks("略……测试", LineBreak::Normal, WordBreak::Normal, Some("ja")),
        "略……|测|试"
    );
    assert_eq!(
        join_breaks("人々", LineBreak::Loose, WordBreak::Normal, Some("en")),
        "人|々"
    );
    assert_eq!(
        join_breaks("中・文", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "中|・|文"
    );
    assert_eq!(
        join_breaks("中・文", LineBreak::Loose, WordBreak::Normal, Some("en")),
        "中・|文"
    );
    assert_eq!(
        join_breaks(
            "（〜中",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "（〜|中"
    );
    assert_eq!(
        join_breaks("（・中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "（・|中"
    );
    assert_eq!(
        join_breaks("（々中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "（々|中"
    );
    assert_eq!(
        join_breaks("中‐中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "中|‐|中"
    );
    assert_eq!(
        join_breaks("a‐中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "a‐|中"
    );
    assert_eq!(
        join_breaks(
            "100％中",
            LineBreak::Loose,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "100|％|中"
    );
    assert_eq!(
        join_breaks("a％b", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "a％b"
    );
    assert_eq!(
        join_breaks("100°中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "100°|中"
    );
    assert_eq!(
        join_breaks("中°文", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "中|°|文"
    );
    assert_eq!(
        join_breaks(
            "中￥100",
            LineBreak::Loose,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|￥|100"
    );

    // 5. line-break: anywhere 与 word-break: keep-all / break-all 交互。
    assert_eq!(
        join_breaks(
            "女〜少",
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "女|〜|少"
    );
    // CSS Text 3 §5.3 anywhere：保留可折叠空格在行尾悬挂（不在空格前断，在空格后断），
    // 非断行空格（U+00A0）两侧可断，组合标记与 ZWJ 表情字素簇不拆开。
    assert_eq!(
        join_breaks(
            "He said hi",
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("en")
        ),
        "H|e |s|a|i|d |h|i"
    );
    assert_eq!(
        join_breaks(
            "中文 英文",
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|文 |英|文"
    );
    assert_eq!(
        join_breaks(
            "a\u{00A0}b e\u{0301} 👨‍👩‍👧c",
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("en")
        ),
        "a|\u{00A0}|b |e\u{0301} |👨‍👩‍👧|c"
    );
    assert_eq!(
        join_breaks(
            "ぁあぃいっ",
            LineBreak::Strict,
            WordBreak::BreakAll,
            Some("zh-CN")
        ),
        "ぁ|あぃ|いっ"
    );
    assert_eq!(
        join_breaks(
            "English“中文”English",
            LineBreak::Normal,
            WordBreak::BreakAll,
            Some("zh-CN")
        ),
        "E|n|g|l|i|s|h“中|文”|E|n|g|l|i|s|h"
    );
    // CSS Text 3 §5.2 break-all：AL/HL/NU/SA 按 ID 处理，放开 a|(、)|c、,|b、0|$、°|C，
    // 但保留 LB=CM 组合标记与 ZWJ 不断，且在 loose 下允许 ID ÷ {‐, –}。
    assert_eq!(
        join_breaks(
            "word,break.a(b)c",
            LineBreak::Normal,
            WordBreak::BreakAll,
            Some("en")
        ),
        "w|o|r|d,|b|r|e|a|k.|a|(b)|c"
    );
    assert_eq!(
        join_breaks(
            "1,000.50$ 100°C",
            LineBreak::Loose,
            WordBreak::BreakAll,
            Some("zh-CN")
        ),
        "1,|0|0|0.|5|0|$ |1|0|0°|C"
    );
    assert_eq!(
        join_breaks(
            "日‐本–語",
            LineBreak::Loose,
            WordBreak::BreakAll,
            Some("en")
        ),
        "日|‐|本|–|語"
    );
    assert_eq!(
        join_breaks(
            "e\u{0301}a\u{0300} 👨‍👩‍👧中文",
            LineBreak::Normal,
            WordBreak::BreakAll,
            Some("en")
        ),
        "e\u{0301}|a\u{0300} |👨‍👩‍👧|中|文"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Normal,
            WordBreak::KeepAll,
            Some("zh-CN")
        ),
        "少女|〜|少年"
    );
    assert_eq!(
        join_breaks(
            "々々ゝゞヽヾ",
            LineBreak::Loose,
            WordBreak::KeepAll,
            Some("ja")
        ),
        "々々ゝゞヽヾ"
    );
    assert_eq!(
        join_breaks(
            "中“English”文字",
            LineBreak::Strict,
            WordBreak::KeepAll,
            Some("zh-CN")
        ),
        "中“English”文字"
    );
}

/// break-all 下的 `SA`、LB21a 与 `line-break: anywhere` 的悬挂空白（均经 Chromium 实测）。
#[test]
fn break_all_sa_lb21a_and_anywhere_hanging_spaces() {
    assert_eq!(
        join_breaks("नमस्ते", LineBreak::Auto, WordBreak::BreakAll, Some("hi")),
        "न|म|स्ते"
    );
    assert_eq!(
        join_breaks("👩🏽‍💻ab", LineBreak::Auto, WordBreak::KeepAll, None),
        "👩🏽‍💻|ab"
    );
    assert_eq!(
        join_breaks("co-operate", LineBreak::Auto, WordBreak::KeepAll, None),
        "co-|operate"
    );
    assert_eq!(
        join_breaks("น้ำใจดีมาก", LineBreak::Auto, WordBreak::BreakAll, Some("th")),
        "น้|ำ|ใ|จ|ด|ี|ม|า|ก"
    );
    assert_eq!(
        join_breaks("กิ้", LineBreak::Auto, WordBreak::BreakAll, Some("th")),
        "กิ|้"
    );
    // SA 簇末标量单独换行（Chrome 160 width:0 实测）：老挝、缅文与 Chrome 一致。
    assert_eq!(
        join_breaks("မြန်မာ", LineBreak::Auto, WordBreak::BreakAll, Some("my")),
        "မ|ြ|န|်|မ|ာ"
    );
    assert_eq!(
        join_breaks("ນ້ຳໃຈ", LineBreak::Auto, WordBreak::BreakAll, Some("lo")),
        "ນ້|ຳ|ໃ|ຈ"
    );
    // 高棉 coeng（隐形叠加符）前不断，下一行不会以孤立的 U+17D2 开头。Chrome 的簇把 coeng
    // 与后一个辅音并在一起（`ក្|ក|ខ្ម|ែ|រ`），引擎按 UAX #29 分簇，仍多出 `ខ្|ម`（见 README 已知限制）。
    assert_eq!(
        join_breaks("ក្កខ្មែរ", LineBreak::Auto, WordBreak::BreakAll, Some("km")),
        "ក្|ក|ខ្|ម|ែ|រ"
    );
    assert_eq!(
        join_breaks("ขี", LineBreak::Anywhere, WordBreak::BreakAll, Some("th")),
        "ขี"
    );
    // 整段有两个候选断点。连字符落到下一行行首时才与后面的希伯来字母相连。
    assert_eq!(
        join_breaks("אב-גד", LineBreak::Normal, WordBreak::BreakAll, Some("he")),
        "א|ב|-|ג|ד"
    );
    assert_eq!(
        join_breaks("中-文", LineBreak::Normal, WordBreak::BreakAll, Some("zh")),
        "中-|文"
    );
    // CSS Text 3 §5.2：原始类 SA（含 Mn/Mc 组合标记）在 break-all 下按 ID 处理，与 Blink 的
    // break-all 表一致；原始类 CM 的组合标记与 ZWJ 仍由 LB9 附着在基字上。
    assert_eq!(
        join_breaks("ขี", LineBreak::Auto, WordBreak::BreakAll, Some("th")),
        "ข|ี"
    );
    assert_eq!(
        join_breaks(
            "a\u{301}b",
            LineBreak::Auto,
            WordBreak::BreakAll,
            Some("en")
        ),
        "a\u{301}|b"
    );
    // UAX #14 LB21a（Unicode 16.0）：HL (HY | BA) × [^HL]，HY 后接 HL 可断、接非 HL 不断。
    assert_eq!(
        join_breaks("שלום-עולם", LineBreak::Auto, WordBreak::Normal, Some("he")),
        "שלום-|עולם"
    );
    assert_eq!(
        join_breaks(
            "שלום\u{2010}abc",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("he")
        ),
        "שלום\u{2010}abc"
    );
    let anywhere = |t: &str, ws: WhiteSpace| -> String {
        let breaks = line_break_opportunities_with_white_space(
            t,
            LineBreak::Anywhere,
            WordBreak::Normal,
            ws,
            None,
        );
        let mut out = String::new();
        let mut prev = 0;
        for b in breaks {
            if b > prev && b <= t.len() {
                if !out.is_empty() {
                    out.push('|');
                }
                out.push_str(&t[prev..b]);
                prev = b;
            }
        }
        out
    };
    // U+3000 在行尾悬挂，其前不断；其他 Zs（U+2002）不悬挂。
    assert_eq!(
        anywhere("中\u{3000}文", WhiteSpace::Normal),
        "中\u{3000}|文"
    );
    assert_eq!(anywhere("a\u{2002}b", WhiteSpace::Normal), "a|\u{2002}|b");
    // 可折叠空白之后的 U+3000 落到下一行行首；悬挂段以 U+3000 开头时整段不断。
    assert_eq!(
        anywhere("a \u{3000}\u{3000}b", WhiteSpace::Normal),
        "a |\u{3000}\u{3000}|b"
    );
    assert_eq!(
        anywhere("a\u{3000} \u{3000}b", WhiteSpace::Normal),
        "a\u{3000} \u{3000}|b"
    );
    // pre-wrap 保留的空白无条件悬挂；break-spaces 不悬挂，空白前也可断。
    assert_eq!(anywhere("a \u{3000}b", WhiteSpace::PreWrap), "a \u{3000}|b");
    assert_eq!(anywhere("a b", WhiteSpace::BreakSpaces), "a| |b");
}

/// CSS Logical Properties `inline-size`/`block-size` 与 CSS Writing Modes §7.3.1
/// 正交竖排容器 `height: auto` 的 `fit-content` 收缩包裹单测。
#[test]
fn logical_sizes_and_orthogonal_vertical_auto_height() {
    // 单元单测环境不依赖外部字体文件：使用 `text-combine-upright: all`（每项在竖排中占
    // 1em 行内高度，40 项 × 20px = 800px 超过 640px 视口，且 635px / 20px = 31 项 = 620px < 635px，
    // 精确区分 fit-content 上限与折列后最大实际列高）。
    let long_tcy = "<span class=\"tcy\">12</span> ".repeat(40);
    let short_tcy = "<span class=\"tcy\">12</span> ".repeat(6);
    let html = format!(
        r#"<!DOCTYPE html><html><head><style>
        body {{ margin: 0; font-size: 20px; line-height: 24px; }}
        .h {{ inline-size: 80px; block-size: 30px; }}
        .v {{ writing-mode: vertical-rl; }}
        .tcy {{ text-combine-upright: all; }}
        .v-explicit p {{ inline-size: 64px; margin: 0 16px; }}
        .v-pad {{ padding-top: 5px; }}
        .v-mar {{ margin: 20px 0; }}
        .v-block p {{ margin: 0; }}
        .v-block-mbp p {{ margin: 10px 0; padding: 4px 0; border-top: 2px solid #000; }}
        .v-definite {{ height: 200px; }}
        </style></head><body>
        <div class="h"></div>
        <section class="v v-explicit"><p></p><p></p></section>
        <div class="v v-pad">{long_tcy}</div>
        <div class="v v-mar">{long_tcy}</div>
        <div class="v v-block"><p>{short_tcy}</p></div>
        <div class="v v-block-mbp"><p>{short_tcy}</p></div>
        <div class="v-definite"><div class="v">{long_tcy}</div></div>
        </body></html>"#
    );
    let dump = render(&html);
    let h_div = node(&dump, "1/0").rect;
    assert_eq!((h_div.width, h_div.height), (80.0, 30.0));
    let v_sec = node(&dump, "1/1").rect;
    // 竖排正交容器 height: auto 应收缩到子 <p> 的 inline-size（64px），而非视口高 640px。
    assert_eq!(v_sec.height, 64.0);
    assert_eq!(node(&dump, "1/1/0").rect.height, 64.0);
    // 超视口长内容 + padding-top: 5px：fit-content 内容高 = 635，边框盒高 = 640（非 620 + 5 = 625）。
    assert_eq!(node(&dump, "1/2").rect.height, 640.0);
    // 超视口长内容 + margin: 20px 0：可用空间扣除上下外边距 40，边框盒高 = 600。
    assert_eq!(node(&dump, "1/3").rect.height, 600.0);
    // 未设 inline-size 的块子元素 <p>（6 × 20px = 120px）：按内在 max-content 收缩到 120px。
    assert_eq!(node(&dump, "1/4").rect.height, 120.0);
    assert_eq!(node(&dump, "1/4/0").rect.height, 120.0);
    // 块子元素带行内方向 margin(20) + padding(8) + border(2) = 30：父高 150，子边框高 130。
    assert_eq!(node(&dump, "1/5").rect.height, 150.0);
    assert_eq!(node(&dump, "1/5/0").rect.height, 130.0);
    // 父块具有确定高度 200px 时，正交竖排容器以 200px 为可用行内空间。
    assert_eq!(node(&dump, "1/6/0").rect.height, 200.0);
}

fn conformance_env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

/// 冒烟用例（`conformance/corpus/smoke`）与引擎回归语料（`crates/fl_engine/tests/corpus`）
/// × 三个 core 变体 L1 严格比对（不过滤任何差异）。`features/` 用例按格子计入 ratchet，见对照脚本。
///
/// 前置：锁定字体（`node conformance/fonts/fetch_fonts.mjs`）与参考答案
/// （`node crates/fl_engine/scripts/conformance.mjs` 生成；回归语料的答案在参考目录的
/// `fl_engine-regression/` 下，由 extract.mjs 以 `--case-root crates/fl_engine/tests/corpus` 提取）。环境变量：
/// `FL_REFERENCE_DIR`（默认 conformance/out/reference）、`FL_MATRIX_INJECTION`（默认 layer，
/// 必须与生成参考答案的提取器一致）、`FL_HYPHEN_DATA`（Chromium hyphen-data 目录）。
/// 缺任何前置条件直接失败，不跳过。
#[test]
#[ignore = "需要锁定字体与参考端转储（Chromium），见 crates/fl_engine/README.md；用 cargo test -- --ignored 运行"]
fn conformance_all_cases_all_core_variants_strict() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fonts_dir = repo_root.join("conformance/fonts/files");
    assert!(
        fonts_dir.is_dir(),
        "缺锁定字体目录 {}：先跑 node conformance/fonts/fetch_fonts.mjs",
        fonts_dir.display()
    );
    let ref_root = repo_root.join(conformance_env(
        "FL_REFERENCE_DIR",
        "conformance/out/reference",
    ));
    assert!(ref_root.is_dir(), "缺参考答案目录 {}", ref_root.display());
    let injection = MatrixInjection::parse(&conformance_env("FL_MATRIX_INJECTION", "layer"))
        .expect("FL_MATRIX_INJECTION 只能是 layer / style-element / none");
    let hyphen_data_dir = std::env::var("FL_HYPHEN_DATA").ok().map(PathBuf::from);
    assert!(
        hyphen_data_dir.as_ref().is_some_and(|d| d.is_dir()),
        "未设置 FL_HYPHEN_DATA 或目录不存在：参考端 Chromium 会按 hyph-*.hyb 断字，引擎必须用同一份词典"
    );

    // (用例根目录, 参考答案根目录, 用例)：case_id 是用例相对其根目录的路径。
    let corpus = repo_root.join("conformance/corpus");
    let regression = repo_root.join("crates/fl_engine/tests/corpus");
    let regression_ref = ref_root.join("fl_engine-regression");
    let mut smoke: Vec<String> = Vec::new();
    collect_html(&corpus.join("smoke"), &corpus, &mut smoke);
    let mut reg: Vec<String> = Vec::new();
    collect_html(&regression, &regression, &mut reg);
    assert!(smoke.len() >= 9, "冒烟用例数异常：{}", smoke.len());
    assert!(
        !reg.is_empty(),
        "引擎回归语料为空：{}",
        regression.display()
    );
    let mut cases: Vec<(&Path, &Path, String)> = Vec::new();
    cases.extend(
        smoke
            .into_iter()
            .map(|c| (corpus.as_path(), ref_root.as_path(), c)),
    );
    cases.extend(
        reg.into_iter()
            .map(|c| (regression.as_path(), regression_ref.as_path(), c)),
    );
    cases.sort_by(|a, b| a.2.cmp(&b.2));

    let variants = [
        (360.0, 640.0, 2.0, 16.0, "normal"),
        (390.0, 844.0, 3.0, 20.0, "1.5"),
        (1920.0, 1080.0, 1.0, 14.0, "2.0"),
    ];
    let mut failures: Vec<String> = Vec::new();
    for (w, h, dpr, fs, lh) in variants {
        for (case_root, case_ref_root, case) in &cases {
            let opts = RenderOptions {
                case_id: case.clone(),
                viewport_width: w,
                viewport_height: h,
                device_pixel_ratio: dpr,
                font_size_px: fs,
                line_height: lh.to_owned(),
                matrix_injection: injection,
                hyphen_data_dir: hyphen_data_dir.clone(),
            };
            let base = case.trim_end_matches(".html");
            let ref_path = case_ref_root
                .join(base)
                .join(format!("{}.json", opts.variant_id()));
            let ref_text = std::fs::read_to_string(&ref_path)
                .unwrap_or_else(|e| panic!("缺参考答案 {}：{e}", ref_path.display()));
            let ref_dump = LayoutDump::from_json(&ref_text).unwrap();
            let out = render_file(&case_root.join(case), &opts).unwrap();
            let mismatches = diff::compare(&ref_dump, &out.layout_dump, diff::DEFAULT_TOLERANCE);
            if !mismatches.is_empty() {
                failures.push(format!(
                    "{case} {}：{} 处不一致，首处 {:?}",
                    opts.variant_id(),
                    mismatches.len(),
                    mismatches[0]
                ));
            }
        }
    }
    assert!(failures.is_empty(), "L1 不一致：\n{}", failures.join("\n"));
}

fn collect_html(dir: &Path, corpus: &Path, out: &mut Vec<String>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("读不了 {}：{e}", dir.display()));
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_html(&path, corpus, out);
        } else if path.extension().is_some_and(|e| e == "html") {
            let rel = path.strip_prefix(corpus).unwrap();
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}
