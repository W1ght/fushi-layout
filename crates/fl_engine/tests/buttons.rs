//! 主题控件与普通 CSS 按钮的绘制和布局应分开处理。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn render(theme: &str, css: &str, body: &str) -> Frame {
    let html = format!(
        r#"<!doctype html><style>
         @font-face{{font-family:A;src:url('tests/corpus/assets/ahem.woff')}}
         body{{margin:0;color:#103050}}button{{display:block;width:100px;height:30px;font-family:A}}
         {css}</style><body>{body}"#
    );
    let options = RenderOptions {
        case_id: "buttons.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        font_size_px: 16.,
        device_pixel_ratio: 2.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let (out, _, frame) = render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &options,
        &Axes {
            theme,
            ..Default::default()
        },
    )
    .unwrap();
    for node in &out.layout_dump.root.children[1].children {
        if node.tag == "button" {
            assert_eq!((node.rect.width, node.rect.height), (100., 30.));
        }
    }
    frame
}

fn ink(frame: &Frame) -> Vec<[u8; 4]> {
    frame
        .commands
        .iter()
        .filter_map(|item| match item {
            Command::GlyphRun { color, .. } => Some(*color),
            _ => None,
        })
        .collect()
}

fn box_count(frame: &Frame, color: [u8; 4], width: Option<f64>) -> usize {
    frame.commands.iter().filter(|item|matches!(item,Command::Box{widths,color:c,..} if *widths==width.map(|v|[v;4]) && *c==color)).count()
}

#[test]
fn ua_theme_and_author_styling_do_not_change_the_border_box() {
    for (theme, fg, fill, edge, css_fill) in [
        ("light", 0, 239, 118, 240),
        ("dark", 255, 107, 107, 107),
        ("sepia", 0, 239, 118, 240),
    ] {
        let frame = render(
            theme,
            ".flat{border:none}.custom{border:2px solid}.tint{color:#ff00ff}",
            r#"<button>X</button><button class="flat">X</button><button class="custom">X</button><button class="tint">X</button>"#,
        );
        let gray = |n| [n, n, n, 255];
        assert_eq!(
            ink(&frame),
            [gray(fg), gray(fg), gray(fg), [255, 0, 255, 255]]
        );
        assert_eq!(box_count(&frame, gray(edge), Some(1.)), 2);
        assert_eq!(box_count(&frame, gray(fg), Some(2.)), 1);
        assert_eq!(
            box_count(&frame, gray(fill), None),
            if theme == "dark" { 4 } else { 2 }
        );
        assert_eq!(
            box_count(&frame, gray(css_fill), None),
            if theme == "dark" { 4 } else { 2 }
        );
    }
}

#[test]
fn inherited_color_scheme_and_disabled_state() {
    let frame = render(
        "light",
        "fieldset{color-scheme:dark} button:disabled{border:none} button:enabled{color:blue}",
        r#"<fieldset disabled><legend><button>X</button></legend><button>X</button><button style="color-scheme:light">X</button></fieldset>"#,
    );
    assert_eq!(
        ink(&frame),
        [[0, 0, 255, 255], [255, 255, 255, 77], [16, 16, 16, 77]]
    );
}

#[test]
fn autofocus_skips_disabled_and_author_rules_override() {
    let frame = render(
        "dark",
        "button:focus{color:#ff0000}",
        r#"<button disabled autofocus>X</button><button autofocus>X</button><button autofocus>X</button>"#,
    );
    assert_eq!(
        ink(&frame),
        [[255, 255, 255, 77], [255, 0, 0, 255], [255, 255, 255, 255]]
    );
    assert_eq!(box_count(&frame, [238, 238, 238, 255], Some(2.)), 1);
    let flat = render(
        "light",
        "button{outline:none;background:#01aadd;border:3px solid green;color:inherit}",
        "<button autofocus>X</button>",
    );
    assert_eq!(ink(&flat), [[16, 48, 80, 255]]);
    assert_eq!(box_count(&flat, [1, 170, 221, 255], None), 1);
    assert_eq!(box_count(&flat, [0, 128, 0, 255], Some(3.)), 1);
    assert_eq!(box_count(&flat, [16, 16, 16, 255], Some(2.)), 0);
}

#[test]
fn authored_outset_resets_default_border_color() {
    let frame = render("dark", "button{border:2px outset}", "<button>X</button>");
    assert!(box_count(&frame, [238, 238, 238, 255], None) >= 2);
    assert!(box_count(&frame, [154, 154, 154, 255], None) >= 2);
}
