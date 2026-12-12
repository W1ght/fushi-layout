use fl_engine::style::{LineBreak, WordBreak};
use fl_engine::text::line_break_opportunities_for_lang;

/// 返回包括行尾在内的可断片段，保留原文用于检查 UTF-8 偏移。
fn fragments(text: &str, word: WordBreak) -> Vec<&str> {
    let mut start = 0;
    line_break_opportunities_for_lang(text, LineBreak::Auto, word, None)
        .into_iter()
        .map(|end| {
            let part = &text[start..end];
            start = end;
            part
        })
        .collect()
}

#[test]
fn dictionary_uses_lookahead_and_preserves_surrounding_text() {
    for mode in [WordBreak::Normal, WordBreak::KeepAll] {
        assert_eq!(fragments("น้ำใจดีมาก", mode), ["น้ำใจ", "ดี", "มาก"]);
        assert_eq!(
            fragments("น้ำใจดีมาก กำลังเรียนหนังสือ", mode),
            ["น้ำใจ", "ดี", "มาก ", "กำลัง", "เรียน", "หนังสือ"]
        );
    }
}

#[test]
fn break_all_protects_conjuncts_and_handles_sa_clusters() {
    assert_eq!(
        fragments("น้ำใจดี", WordBreak::BreakAll),
        ["น้", "ำ", "ใ", "จ", "ด", "ี"]
    );
    assert_eq!(fragments("नमस्ते", WordBreak::BreakAll), ["न", "म", "स्ते"]);
    assert_eq!(fragments("👨‍👩‍👧中文", WordBreak::BreakAll), ["👨‍👩‍👧", "中", "文"]);
}

#[test]
fn ascii_punctuation_is_contextual() {
    for mode in [WordBreak::Normal, WordBreak::KeepAll] {
        assert_eq!(fragments("item-23", mode), ["item-", "23"]);
        assert_eq!(fragments("path/to/file!ok", mode), ["path/to/file!ok"]);
    }
    assert_eq!(fragments("a-b", WordBreak::BreakAll), ["a", "-", "b"]);
    assert_eq!(fragments("👍🏽a", WordBreak::KeepAll), ["👍🏽", "a"]);
    assert_eq!(fragments("ﾀﾞｲｽ", WordBreak::KeepAll), ["ﾀﾞｲｽ"]);
}

#[test]
#[ignore = "需要锁定字体，见 crates/fl_engine/README.md"]
fn fragments_of_a_thai_cluster_share_one_dom_offset() {
    use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;
    let opts = RenderOptions {
        case_id: "thai-wrap.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let html = r#"<!doctype html><html lang="th"><link rel="stylesheet" href="fonts.css">
        <style>div{font-family:var(--fl-font-thai);word-break:break-all}</style>
        <div style="width:0">น้ำ</div><div>น้ำ</div>"#;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let output = render_html(html, &dir, &opts).unwrap();
    let body = &output.layout_dump.root.children[1];
    for (node, expected) in body.children.iter().zip([2, 1]) {
        let clusters = &node.texts[0].clusters;
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].rects.len(), expected);
        assert_eq!(clusters[0].text, "น้ำ");
    }
    assert_eq!(body.children.len(), 2);
}

/// 以连续三行检验舍入在行内完成，不把小数残差积到下一行。
#[test]
#[ignore = "需要锁定字体，见 crates/fl_engine/README.md"]
fn unitless_line_height_rounds_font_before_multiplication() {
    use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;
    let opts = RenderOptions {
        case_id: "unitless-line-height.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 25.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    };
    let html = r#"<!doctype html><html><link rel="stylesheet" href="fonts.css">
        <style>div{font-family:var(--fl-font-latin);line-height:1.75}</style>
        <div style="font-size:16.1px">a<br>b<br>c</div>
        <div style="font-size:18.4px">a<br>b<br>c</div>
        <div style="font-size:1.15em;width:17em">a<br>b<br>c</div>"#;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let output = render_html(html, &dir, &opts).unwrap();
    let boxes = &output.layout_dump.root.children[1].children;
    assert_eq!(boxes[0].rect.height, 3. * 28.15625);
    assert_eq!(boxes[1].rect.height, 3. * 32.203125);
    assert_eq!(boxes[2].rect.height, 3. * 50.3125);
    assert_eq!(boxes[2].rect.width, 488.75);
}
