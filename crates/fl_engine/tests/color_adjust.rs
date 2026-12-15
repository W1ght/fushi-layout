//! `<meta name="color-scheme">`、`contrast-color()`、全精度 currentColor 与光栅流水线源色，
//! 从排版输出到 fl-display/2 帧逐项验证。无需系统字体或浏览器。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn frame(html: &str) -> Frame {
    let options = RenderOptions {
        case_id: "probe.html".into(),
        viewport_width: 200.,
        viewport_height: 100.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::None,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &options,
        &Axes::default(),
    )
    .unwrap();
    frame
}

fn fills(frame: &Frame) -> Vec<([u8; 4], Option<[f32; 4]>)> {
    frame
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::Box {
                color,
                widths: None,
                source,
                ..
            } => Some((*color, *source)),
            _ => None,
        })
        .collect()
}

const DARK_CANVAS: [u8; 4] = [18, 18, 18, 255];

#[test]
fn meta_color_scheme_sets_the_page_scheme() {
    let dark = frame(
        r#"<!doctype html><html><head><meta name="color-scheme" content="dark"></head><body style="margin:0"><div style="height:10px;background:Canvas"></div><div style="color-scheme:normal;height:10px;background:light-dark(red,lime)"></div><div style="color-scheme:light;height:10px;background:Canvas"></div>"#,
    );
    let colors: Vec<[u8; 4]> = fills(&dark).into_iter().map(|(c, _)| c).collect();
    assert_eq!(colors.first(), Some(&DARK_CANVAS), "{colors:?}");
    assert!(colors.contains(&[0, 255, 0, 255]), "{colors:?}");
    assert!(colors.contains(&[255, 255, 255, 255]), "{colors:?}");

    // light dark：参考端首选浅色；body 里排在后面的 meta 不生效。
    let light = frame(
        r#"<!doctype html><html><head><meta name="color-scheme" content="light dark"></head><body><meta name="color-scheme" content="dark"><div style="height:10px;background:light-dark(red,lime)"></div>"#,
    );
    let colors: Vec<[u8; 4]> = fills(&light).into_iter().map(|(c, _)| c).collect();
    assert!(!colors.contains(&DARK_CANVAS), "{colors:?}");
    assert!(colors.contains(&[255, 0, 0, 255]), "{colors:?}");

    // 无效的 meta 被跳过，取下一个。
    let skipped = frame(
        r#"<!doctype html><html><head><meta name="color-scheme" content="only"><meta name="color-scheme" content="dark only"></head><body>"#,
    );
    assert_eq!(fills(&skipped).first().map(|f| f.0), Some(DARK_CANVAS));
}

#[test]
fn contrast_color_resolves_in_backgrounds_and_text() {
    let f = frame(
        r#"<!doctype html><body style="margin:0"><div style="height:10px;background:contrast-color(#ffd23f)"></div><div style="height:10px;background:contrast-color(#1b3a6b)"></div><div style="color:#111;height:10px;background:contrast-color(currentColor)"></div>"#,
    );
    let colors: Vec<[u8; 4]> = fills(&f).into_iter().map(|(c, _)| c).collect();
    assert_eq!(
        colors,
        vec![[0, 0, 0, 255], [255, 255, 255, 255], [255, 255, 255, 255]]
    );
}

#[test]
fn current_color_uses_the_full_precision_color() {
    // 直接写出颜色与经 currentColor 间接引用，结果必须逐位相同。
    let direct = frame(
        r#"<!doctype html><body style="margin:0"><div style="height:10px;background:color-mix(in oklab, oklch(61.3% 0.137 213.4) 37%, white)"></div><div style="height:10px;background:oklch(from lab(47.7 31.9 -52.6) calc(l + 0.071) c calc(h + 23.5))"></div>"#,
    );
    let via_current = frame(
        r#"<!doctype html><body style="margin:0"><div style="color:oklch(61.3% 0.137 213.4);height:10px;background:color-mix(in oklab, currentColor 37%, white)"></div><div style="color:lab(47.7 31.9 -52.6);height:10px;background:oklch(from currentColor calc(l + 0.071) c calc(h + 23.5))"></div>"#,
    );
    assert_eq!(fills(&direct), fills(&via_current));
    // color 里的 currentColor 取父元素的全精度值，继续向下传递。
    let nested = frame(
        r#"<!doctype html><body style="margin:0;color:oklch(61.3% 0.137 213.4)"><div style="color:color-mix(in oklab, currentColor 37%, white)"><div style="height:10px;background:currentColor"></div></div>"#,
    );
    assert_eq!(fills(&nested)[0], fills(&direct)[0]);
}

#[test]
fn out_of_gamut_translucent_colors_carry_a_raster_pipeline_source() {
    let f = frame(
        r#"<!doctype html><body style="margin:0"><div style="height:10px;background:rgb(77 128 200 / 0.5)"></div><div style="height:10px;background:color(srgb -0.01 0.5 0.3 / 0.5)"></div><div style="height:10px;background:color(srgb 1.2 0.5 0 / 0.5)"></div><style>@font-face{font-family:test;src:url("tests/corpus/assets/ahem.woff")}p{font-family:test}</style><p style="color:color(srgb 0.2 1.1 0.3 / 0.6)">x</p>"#,
    );
    let boxes = fills(&f);
    assert_eq!(boxes[0], ([77, 128, 200, 128], None));
    assert_eq!(boxes[1], ([0, 128, 77, 128], Some([0.0, 0.5, 0.3, 0.5])));
    assert_eq!(boxes[2].1, Some([1.2, 0.5, 0.0, 0.5]));
    let glyph = f.commands.iter().find_map(|c| match c {
        Command::GlyphRun { source, .. } => Some(*source),
        _ => None,
    });
    assert_eq!(glyph, Some(Some([0.2, 1.1, 0.3, 0.6])));
    // 序列化：色域内的命令不输出 source，旧读取方不受影响。
    let json = serde_json::to_string(&f).unwrap();
    assert_eq!(json.matches("\"source\"").count(), 3, "{json}");
}
