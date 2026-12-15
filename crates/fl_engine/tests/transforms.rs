//! CSS Transforms 1/2：一般矩阵的 getBoundingClientRect 包围盒、3D 展平与命中区域。
use fl_engine::layout::LayoutOutput;
use fl_engine::style::MatrixInjection;
use fl_engine::{render_html, RenderOptions};
use std::path::Path;

fn render(css: &str, body: &str) -> LayoutOutput {
    let html = format!(
        r#"<!DOCTYPE html><html lang="en"><style>
        body {{margin:0}} div {{width:100px; height:40px}}
        {css}</style><body>{body}</body>"#
    );
    render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "transforms".into(),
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

/// `<body>` 的第一个子元素的 L1 边框盒 `(x, y, width, height)`。
fn first_box(out: &LayoutOutput) -> [f64; 4] {
    let r = out.layout_dump.root.children[1].children[0].rect;
    [r.x, r.y, r.width, r.height]
}

/// L1 转储按 LayoutUnit 记录。
fn close(got: [f64; 4], want: [f64; 4]) {
    for (g, w) in got.iter().zip(want) {
        assert!((g - w).abs() <= 1. / 64., "{got:?} vs {want:?}");
    }
}

#[test]
fn rotate_y_without_perspective_compresses_horizontally() {
    let out = render(".t{transform:rotateY(60deg)}", r#"<div class="t">x</div>"#);
    close(first_box(&out), [25., 0., 50., 40.]);
}

#[test]
fn perspective_function_scales_points_near_the_viewer() {
    // d / (d - z) = 300 / 240 = 1.25，围绕中心 (50, 20) 放大。
    let out = render(
        ".t{transform:perspective(300px) translateZ(60px)}",
        r#"<div class="t"></div>"#,
    );
    close(first_box(&out), [-12.5, -5., 125., 50.]);
}

#[test]
fn parent_perspective_applies_only_through_the_child() {
    // 父元素自身不变换；子元素的 translateZ 经父元素透视放大。
    let out = render(
        ".p{perspective:300px; perspective-origin:50px 20px} .c{transform:translateZ(60px)}",
        r#"<div class="p"><div class="c"></div></div>"#,
    );
    let r = out.layout_dump.root.children[1].children[0].children[0].rect;
    close([r.x, r.y, r.width, r.height], [-12.5, -5., 125., 50.]);
}

#[test]
fn flat_parent_discards_child_depth() {
    // 父元素不保留 3D：子元素的 z 位移在父元素处展平，祖先透视看不到它。
    let flat = render(
        ".g{perspective:300px} .p{transform:rotateZ(0deg) translateX(1px)} .c{transform:translateZ(60px)}",
        r#"<div class="g"><div class="p"><div class="c"></div></div></div>"#,
    );
    let r = flat.layout_dump.root.children[1].children[0].children[0].children[0].rect;
    close([r.x, r.y, r.width, r.height], [1., 0., 100., 40.]);
}

#[test]
fn independent_properties_compose_in_fixed_order() {
    // translate → rotate → scale，与书写顺序无关；rotate 的 90° 是精确值。
    let out = render(
        ".t{scale:2; rotate:90deg; translate:10px 0; transform-origin:0 0}",
        r#"<div class="t"></div>"#,
    );
    close(first_box(&out), [-70., 0., 80., 200.]);
}

#[test]
fn hit_testing_follows_the_rotated_shape() {
    let out = render(
        ".t{width:100px; height:100px; transform:rotate(45deg)}",
        r#"<div class="t"></div>"#,
    );
    let map = &out.hit_map;
    let square = map
        .regions()
        .iter()
        .find(|r| r.rect.width == 100. && r.rect.height == 100.)
        .map(|r| r.node)
        .expect("旋转盒的命中区域");
    assert_eq!(map.hit_test(50., 50.), Some(square));
    // 包围盒的左上角在菱形之外，落到下面的 body / html。
    assert_ne!(map.hit_test(1., 1.), Some(square));
}

/// 帧里各 `push_transform` 分组的 `layer` 标记，按命令顺序。
fn group_layers(css: &str, body: &str) -> Vec<bool> {
    use fl_engine::{
        dom::DomTree,
        frame::Command,
        pipeline::{render_frame, Axes},
    };
    let html = format!(
        r#"<!DOCTYPE html><html lang="en"><style>
        body {{margin:0}} div {{width:100px; height:40px; background:#2a6}}
        {css}</style><body>{body}</body>"#
    );
    let opts = RenderOptions {
        case_id: "transform-layers".into(),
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
    };
    let (_, _, frame) = render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    frame
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::PushTransform { layer, .. } => Some(*layer),
            _ => None,
        })
        .collect()
}

#[test]
fn two_dimensional_transforms_paint_in_place_without_a_layer() {
    // 2D 旋转、斜切、独立属性与 opacity 都不是 Blink 的直接合成原因。
    for css in [
        ".t{transform:rotate(17deg)}",
        ".t{transform:skewX(20deg) matrix(1, .2, 0, 1, 3, 4)}",
        ".t{rotate:30deg; scale:1.5}",
        ".t{transform:rotate(10deg); opacity:.5}",
        ".t{transform:perspective(200px) rotate(10deg)}",
    ] {
        assert_eq!(
            group_layers(css, r#"<div class="t"></div>"#),
            [false],
            "{css}"
        );
    }
}

#[test]
fn three_dimensional_functions_and_scenes_get_composited_layers() {
    // k3DTransform / k3DRotate / k3DTranslate。
    for css in [
        ".t{transform:rotateX(40deg)}",
        ".t{transform:translateZ(5px) rotate(10deg)}",
        ".t{rotate:1 0 0 30deg}",
        ".t{translate:0 0 4px; rotate:10deg}",
    ] {
        assert_eq!(
            group_layers(css, r#"<div class="t"></div>"#),
            [true],
            "{css}"
        );
    }
    // kTransform3DSceneLeaf：父元素 preserve-3d，自身不是。2D 旋转的父元素本身没有 3D 后代以外的原因，
    // 但它有 3D 后代且 preserve-3d（kPreserve3DWith3DDescendants）。
    assert_eq!(
        group_layers(
            ".p{transform:rotate(5deg); transform-style:preserve-3d} .c{transform:rotateY(30deg)}",
            r#"<div class="p"><div class="c"></div></div>"#,
        ),
        [true, true]
    );
    // 父元素 flat：子元素的 3D 不向上传递，父元素仍按矢量绘制。
    assert_eq!(
        group_layers(
            ".p{transform:rotate(5deg)} .c{transform:rotateY(30deg)}",
            r#"<div class="p"><div class="c"></div></div>"#,
        ),
        [false, true]
    );
    // kPerspectiveWith3DDescendants：带 perspective 的旋转容器。
    assert_eq!(
        group_layers(
            ".p{transform:rotate(5deg); perspective:300px} .c{transform:rotateX(20deg)}",
            r#"<div class="p"><div class="c"></div></div>"#,
        ),
        [true, true]
    );
}
