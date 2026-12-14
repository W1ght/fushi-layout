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
