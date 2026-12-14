//! 使用随引擎回归语料分发的 Ahem 文件，普通 CI 也能检查分片选择。
use std::path::Path;

use fl_engine::dom::DomTree;
use fl_engine::fonts::FontRegistry;
use fl_engine::style::load_document_styles;

fn registry(css: &str) -> FontRegistry {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/assets");
    let dom = DomTree::parse(&format!("<style>{css}</style>"));
    let mut fonts = FontRegistry::new();
    load_document_styles(&dom, &root, None, &mut fonts).unwrap();
    fonts
}

#[test]
fn ranges_filter_characters_before_trying_the_next_family() {
    let fonts = registry(
        r#"
        @font-face {font-family: special;src:url("ahem.woff");unicode-range:u+41-42, U+44, U+5?}
        @font-face {font-family: base;src:url("ahem.woff2")}
        "#,
    );
    let stack = ["special".into(), "base".into()];
    for ch in "ABDPZ".chars() {
        assert_eq!(
            fonts.resolve_for_char(&stack, ch).unwrap().family,
            "special",
            "{ch}"
        );
    }
    for ch in "CEa ".chars() {
        assert_eq!(
            fonts.resolve_for_char(&stack, ch).unwrap().family,
            "base",
            "{ch}"
        );
    }
    assert_eq!(fonts.primary_font(&stack).unwrap().family, "base");
    assert!(fonts.resolve_for_char(&stack[..1], 'C').is_none());
}

#[test]
fn same_family_respects_source_order_and_retains_the_selected_file() {
    let fonts = registry(
        r#"
        @font-face {font-family: mixed;src:url("ahem.woff")}
        @font-face {font-family: mixed;src:url("ahem.woff2");unicode-range:U+26, U+41-42}
        "#,
    );
    let stack = ["MIXED".into()];
    let base = fonts.resolve_for_char(&stack, 'D').unwrap();
    let special = fonts.resolve_for_char(&stack, '&').unwrap();
    assert_ne!(base.family, special.family);
    for font in [base, special] {
        assert!(std::ptr::eq(font, fonts.get(&font.family).unwrap()));
    }
    assert!(std::ptr::eq(
        special,
        fonts.resolve_for_char(&stack, 'B').unwrap()
    ));
    assert!(std::ptr::eq(base, fonts.primary_font(&stack).unwrap()));
}

#[test]
fn invalid_range_list_does_not_override_previous_valid_descriptor() {
    for invalid in [
        "U+40-20",
        "U+110000",
        "U+12?3",
        "U+2?????",
        "U+10,",
        "U+0041,U+xyz",
        "U+1-FFFFFF",
        "U+十",
    ] {
        let fonts = registry(&format!(
            r#"@font-face {{font-family:test;src:url("ahem.woff");unicode-range:U+41;unicode-range:{invalid};}}"#
        ));
        let stack = ["test".into()];
        assert!(fonts.resolve_for_char(&stack, 'B').is_none(), "{invalid}");
        assert!(fonts.resolve_for_char(&stack, 'A').is_some(), "{invalid}");
    }
}

#[test]
#[ignore = "需要 node conformance/fonts/fetch_fonts.mjs 下载锁定字体"]
fn emoji_variation_selector_prefers_explicit_cmap14_mapping() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    // 两个表情族的 @font-face 登记在 fonts.css，宿主另加载 supplemental.css。
    let dom = DomTree::parse(
        r#"<link rel="stylesheet" href="fonts.css"><link rel="stylesheet" href="supplemental.css">"#,
    );
    let mut fonts = FontRegistry::new();
    load_document_styles(&dom, &root, None, &mut fonts).unwrap();
    let stack = ["FL Noto Emoji".into(), "FL Noto Color Emoji".into()];
    let family = |text: &str| {
        fl_engine::text::pick_font_for_cluster(&fonts, &stack, text)
            .unwrap()
            .family
            .as_str()
    };
    assert_eq!(family("❤"), "FL Noto Emoji");
    assert_eq!(family("❤️"), "FL Noto Color Emoji");
    assert_eq!(family("👩🏽‍💻"), "FL Noto Emoji");
}

