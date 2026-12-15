//! HTML 文档模式对 UA 边距的影响；不依赖字体或浏览器。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn first_top(doctype: &str, before: &str, css: &str) -> f64 {
    let html = format!(
        "{doctype}<style>body{{margin:0;padding-top:1px}} p{{height:12px;{css}}}</style><body>{before}<p><span></span></p></body>"
    );
    let opts = RenderOptions {
        case_id: "unit/mode.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let root = render_html(&html, Path::new("."), &opts)
        .unwrap()
        .layout_dump
        .root;
    root.children[1].children.last().unwrap().rect.y
}

#[test]
fn parser_controls_ua_margins_without_overriding_author_styles() {
    assert_eq!(first_top("", "\n <!-- 注释 --> \t", ""), 1.);
    assert_eq!(first_top("", "", "margin-top:1em"), 17.);
    assert_eq!(first_top("", "", "margin-block-start:9px"), 10.);
    assert_eq!(first_top("<!doctype html>", "", ""), 17.);
    assert_eq!(
        first_top(
            r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "x.dtd">"#,
            "",
            ""
        ),
        17.
    );
    assert_eq!(first_top("", "<div style='height:4px'></div>", ""), 21.);
}

// ---- 非表格排版 quirk（对照 Blink refs/branch-heads/8127）。同一片段分别以三种文档模式排版。
// 只用固定尺寸的 SVG 图片与块，断言不依赖具体字体度量。

const STANDARDS: &str = "<!DOCTYPE html>";
const LIMITED: &str = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">"#;
const QUIRKS: &str = "";

/// 20×30 的 SVG 图片。
const IMG: &str = "<img src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='20' height='30'/>\">";

