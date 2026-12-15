//! 弹性项目把首行基线传给父盒，内在尺寸和最终排版使用同一组行内盒边。
use fl_engine::display_list::DisplayItem;
use fl_engine::layout::LayoutOutput;
use fl_engine::style::MatrixInjection;
use fl_engine::{render_html, RenderOptions};
use std::path::Path;

fn render(css: &str, body: &str) -> LayoutOutput {
    let html = format!(
        r#"<!DOCTYPE html><html lang="en"><style>
          @font-face {{font-family:test; src:url("tests/corpus/assets/ahem.woff")}}
          body {{margin:0;font-family:test;font-size:10px;line-height:1}}
          .row {{display:flex;align-items:baseline}}
          .big {{font-size:20px}}
          {css}
        </style><body>{body}</body></html>"#
    );
    render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "flex".into(),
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
}

#[test]
fn nested_flex_uses_the_first_line_and_preserves_descent() {
    let out = render(
        ".inner{display:flex;padding:2px 0 3px;border:1px solid}",
        r#"<div class="row"><div class="big">X</div><div class="inner"><div>X<br>X</div></div></div>"#,
    );
    let row = &out.layout_dump.root.children[1].children[0];
    // Ahem 的基线距顶部为 0.8em。内层第一行的基线在 11px，第二行在 21px。
    assert_eq!(row.children[0].rect.y, 0.0);
    assert_eq!(row.children[1].rect.y, 5.0);
    assert_eq!(row.children[1].rect.height, 27.0);
    assert_eq!(row.rect.height, 32.0);
}

#[test]
fn baseline_groups_honor_margin_and_align_self() {
    let out = render(
        ".row{align-items:stretch}.big,.small,.auto{align-self:first baseline}.small{margin:2px 0 8px}.auto{margin-top:auto}",
        r#"<div class="row"><div class="big">X</div><div class="small">X</div><div class="auto">X</div></div>"#,
    );
    let row = &out.layout_dump.root.children[1].children[0];
    assert_eq!(row.rect.height, 26.0);
    assert_eq!(row.children[1].rect.y, 8.0);
    assert_eq!(row.children[2].rect.y, 16.0);
}

#[test]
fn baseline_groups_are_per_line_with_synthetic_baseline() {
    let out = render(
        ".row{width:40px;flex-wrap:wrap}.row div{width:20px}.empty{height:12px}",
        r#"<div class="row"><div class="big">X</div><div>X</div><div class="empty"></div><div>X</div></div>"#,
    );
    let row = &out.layout_dump.root.children[1].children[0];
    assert_eq!(row.children[1].rect.y, 8.0);
    assert_eq!(row.children[2].rect.y, 20.0);
    assert_eq!(row.children[3].rect.y, 24.0);
    assert_eq!(row.rect.height, 34.0);
}

#[test]
fn nested_inline_edges_contribute_to_intrinsic_size_and_position() {
    let out = render(
        "span{margin:0 3px;padding:0 2px;border:1px solid}",
        r#"<div class="row"><div>X<span><span>X</span></span>X</div><div>X</div></div>"#,
    );
    let row = &out.layout_dump.root.children[1].children[0];
    let outer = &row.children[0].children[0];
    let inner = &outer.children[0];
    assert_eq!(row.children[0].rect.width, 54.0);
    assert_eq!(row.children[1].rect.x, 54.0);
    assert_eq!((outer.rect.x, outer.rect.width), (13.0, 28.0));
    assert_eq!((inner.rect.x, inner.rect.width), (19.0, 16.0));
    assert_eq!(inner.texts[0].clusters[0].rects[0].x, 22.0);
}

#[test]
fn inline_margins_only_apply_to_first_and_last_fragments() {
    let out = render("body{width:24px}span{margin:0 4px}", "<span>XX XX</span>");
    let span = &out.layout_dump.root.children[1].children[0];
    let text = &span.texts[0].clusters;
    assert_eq!(text[0].rects[0].x, 4.0);
    assert_eq!(text[3].rects[0].x, 0.0);
    assert_eq!(text[3].rects[0].y, 10.0);
}

#[test]
fn reverse_changes_the_main_axis_only_once() {
    let body = r#"<div class="row"><div>X</div><div>XX</div></div>"#;
    let out = render(".row{width:50px;gap:4px;flex-direction:row-reverse}", body);
    let row = &out.layout_dump.root.children[1].children[0];
    assert_eq!(
        (row.children[0].rect.x, row.children[1].rect.x),
        (40.0, 16.0)
    );
    let out = render(
        ".row{width:50px;gap:4px;flex-direction:row-reverse;direction:rtl}",
        body,
    );
    let row = &out.layout_dump.root.children[1].children[0];
    assert_eq!(
        (row.children[0].rect.x, row.children[1].rect.x),
        (0.0, 14.0)
    );
    let out = render(
        ".row{height:50px;gap:4px;flex-direction:column-reverse}",
        body,
    );
    let row = &out.layout_dump.root.children[1].children[0];
    assert_eq!(
        (row.children[0].rect.y, row.children[1].rect.y),
        (40.0, 26.0)
    );
}

#[test]
fn stretching_nested_flex_discards_only_its_trial_paint() {
    let out = render(
        ".row{height:40px;align-items:stretch}.inner{display:flex;align-items:center}",
        r#"<div class="row"><div>X</div><div class="inner"><div>X</div></div><div>X</div></div>"#,
    );
    let mut positions = Vec::new();
    for item in out.display_list.items {
        if let DisplayItem::GlyphRun { glyphs, .. } = item {
            positions.extend(glyphs.into_iter().map(|glyph| (glyph.x, glyph.y)));
        }
    }
    assert_eq!(positions, [(0.0, 8.0), (10.0, 23.0), (20.0, 8.0)]);
}

