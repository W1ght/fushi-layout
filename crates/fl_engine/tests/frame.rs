//! 直接从排版输出验证绘制协议。无需系统字体或浏览器。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame, SCHEMA},
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "probe.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 14.,
        line_height: "1.5".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
    }
}

#[test]
fn axes_are_applied_before_author_css() {
    let axes = Axes {
        writing_mode: "vertical-rl",
        theme: "sepia",
        scale: 1.25,
    };
    let html = r#"<html data-fl-flow="neutral"><style>body{margin:0}div{inline-size:2rem;block-size:1rem;background:var(--fl-accent)}</style><body><div></div>"#;
    let (out, _, frame) =
        render_frame(DomTree::parse(html), Path::new("."), &options(), &axes).unwrap();
    assert_eq!(
        out.layout_dump.meta.variant,
        "w360-h640-dpr2-f14-lh1.5-vrl-sepia-s1.25"
    );
    assert_eq!(frame.schema, SCHEMA);
    assert!(matches!(
        frame.commands.first(),
        Some(Command::Box {
            color: [244, 236, 216, 255],
            ..
        })
    ));
    // Chrome 158：布局保留半像素，背景两端分别在 CSS 像素上对齐。
    let geometry = &out.layout_dump.root.children[1].children[0].rect;
    assert_eq!(
        (geometry.x, geometry.width, geometry.height),
        (342.5, 17.5, 35.)
    );
    assert!(frame.commands.iter().any(|cmd| matches!(
        cmd,Command::Box{color:[122,75,30,255],rect,..}
        if (rect.x,rect.width,rect.height)==(343.,17.,35.)
    )));
    for bad in [
        Axes {
            scale: 0.,
            ..Axes::default()
        },
        Axes {
            theme: "unknown",
            ..Axes::default()
        },
        Axes {
            writing_mode: "invalid",
            ..Axes::default()
        },
    ] {
        assert!(render_frame(DomTree::parse(html), Path::new("."), &options(), &bad).is_err());
    }
}

#[test]
fn frame_font_identity_and_balanced_layers() {
    let html = r#"<style>
        @font-face{font-family:Probe;src:url(assets/ahem.woff)}
        body{font-family:Probe;margin:0}
        section{opacity:.5;border-radius:8px;overflow:hidden;width:96px;height:96px;background:red}
        div{transform:scale(1.5,2);transform-origin:0 0}
        </style><section><div>XXX</div></section>"#;
    let (out, fonts, frame) = render_frame(
        DomTree::parse(html),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus"),
        &options(),
        &Axes::default(),
    )
    .unwrap();
    let encoded = serde_json::to_vec(&frame).unwrap();
    assert_eq!(serde_json::from_slice::<Frame>(&encoded).unwrap(), frame);
    assert_eq!(frame.fonts.len(), 1);
    let key = &frame.fonts[0];
    let font = fonts.get(&key.family).unwrap();
    assert!(key.verify(font));
    let mut bad = key.clone();
    bad.face_index += 1;
    assert!(!bad.verify(font));
    bad = key.clone();
    bad.sha256.clear();
    assert!(!bad.verify(font));
    let mut depth = 0;
    let mut glyphs = 0;
    for cmd in frame.commands {
        match cmd {
            Command::Push { .. } => depth += 1,
            Command::Pop => {
                assert!(depth > 0);
                depth -= 1;
            }
            Command::GlyphRun {
                font,
                glyphs: run,
                linear,
                ..
            } => {
                assert_eq!(depth, 2);
                assert_eq!(font, 0);
                assert_eq!(linear, [1.5, 0., 0., 2.]);
                glyphs += run.len();
            }
            _ => {}
        }
    }
    assert_eq!(depth, 0);
    assert_eq!(glyphs, 3);
    assert!(!out.display_list.items.is_empty());
}

#[test]
fn text_follows_anonymous_block_after_collapsing_margins() {
    let html = r#"<style>@font-face{font-family:Probe;src:url(assets/ahem.woff)}
        body{font-family:Probe;margin:0}p{margin:40px 0}</style><div>X<p>X</p>X</div>"#;
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus"),
        &options(),
        &Axes::default(),
    )
    .unwrap();
    let y: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::GlyphRun { glyphs, .. } => Some(glyphs[0].y),
            _ => None,
        })
        .collect();
    assert_eq!(y.len(), 3);
    assert_eq!(y[1] - y[0], 61.);
    assert_eq!(y[2] - y[1], 61.);
}