fn dump(doctype: &str, css: &str, body: &str) -> fl_tree::BoxNode {
    let html = format!(
        "{doctype}<html><head><style>body{{margin:0}}{css}</style></head><body>{body}</body></html>"
    );
    let opts = RenderOptions {
        case_id: "unit/quirks-layout.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    render_html(&html, Path::new("."), &opts)
        .unwrap()
        .layout_dump
        .root
}

fn rects(node: &fl_tree::BoxNode, tag: &str) -> Vec<fl_tree::Rect> {
    let mut out = Vec::new();
    if node.tag == tag {
        out.push(node.rect);
    }
    for child in &node.children {
        out.extend(rects(child, tag));
    }
    out
}

/// `<div>{inner}</div>` 的高度。
fn div_height(doctype: &str, inner: &str) -> f64 {
    let html = inner.replace("IMG", IMG);
    rects(&dump(doctype, "", &format!("<div>{html}</div>")), "div")[0].height
}

/// 行高 quirk（`InLineHeightQuirksMode`，quirks 与 limited-quirks）：根行盒不预放支柱，
/// 只含图片的行高等于图片高度。
#[test]
fn line_height_quirk_drops_root_strut_for_image_only_lines() {
    assert!(div_height(STANDARDS, "IMG") > 30.);
    assert_eq!(div_height(QUIRKS, "IMG"), 30.);
    assert_eq!(div_height(LIMITED, "IMG"), 30.);
    assert_eq!(div_height(QUIRKS, "IMGIMG"), 30.);
}

/// 根盒文字（图片间的空格）、单独成行的 `<br>` 仍放支柱（`EnsureTextMetrics`、`PlaceControlItem`）；
/// 图片后的 `<br>` 所在盒已有度量，不再补。
#[test]
fn line_height_quirk_keeps_strut_for_text_and_control_items() {
    for doctype in [QUIRKS, LIMITED] {
        assert_eq!(
            div_height(doctype, "IMG IMG"),
            div_height(STANDARDS, "IMG IMG")
        );
        assert_eq!(div_height(doctype, "<br>"), div_height(STANDARDS, "<br>"));
        assert!(div_height(doctype, "<br>") > 0.);
        assert_eq!(div_height(doctype, "IMG<br>IMG"), 60.);
    }
    assert!(div_height(STANDARDS, "IMG<br>IMG") > 60.);
}

/// 行内方向没有边框 / 内边距的 span 是 `IsEmptyItem`（quirk 下外边距不算），不计入其支柱；
/// 有内边距的 span 计入。
#[test]
fn line_height_quirk_skips_struts_of_empty_inline_boxes() {
    let margin = "<span style='font-size:40px;margin-left:6px'>IMG</span>";
    assert!(div_height(STANDARDS, margin) > 30.);
    assert_eq!(div_height(QUIRKS, margin), 30.);
    let padded = "<span style='font-size:40px;padding-left:2px'>IMG</span>";
    assert_eq!(div_height(QUIRKS, padded), div_height(STANDARDS, padded));
    assert!(div_height(QUIRKS, padded) > 30.);
}

/// `width: 1px` 表格中唯一单元格的宽度（即其最小内容宽度）。
fn cell_min_width(doctype: &str, td_style: &str, inner: &str) -> f64 {
    let html = inner.replace("IMG", IMG);
    let body =
        format!("<table style='width:1px'><tr><td style='{td_style}'>{html}</td></tr></table>");
    rects(
        &dump(doctype, "td{padding:0}table{border-spacing:0}", &body),
        "td",
    )[0]
    .width
}

/// sticky images（`IsStickyImagesQuirkForContentSize`）：只在 quirks、auto 宽单元格求内容尺寸时
/// 图片之间不断行；有空格照常可断；非图片原子盒之后可断，图片之后不可断。
#[test]
fn sticky_images_quirk_glues_images_in_auto_width_cells() {
    assert_eq!(cell_min_width(STANDARDS, "", "IMGIMG"), 20.);
    assert_eq!(cell_min_width(LIMITED, "", "IMGIMG"), 20.);
    assert_eq!(cell_min_width(QUIRKS, "", "IMGIMG"), 40.);
    assert_eq!(cell_min_width(QUIRKS, "", "IMG IMG"), 20.);
    let ib = "<span style='display:inline-block;width:16px;height:4px'></span>";
    let mixed = format!("{ib}IMG{ib}");
    assert_eq!(cell_min_width(STANDARDS, "", &mixed), 20.);
    assert_eq!(cell_min_width(QUIRKS, "", &mixed), 36.);
    // 指定宽度的单元格、单元格内块的行内内容都不适用。
    assert_eq!(cell_min_width(QUIRKS, "width:1px", "IMGIMG"), 20.);
    assert_eq!(cell_min_width(QUIRKS, "", "<div>IMGIMG</div>"), 20.);
}

/// body 填满视口（`IsQuirkyAndFillsViewport` / `ClampIntrinsicBlockSize`）：外边距与首末子盒
/// 折叠后，body 恰好填到视口底部；有内边距时不折叠，按自身外边距扣除。
#[test]
fn quirky_body_fills_viewport() {
    let css = "body{margin:10px 8px 14px}";
    let kids = "<div style='height:30px;margin-top:24px'></div><div style='height:20px;margin-bottom:18px'></div>";
    let standards = dump(STANDARDS, css, kids);
    let body = rects(&standards, "body")[0];
    assert_eq!((body.y, body.height), (24., 50.));
    assert_eq!(standards.rect.height, 92.);
    let quirks = dump(QUIRKS, css, kids);
    let body = rects(&quirks, "body")[0];
    assert_eq!((body.y, body.height), (24., 640. - 24. - 18.));
    assert_eq!(quirks.rect.height, 640.);
    let padded = dump(QUIRKS, "body{margin:10px 8px 14px;padding:1px}", kids);
    let body = rects(&padded, "body")[0];
    assert_eq!((body.y, body.height), (10., 640. - 24.));
    // limited-quirks 不适用。
    let limited = dump(LIMITED, css, kids);
    assert_eq!(rects(&limited, "body")[0].height, 50.);
}

/// 百分比高度 quirk：auto 高度的普通块把父级的百分比解析高度传下去，
/// 填满视口的 body 有确定高度（`CalculateDefaultBlockSize`）。
#[test]
fn quirky_percentage_height_passes_through_auto_blocks() {
    let probe = "<div><div><div id='p' style='height:25%;width:4px'></div></div></div>";
    let last = |doctype: &str, css: &str| {
        rects(&dump(doctype, css, probe), "div")
            .last()
            .unwrap()
            .height
    };
    assert_eq!(last(STANDARDS, ""), 0.);
    assert_eq!(last(LIMITED, ""), 0.);
    assert_eq!(last(QUIRKS, ""), 160.);
    // body 的默认高度扣除自身外边距：(640 - 16) × 25%。
    assert_eq!(last(QUIRKS, "body{margin:8px}"), 156.);
}

/// quirks 下非绝对定位替换元素的 min / max-height 百分比按可用块尺寸解析，不经百分比穿透。
#[test]
fn quirky_replaced_min_max_height_use_available_block_size() {
    let img = |style: &str| IMG.replace("<img ", &format!("<img style='display:block;{style}' "));
    let height = |doctype: &str, body: String| rects(&dump(doctype, "", &body), "img")[0].height;
    let capped = img("height:50%;max-height:10%");
    assert_eq!(height(STANDARDS, capped.clone()), 30.);
    // body 的直接子盒：可用块尺寸是 body 的默认高度 640。
    assert_eq!(height(QUIRKS, capped.clone()), 64.);
    // auto 块里：height 百分比穿透到 640，max-height 百分比的可用块尺寸不确定。
    assert_eq!(height(QUIRKS, format!("<div>{capped}</div>")), 320.);
    let floor = img("min-height:20%");
    assert_eq!(height(STANDARDS, floor.clone()), 30.);
    assert_eq!(height(QUIRKS, floor.clone()), 128.);
    assert_eq!(height(QUIRKS, format!("<div>{floor}</div>")), 30.);
}