#[test]
fn flex_avoids_floats_and_reclaims_width_after_clearance() {
    let out=render("body{width:100px}.left{float:left;width:20px;height:10px}.right{float:right;width:30px;height:30px}",r#"<div class="left"></div><div class="right"></div><div class="row">X</div><div class="row">X</div><div class="row" style="width:80%">X</div>"#);
    let children = &out.layout_dump.root.children[1].children;
    assert_eq!((children[2].rect.x, children[2].rect.width), (20.0, 50.0));
    assert_eq!((children[3].rect.x, children[3].rect.width), (0.0, 70.0));
    assert_eq!((children[4].rect.y, children[4].rect.width), (30.0, 80.0));
}

fn glyph_x(frame: &LayoutOutput) -> Vec<f64> {
    frame
        .display_list
        .items
        .iter()
        .filter_map(|item| {
            if let DisplayItem::GlyphRun { glyphs, .. } = item {
                Some(glyphs)
            } else {
                None
            }
        })
        .flatten()
        .map(|g| g.x)
        .collect()
}

#[test]
fn fractional_flex_share_moves_ink_to_the_allocated_layout_unit() {
    let out = render(
        ".row{width:100px}.first{flex:1}.second{flex:2}",
        r#"<div class="row"><div class="first">X</div><div class="second">Y</div></div>"#,
    );
    let row = &out.layout_dump.root.children[1].children[0];
    assert_eq!(row.children[0].rect.width, 33.328125);
    assert_eq!(row.children[1].rect.x, 33.328125);
    assert_eq!(glyph_x(&out), [0., 33.328125]);
}

#[test]
fn odd_layout_unit_stays_at_main_end_when_centering() {
    let out = render(
        ".row{width:20.015625px;justify-content:center}",
        r#"<div class="row"><div>X</div></div>"#,
    );
    let item = &out.layout_dump.root.children[1].children[0].children[0];
    assert_eq!(item.rect.x, 5.0);
    assert_eq!(glyph_x(&out), [5.0]);
}

#[test]
fn collapsed_inline_separates_text_paint_origins() {
    let out = render("body{letter-spacing:.1px}", "X <span> </span> Y");
    let text = &out.layout_dump.root.children[1].texts[1];
    let y = text.clusters.iter().find(|g| g.text == "Y").unwrap();
    let ink = glyph_x(&out);
    assert_eq!(ink[2], y.rects[0].x);
}

#[test]
fn in_flow_backgrounds_precede_overflowing_ink_but_opacity_stays_grouped() {
    let html = r#"<div class="row"><div>X</div></div><div class="next"></div>"#;
    for (extra, background_first) in [
        ("", true),
        ("opacity:.5", false),
        ("position:relative", false),
    ] {
        let out = render(
            &format!(".row{{height:5px}}.next{{height:10px;background:#123456;{extra}}}"),
            html,
        );
        let items = &out.display_list.items;
        let ink = items
            .iter()
            .position(|i| matches!(i, DisplayItem::GlyphRun { .. }))
            .unwrap();
        let background = items
            .iter()
            .position(|i| {
                matches!(
                    i,
                    DisplayItem::FillRect {
                        color: [18, 52, 86, 255],
                        ..
                    }
                )
            })
            .unwrap();
        assert_eq!(background < ink, background_first);
    }
}

/// 行内块的基线按 kInlineBlock 算法求：块流从子盒取的「末基线」是子盒的行内基线——弹性容器取
/// 首基线（首行的共享基线或首个项目），不是末行 / 末个项目（Blink
/// `PropagateBaselineFromBlockChild` 与 `UseLastBaselineForInlineBaseline`）。CfT 158 实测基线距
/// 行内块顶：[文字, 30px 空块] 居中 18；[空块, 文字] 30；flex-start 8；换行后文字在首行 8；
/// 块子盒后接 [空块, 文字] 的弹性容器 40；inline-flex [空块, 文字] 30。
#[test]
fn inline_block_takes_the_first_baseline_of_a_flex_child() {
    let out = render(
        ".ib{display:inline-block}.fx{display:flex;align-items:center}.e{width:5px;height:30px}",
        r#"<div>x<span class="ib"><span class="fx"><span>T</span><span class="e"></span></span></span></div>
           <div>x<span class="ib"><span class="fx"><span class="e"></span><span>T</span></span></span></div>
           <div>x<span class="ib"><span class="fx" style="align-items:flex-start"><span>T</span><span class="e"></span></span></span></div>
           <div>x<span class="ib"><span class="fx" style="flex-wrap:wrap;width:12px"><span>T</span><span class="e"></span></span></span></div>
           <div>x<span class="ib"><div>T</div><span class="fx"><span class="e"></span><span>U</span></span></span></div>
           <div>x<span style="display:inline-flex"><span class="e"></span><span>T</span></span></div>"#,
    );
    let body = &out.layout_dump.root.children[1];
    let expected = [18.0, 30.0, 8.0, 8.0, 40.0, 30.0];
    for (div, want) in body.children.iter().zip(expected) {
        let ib = &div.children[0];
        // 「x」的基线在其字素框顶下 8px（Ahem 上伸 0.8em）。
        let x_top = div.texts[0].clusters[0].rects[0].y;
        assert_eq!(x_top + 8.0 - ib.rect.y, want, "{}", div.path);
    }
}
