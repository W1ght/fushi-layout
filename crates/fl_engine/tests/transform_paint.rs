//! 变换只影响视觉几何；绘制状态由祖先变换累积，不能从已经缩放的最终盒子再次猜测。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn frame_for(contents: &str) -> Frame {
    let opts = RenderOptions {
        case_id: "transform.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.5,
        font_size_px: 16.,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let html = format!("<!doctype html><body style='margin:0'>{contents}</body>");
    let (_, _, frame) = render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    frame
}

#[test]
fn nested_scale_maps_border_thickness_and_corner_axes_once() {
    let frame=frame_for("<div style='transform:scale(2,1.5);transform-origin:0 0'><div style='width:80px;height:40px;transform:scale(-1.5,2);transform-origin:0 0;border:solid red;border-width:1px 2px 3px 4px;border-radius:4px 5px 6px 7px'></div></div>");
    let (rect, radii, widths) = frame
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            Command::Box {
                rect,
                radii,
                widths: Some(w),
                ..
            } => Some((rect, radii, w)),
            _ => None,
        })
        .unwrap();
    assert_eq!((rect.x, rect.width, rect.height), (-258., 258., 132.));
    assert_eq!(*widths, [3., 12., 9., 6.]);
    assert_eq!(*radii, [[15., 15.], [12., 12.], [21., 21.], [18., 18.]]);
}

#[test]
fn fractional_box_edges_are_not_resnapped_after_scale() {
    let frame=frame_for("<div style='width:33px;height:7px;transform:scale(1.5,2);transform-origin:0 0;border:1px solid;background:red'></div>");
    assert!(frame.commands.iter().any(|cmd| matches!(cmd,
        Command::Box{rect,widths:Some(widths),..}
        if (rect.width,rect.height)==(52.5,18.) && *widths==[2.,1.5,2.,1.5])));
    assert!(frame.commands.iter().any(|cmd| matches!(cmd,
        Command::Box{rect,widths:None,color:[255,0,0,255],..}
        if (rect.width,rect.height)==(52.5,18.))));
}

#[test]
fn transformed_descendants_stack_after_flow_and_respect_clip_scope() {
    let frame=frame_for("<div><div style='background:red;height:4px;transform:translateY(4px)'></div></div><div style='background:blue;height:4px'></div><div style='background:green;height:5px;transform:scale(0)'></div>");
    let colors: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::Box { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(
        colors,
        [[255, 255, 255, 255], [0, 0, 255, 255], [255, 0, 0, 255]]
    );
    let clipped=frame_for("<div style='overflow:hidden'><div style='height:20px;background:red;transform:translateY(2px)'></div></div>");
    assert!(matches!(
        clipped.commands.as_slice(),
        [
            _,
            Command::Push { clip: Some(_), .. },
            Command::Box {
                color: [255, 0, 0, 255],
                ..
            },
            Command::Pop
        ]
    ));
}

#[test]
fn fractional_layout_origin_is_snapped_before_transform() {
    let frame=frame_for("<div style='margin:0.375px 0 0 21.25px;box-sizing:border-box;width:40px;height:20px;transform-origin:0 0;transform:translate(0.5px,0.5px) scale(1.5);background:red'></div>");
    assert!(frame.commands.iter().any(|cmd| matches!(cmd,
        Command::Box{rect,color:[255,0,0,255],..}
        if (rect.x,rect.y,rect.width,rect.height)==(21.5,0.5,60.,30.))));
}

#[test]
fn pure_vertical_translation_preserves_subpixel_glyph_origin() {
    let frame = frame_for(
        r#"<style>
      @font-face {font-family:test;src:url("tests/corpus/assets/ahem.woff")}
      span {display:inline-block; font:10px test; font-family:test; font-size:10px;
            margin-left:5.375px; transform:translateY(-1px)}
    </style><span>X</span>"#,
    );
    let x = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::GlyphRun { glyphs, .. } => Some(glyphs[0].x),
            _ => None,
        })
        .unwrap();
    assert_eq!(x, 5.375);
}

#[test]
fn counter_and_separator_use_distinct_rounded_origins() {
    let frame = frame_for(
        r#"<style>
        @font-face {font-family:test;src:url("tests/corpus/assets/ahem.woff")}
        div {font:10px test;font-family:test;font-size:10px;letter-spacing:.1px;counter-reset:number 2}
        div::before {content:counter(number) ". "}
    </style><div>X</div>"#,
    );
    let mut origins = Vec::new();
    for command in frame.commands {
        if let Command::GlyphRun { glyphs, .. } = command {
            origins.extend(glyphs.iter().map(|g| g.x));
        }
    }
    // 每个片段末端上取整到 1/64 像素。10.1 和 20.2 两段的和与一次取整的 30.3 不同。
    assert_eq!(origins.len(), 4);
    assert_eq!(origins[1], 10.109375);
    assert_eq!(origins[3], 30.3125);
}