#[test]
#[ignore = "需要 node conformance/fonts/fetch_fonts.mjs 下载锁定字体"]
fn host_supplemental_stack_routes_symbols_like_blink_fallback_priority() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let dom = DomTree::parse(
        r#"<link rel="stylesheet" href="fonts.css"><link rel="stylesheet" href="supplemental.css">"#,
    );
    let mut fonts = FontRegistry::new();
    load_document_styles(&dom, &root, None, &mut fonts).unwrap();
    // 宿主栈：正文字体之后接 --fl-font-supplemental（次序见 supplemental.css）。
    let stack: Vec<String> = [
        "FL Noto Serif",
        "FL Noto Sans Math",
        "FL Noto Sans Symbols 2",
        "FL Noto Sans Symbols",
        "FL Noto Emoji",
        "FL Noto Color Emoji",
        "FL Plangothic P1",
    ]
    .map(String::from)
    .into();
    let family = |text: &str| {
        fl_engine::text::pick_font_for_cluster(&fonts, &stack, text)
            .unwrap()
            .family
            .clone()
    };
    // 数学运算符与箭头：数学字体。↔ 是默认文本呈现的 emoji，也走文字字体（Blink kText）。
    for text in ["∑", "⟶", "↔", "⧉"] {
        assert_eq!(family(text), "FL Noto Sans Math", "{text}");
    }
    // 杂项符号：默认文本呈现，越过 emoji 字体。
    assert_eq!(family("✔"), "FL Noto Sans Symbols 2");
    for text in ["☺", "♃", "☊", "🜀"] {
        assert_eq!(family(text), "FL Noto Sans Symbols", "{text}");
    }
    // 默认 emoji 呈现（Emoji_Presentation=Yes）：符号字体的 unicode-range 已去掉，落到单色 emoji。
    for text in ["⌚", "⭐", "♈", "😀"] {
        assert_eq!(family(text), "FL Noto Emoji", "{text}");
    }
    // VS15：第一个没有彩色表、有基字的字体；VS16：第一个 cmap 14 收录或带彩色表的字体。
    assert_eq!(family("✔\u{FE0E}"), "FL Noto Sans Symbols 2");
    assert_eq!(family("⌚\u{FE0E}"), "FL Noto Emoji");
    for text in ["✔\u{FE0F}", "↔\u{FE0F}", "⌚\u{FE0F}", "#\u{FE0F}\u{20E3}"] {
        assert_eq!(family(text), "FL Noto Color Emoji", "{text}");
    }
    // 非 emoji 字符后的 VS16 不约束字体选择（Blink `IsEmojiVariationSequence`）。
    assert_eq!(family("∑\u{FE0F}"), "FL Noto Sans Math");
}

mod matching {
    use super::registry;
    use fl_engine::fonts::font_match::{FontQuery, FontSelectionRequest, FontSelectionValue};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn query(weight: f64, slope: f64) -> FontQuery {
        FontQuery {
            request: FontSelectionRequest {
                weight: FontSelectionValue::new(weight),
                width: FontSelectionValue::new(100.),
                slope: FontSelectionValue::new(slope),
            },
            italic_keyword: slope == 14.,
            synthesize_weight: true,
            synthesize_style: true,
            optical_sizing: true,
            font_size: 16.,
            variations: Vec::new(),
            legacy_weight: weight as u16,
        }
    }

    #[test]
    fn weight_descriptors_select_one_face_group_per_request() {
        let mut fonts = registry(
            r#"
            @font-face {font-family: pair;src:url("ahem.woff");font-weight:300}
            @font-face {font-family: pair;src:url("ahem.woff2");font-weight:700}
            "#,
        );
        let mut cache = BTreeMap::new();
        let light = fonts
            .bind_family("pair", &query(400., 0.), &mut cache)
            .unwrap();
        let heavy = fonts
            .bind_family("pair", &query(600., 0.), &mut cache)
            .unwrap();
        // 同一请求复用同一实例族。
        assert_eq!(
            fonts.bind_family("PAIR", &query(400., 0.), &mut cache),
            Some(light.clone())
        );
        let same = |key: &str, shard: &str| {
            Arc::ptr_eq(
                &fonts.get(key).unwrap().data,
                &fonts.get(shard).unwrap().data,
            )
        };
        // 400 在 400–500 之间找不到更重的面，退而选更轻的 300；600 先向上选 700。
        assert!(same(&light, "pair\u{0}0"));
        assert!(same(&heavy, "pair\u{0}1"));
        assert!(!fonts.get(&heavy).unwrap().synthetic_bold());
        // 绑定后的族只含所选组，不再回退到另一字重的面。
        let stack = [light];
        let picked = &fonts.resolve_for_char(&stack, 'A').unwrap().family;
        assert!(same(picked, "pair\u{0}0"));
    }

    #[test]
    fn regular_only_family_synthesizes_bold_and_italic() {
        let mut fonts = registry(r#"@font-face {font-family: solo;src:url("ahem.woff")}"#);
        let mut cache = BTreeMap::new();
        // 普通请求与旧行为等价，沿用原族名。
        assert_eq!(
            fonts.bind_family("solo", &query(400., 0.), &mut cache),
            None
        );
        let bold = fonts
            .bind_family("solo", &query(700., 0.), &mut cache)
            .unwrap();
        assert!(fonts.get(&bold).unwrap().synthetic_bold());
        assert!(!fonts.get(&bold).unwrap().synthetic_italic());
        let italic = fonts
            .bind_family("solo", &query(400., 14.), &mut cache)
            .unwrap();
        assert!(fonts.get(&italic).unwrap().synthetic_italic());
        // 低于 600 的字重与低于 14 度的倾斜不合成。
        assert_eq!(
            fonts.bind_family("solo", &query(599., 13.), &mut cache),
            None
        );
    }

    #[test]
    fn declared_bold_face_is_not_emboldened_again() {
        let mut fonts = registry(
            r#"
            @font-face {font-family: duo;src:url("ahem.woff")}
            @font-face {font-family: duo;src:url("ahem.woff2");font-weight:bold;font-style:italic}
            "#,
        );
        let mut cache = BTreeMap::new();
        let key = fonts
            .bind_family("duo", &query(700., 14.), &mut cache)
            .unwrap();
        let font = fonts.get(&key).unwrap();
        assert!(!font.synthetic_bold() && !font.synthetic_italic());
    }
}
