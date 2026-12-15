//! 弹性布局各机制的几何回归（Ahem：每个字形 1em 见方，基线距顶 0.8em）。
//! 期望值都由规范直接推出，不依赖字体整形细节。
use fl_engine::layout::LayoutOutput;
use fl_engine::style::MatrixInjection;
use fl_engine::{render_html, RenderOptions};
use std::path::Path;

fn render(css: &str, body: &str) -> LayoutOutput {
    let html = format!(
        r#"<!DOCTYPE html><html lang="en"><style>
          @font-face {{font-family:test; src:url("tests/corpus/assets/ahem.woff")}}
          body {{margin:0;font-family:test;font-size:10px;line-height:1}}
          {css}
        </style><body>{body}</body></html>"#
    );
    render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "flex-mechanisms".into(),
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
fn wrap_reverse_stacks_lines_from_the_cross_end() {
    let out = render(
        ".f{display:flex;flex-wrap:wrap-reverse;width:100px}.f>div{width:60px}",
        r#"<div class="f"><div>X</div><div>X</div></div>"#,
    );
    let f = &out.layout_dump.root.children[1].children[0];
    assert_eq!(f.rect.height, 20.0);
    assert_eq!(f.children[0].rect.y, 10.0);
    assert_eq!(f.children[1].rect.y, 0.0);
}

#[test]
fn align_content_distributes_free_cross_space_between_lines() {
    let out = render(
        ".f{display:flex;flex-wrap:wrap;width:100px;height:100px}.f>div{width:60px}\
         .c{align-content:center}.sb{align-content:space-between}.st>div{border:0}",
        r#"<div class="f c"><div>X</div><div>X</div></div><div class="f sb"><div>X</div><div>X</div></div><div class="f st"><div>X</div><div>X</div></div>"#,
    );
    let body = &out.layout_dump.root.children[1];
    let c = &body.children[0];
    assert_eq!(c.children[0].rect.y - c.rect.y, 40.0);
    assert_eq!(c.children[1].rect.y - c.rect.y, 50.0);
    let sb = &body.children[1];
    assert_eq!(sb.children[1].rect.y - sb.rect.y, 90.0);
    // 默认 normal 按 stretch：两行各分得 40px，拉伸项目随行变高。
    let st = &body.children[2];
    assert_eq!(st.children[0].rect.height, 50.0);
    assert_eq!(st.children[1].rect.y - st.rect.y, 50.0);
}

#[test]
fn justify_start_ignores_row_reverse_but_flex_start_follows_it() {
    let out = render(
        ".f{display:flex;flex-direction:row-reverse;width:100px}.f>div{width:20px}\
         .s{justify-content:start}",
        r#"<div class="f s"><div>X</div><div>X</div></div><div class="f"><div>X</div><div>X</div></div>"#,
    );
    let body = &out.layout_dump.root.children[1];
    let s = &body.children[0];
    assert_eq!(s.children[0].rect.x, 20.0);
    assert_eq!(s.children[1].rect.x, 0.0);
    let fs = &body.children[1];
    assert_eq!(fs.children[0].rect.x, 80.0);
    assert_eq!(fs.children[1].rect.x, 60.0);
}

#[test]
fn last_baseline_aligns_items_to_the_line_end() {
    let out = render(
        ".f{display:flex;align-items:last baseline}",
        r#"<div class="f"><div>X</div><div>X<br>X</div></div>"#,
    );
    let f = &out.layout_dump.root.children[1].children[0];
    assert_eq!(f.rect.height, 20.0);
    assert_eq!(f.children[0].rect.y, 10.0);
    assert_eq!(f.children[1].rect.y, 0.0);
}

#[test]
fn column_wrap_breaks_by_definite_height() {
    let out = render(
        ".f{display:flex;flex-flow:column wrap;height:25px;width:200px;column-gap:5px;align-content:flex-start}\
         .f>div{width:30px}",
        r#"<div class="f"><div>X</div><div>X</div><div>X</div></div>"#,
    );
    let f = &out.layout_dump.root.children[1].children[0];
    assert_eq!(f.children[1].rect.y, 10.0);
    assert_eq!(f.children[2].rect.x, 35.0);
    assert_eq!(f.children[2].rect.y, 0.0);
}

#[test]
fn absolute_child_static_position_follows_container_alignment() {
    let out = render(
        ".f{display:flex;position:relative;justify-content:center;align-items:center;width:100px;height:50px}\
         .a{position:absolute;width:20px;height:10px}",
        r#"<div class="f"><div class="a"></div></div>"#,
    );
    let f = &out.layout_dump.root.children[1].children[0];
    assert_eq!(f.children[0].rect.x, 40.0);
    assert_eq!(f.children[0].rect.y, 20.0);
}

#[test]
fn definite_basis_that_cannot_grow_caps_the_intrinsic_contribution() {
    let out = render(
        ".ib{display:inline-block}.f{display:flex}.i{flex:0 0 30px;min-width:0}",
        r#"<div class="ib"><div class="f"><div class="i">XXXXX</div></div></div>"#,
    );
    let ib = &out.layout_dump.root.children[1].children[0];
    assert_eq!(ib.rect.width, 30.0);
}

#[test]
fn vertical_row_flex_grows_along_the_inline_axis() {
    let out = render(
        ".v{writing-mode:vertical-rl;display:flex;height:100px}.v>div{flex:1}",
        r#"<div class="v"><div>X</div><div>X</div></div>"#,
    );
    let v = &out.layout_dump.root.children[1].children[0];
    assert_eq!(v.children[0].rect.height, 50.0);
    assert_eq!(v.children[1].rect.y - v.rect.y, 50.0);
    assert_eq!(v.children[0].rect.x, v.children[1].rect.x);
}

#[test]
fn vertical_row_baseline_aligns_central_baselines() {
    // 竖排 row 是平行对齐上下文：项目读自身的 central 基线（Ahem 单列中线距块起点 5px），
    // 右内边距 6px 的项目基线距右缘 11px，另一项目须右移 6px 让两条基线重合。
    let out = render(
        ".v{writing-mode:vertical-rl;display:flex;height:100px;align-items:baseline}\
         .p{padding-right:6px}",
        r#"<div class="v"><div>X</div><div class="p">X</div></div>"#,
    );
    let v = &out.layout_dump.root.children[1].children[0];
    assert_eq!(v.rect.width, 16.0);
    assert_eq!(v.children[0].rect.x, v.rect.x);
    assert_eq!(v.children[0].rect.width, 10.0);
    assert_eq!(v.children[1].rect.x, v.rect.x);
}

#[test]
fn vertical_column_baseline_synthesizes_from_inline_size_center() {
    // 竖排 column 是非平行上下文：基线书写模式为 horizontal-tb，竖排项目按容器的 central
    // 字体基线从物理高度中线合成（20px 项目为 10，40px 项目为 20）。
    let out = render(
        ".v{writing-mode:vertical-rl;display:flex;flex-direction:column;height:100px;align-items:baseline}\
         .a{height:20px}.b{height:40px}",
        r#"<div class="v"><div class="a">X</div><div class="b">X</div></div>"#,
    );
    let v = &out.layout_dump.root.children[1].children[0];
    assert_eq!(v.children[0].rect.y - v.rect.y, 10.0);
    assert_eq!(v.children[1].rect.y - v.rect.y, 0.0);
}

#[test]
fn vertical_row_intrinsic_inline_size_uses_hypothetical_of_rigid_items() {
    // 确定基准 30px 且不能伸缩的项目，对竖排容器行内方向内在尺寸的贡献取假设主尺寸而非内容 50px。
    let out = render(
        ".v{writing-mode:vertical-rl;display:flex}.i{flex:0 0 30px;min-height:0}",
        r#"<div class="v"><div class="i">XXXXX</div></div>"#,
    );
    let v = &out.layout_dump.root.children[1].children[0];
    assert_eq!(v.rect.height, 30.0);
}

#[test]
fn vertical_column_wrap_stretches_anonymous_items() {
    // 多行容器的行交叉尺寸拉伸到 100px，匿名文本项目随之以 100px 行内尺寸重排，居中后起于 30px。
    let out = render(
        ".v{writing-mode:vertical-rl;display:flex;flex-flow:column wrap;height:100px;text-align:center}",
        r#"<div class="v">XXXX<div>YYYYYYYY</div></div>"#,
    );
    let v = &out.layout_dump.root.children[1].children[0];
    let x = &v.texts[0].clusters[0].rects[0];
    assert_eq!(x.y - v.rect.y, 30.0);
}

#[test]
fn wrapping_container_shrink_to_fit_does_not_prebreak_lines() {
    // Blink 只在 `max-content-sizing: shrink-to-fit`（branch 8127 为 test 状态特性）下按约束宽度
    // 预先分行；默认 max-content 为单行之和 120px，收缩适应结果取可用宽度 100px，再在布局时折行。
    let out = render(
        ".w{width:100px}.ib{display:inline-block}.f{display:flex;flex-wrap:wrap}.f>div{width:60px}",
        r#"<div class="w"><div class="ib"><div class="f"><div>X</div><div>X</div></div></div></div>"#,
    );
    let ib = &out.layout_dump.root.children[1].children[0].children[0];
    assert_eq!(ib.rect.width, 100.0);
    let f = &ib.children[0];
    assert_eq!(f.children[1].rect.y - f.rect.y, 10.0);
}