#[test]
fn rejects_invalid_matrix_before_injection() {
    let mut opts = options();
    for value in ["0", "-1", "1e6", "10px; color:red", "NaN", "1.2.3"] {
        opts.line_height = value.into();
        assert!(
            fl_engine::pipeline::render("<p>x", Path::new("."), &opts, &Axes::default()).is_err()
        );
    }
}

// 渐变随元素定位、按视口裁剪。覆盖背景简写清空图像及保留独立背景色声明。
#[test]
fn gradient_is_clipped_to_viewport_without_rescaling() {
    let html = r#"<!doctype html><style>body{margin:0}
        div{width:200px;height:20px;margin-left:-100px;background:linear-gradient(to right,black,white)}
        .plain{background:green}</style><div></div><div class="plain"></div>"#;
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new("."),
        &options(),
        &Axes::default(),
    )
    .unwrap();
    assert_eq!(frame.images.len(), 1);
    let image = fl_engine::images::Image::from_data_url(&frame.images[0])
        .unwrap()
        .rasterize(200, 40)
        .unwrap();
    let bytes = image.data();
    assert!((126..=130).contains(&bytes[0]));
    assert!(bytes[199 * 4] >= 254);
    assert!(frame.commands.iter().any(|cmd| matches!(
        cmd,
        Command::Box {
            color: [0, 128, 0, 255],
            ..
        }
    )));
}

#[test]
fn large_gradient_tiles_keep_continuous_device_coordinates() {
    let mut opts = options();
    opts.viewport_width = 700.;
    opts.viewport_height = 600.;
    let (_,_,frame)=render_frame(DomTree::parse("<!doctype html><style>body{margin:0}div{height:600px;background-image:linear-gradient(black, white)}</style><div></div>"),Path::new("."),&opts,&Axes::default()).unwrap();
    let mut bottom = 0.;
    let mut last = 0;
    let mut tiles = 0;
    for cmd in frame.commands {
        let Command::Image { rect, resource } = cmd else {
            continue;
        };
        assert_eq!(rect.y, bottom);
        assert_eq!(rect.width, 700.);
        bottom += rect.height;
        let im = fl_engine::images::Image::from_data_url(&frame.images[resource])
            .unwrap()
            .rasterize(1400, (rect.height * 2.) as u32)
            .unwrap();
        let data = im.data();
        assert!(data[0].abs_diff(last) <= 1);
        last = data[data.len() - 4];
        tiles += 1;
    }
    assert!(tiles > 1);
    assert_eq!(bottom, 600.);
    assert!(last >= 254);
}

#[cfg(all(windows, feature = "windows-skia"))]
#[test]
fn isolated_scrolling_is_specific_to_the_native_frame() {
    use fl_engine::pipeline::render_parsed_frame_windows;
    let frame = |overflow: &str, dpr: f64, h: u32| {
        let html=format!("<!doctype html><style>body{{margin:0}} section{{overflow:{overflow};height:20px}} div{{height:{h}px}}</style><section><div></div></section>");
        let mut opts = options();
        opts.device_pixel_ratio = dpr;
        let dom = DomTree::parse_document(&html);
        let (out, _, native) =
            render_parsed_frame_windows(dom, Path::new("."), &opts, &Axes::default()).unwrap();
        let (expected, _, portable) = render_frame(
            DomTree::parse(&html),
            Path::new("."),
            &opts,
            &Axes::default(),
        )
        .unwrap();
        assert_eq!(out.layout_dump, expected.layout_dump);
        let isolated = |f: &Frame| {
            f.commands
                .iter()
                .any(|op| matches!(op,Command::Push{opacity,clip:None, .. } if *opacity==1.))
        };
        assert!(!isolated(&portable));
        isolated(&native)
    };
    assert!(frame("auto", 2., 40));
    assert!(!frame("hidden", 2., 40));
    assert!(!frame("auto", 2., 20));
    assert!(!frame("auto", 1., 40));
}

#[test]
fn positioned_box_paints_after_flow_siblings_even_when_it_comes_first() {
    let html = r#"<!doctype html><style>body{margin:0}div{width:50px;height:50px;background:blue}span{position:absolute;left:0;top:0;width:30px;height:30px;background:red}</style><span></span><div></div>"#;
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new("."),
        &options(),
        &Axes::default(),
    )
    .unwrap();
    let fills = frame
        .commands
        .iter()
        .filter_map(|item| match item {
            Command::Box {
                color,
                widths: None,
                ..
            } => Some(*color),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(fills.ends_with(&[[0, 0, 255, 255], [255, 0, 0, 255]]));
}

#[test]
fn z_index_orders_nested_positioned_items_and_keeps_normal_content() {
    let html = r#"<!doctype html><style>
        body{margin:0} section{position:relative;z-index:0;background:#010101}
        div{width:25px;height:25px}
        .abs{position:absolute;top:0;left:0}
        </style><section>
        <div class=abs style="z-index:2;background:#050505"></div>
        <article><div class=abs style="z-index:-1;background:#020202"></div></article>
        <div style="z-index:4;background:#030303"></div>
        <div class=abs style="background:#040404"></div>
        </section>"#;
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new("."),
        &options(),
        &Axes::default(),
    )
    .unwrap();
    let fills: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|op| match op {
            Command::Box {
                color,
                widths: None,
                ..
            } if color[0] < 10 => Some(color[0]),
            _ => None,
        })
        .collect();
    assert_eq!(fills, [1, 2, 3, 4, 5]);
}

/// frame 端按 Blink `ComputeBleedAvoidance` 给背景盒写 `bleed`，按 cc 单次绘制折叠给 `push` 写 `fold`。
#[test]
fn bleed_avoidance_and_alpha_fold_are_decided_by_the_frame() {
    use fl_engine::frame::BoxBleed;
    let bleed_of = |css: &str| -> Option<BoxBleed> {
        let html = format!(
            "<style>body{{margin:0}}div{{width:20px;height:14px;border-radius:9px;background:red;{css}}}</style><div></div>"
        );
        let (_, _, frame) = render_frame(
            DomTree::parse(&html),
            Path::new("."),
            &options(),
            &Axes::default(),
        )
        .unwrap();
        frame.commands.iter().find_map(|c| match c {
            Command::Box {
                widths: None,
                color: [255, 0, 0, 255],
                bleed,
                ..
            } => Some(*bleed),
            _ => None,
        })?
    };
    assert_eq!(
        bleed_of("border:3px solid #000"),
        Some(BoxBleed::ShrinkBackground {
            widths: [3.; 4],
            fraction: 0.5,
        })
    );
    // 设备宽度不小于 3 的双线：内缩 1/6。
    assert_eq!(
        bleed_of("border:3px double #000"),
        Some(BoxBleed::ShrinkBackground {
            widths: [3.; 4],
            fraction: f64::from(1.0_f32 / 6.),
        })
    );
    // 半透明、hidden、点线的边不遮住背景边缘：图层裁剪，包住其后的边框命令。
    for css in [
        "border:3px solid rgba(0,0,255,.5)",
        "border:3px solid #000;border-right-style:hidden",
        "border:3px dotted #000",
    ] {
        assert!(
            matches!(bleed_of(css), Some(BoxBleed::ClipLayer { commands }) if commands > 0),
            "{css}"
        );
    }
    // 没有边框或没有圆角时不做渗色规避。
    assert_eq!(bleed_of(""), None);
    assert_eq!(bleed_of("border:3px solid #000;border-radius:0"), None);

    let html = "<style>body{margin:0}div{width:20px;height:14px;background:blue;opacity:.3}</style><div></div>";
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new("."),
        &options(),
        &Axes::default(),
    )
    .unwrap();
    assert!(frame.commands.iter().any(|c| matches!(
        c,
        Command::Push {
            opacity,
            fold: true,
            ..
        } if (*opacity - 0.3).abs() < 1e-6
    )));
    // 加法字段取缺省值时不写出。
    let json = serde_json::to_string(&frame).unwrap();
    assert!(!json.contains("\"bleed\"") && !json.contains("\"transformed\""));
}
