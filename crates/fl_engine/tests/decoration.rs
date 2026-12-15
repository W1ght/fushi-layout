//! 文字装饰的级联与绘制测试。使用随仓库提供的 Ahem，避免依赖系统字形。
use fl_engine::{display_list::DisplayItem, render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

#[derive(Debug)]
struct Mark {
    x: f64,
    y: f64,
    width: f64,
    thickness: f64,
    color: [u8; 4],
}

fn marks(css: &str, text: &str) -> Vec<Mark> {
    let html = format!(
        r#"<!doctype html><style>
        @font-face {{font-family:test;src:url("tests/corpus/assets/ahem.woff")}}
        body {{margin:0;font-family:test;font-size:20px;line-height:1;color:#123456;text-decoration-skip-ink:none}}
        {css}</style><body>{text}</body>"#
    );
    let opts = RenderOptions {
        case_id: "inline-decoration".into(),
        viewport_width: 640.,
        viewport_height: 360.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let output = render_html(&html, Path::new(env!("CARGO_MANIFEST_DIR")), &opts).unwrap();
    let mut baseline = None;
    let mut marks = Vec::new();
    for item in output.display_list.items {
        match item {
            DisplayItem::TextDecoration {
                x,
                y,
                width,
                thickness,
                color,
                ..
            } => marks.push(Mark {
                x,
                y,
                width,
                thickness,
                color,
            }),
            DisplayItem::GlyphRun { baseline_y, .. } => {
                baseline.get_or_insert(baseline_y);
            }
            _ => {}
        }
    }
    for mark in &mut marks {
        mark.y -= baseline.unwrap();
    }
    marks
}

#[test]
fn shorthand_is_atomic_and_longhands_keep_orthogonal_values() {
    let css = r#"body { text-decoration: 3px underline rgb(10, 20, 30);
        text-decoration: overline dotted dotted; text-decoration: overline red blue;
        text-decoration-thickness: -1px; text-underline-offset: 15%; }"#;
    let lines = marks(css, "XXXX");
    assert_eq!(lines.len(), 1);
    let m = &lines[0];
    assert_eq!(m.color, [10, 20, 30, 255]);
    assert_eq!((m.x, m.width, m.y, m.thickness), (0., 80., 3., 3.));
    let lines = marks(
        "body{text-decoration:overline dashed 7px red;text-decoration:underline; color:#abcdef}",
        "XX",
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].color, [171, 205, 239, 255]);
    assert_eq!(lines[0].thickness, 2.);
}

#[test]
fn propagated_decoration_keeps_its_own_color_and_position() {
    let lines = marks(
        "body{text-decoration:underline;text-underline-offset:3px}
        span{color:red;text-decoration:none;text-underline-offset:0}",
        "<span>XX</span>",
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].color, [18, 52, 86, 255]);
    assert_eq!(lines[0].y, 3.);
    let lines = marks(
        "body{text-decoration:underline red} span{color:blue;text-decoration:line-through}",
        "<span>XX</span>",
    );
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].color, [255, 0, 0, 255]);
    assert_eq!(lines[1].color, [0, 0, 255, 255]);
    assert!(lines[0].y > 0. && lines[1].y < 0.);
}

#[test]
fn underline_position_and_explicit_lengths() {
    let under = marks(
        "body{text-decoration:underline;text-underline-position:under}",
        "XX",
    );
    let normal = marks("body{text-decoration:underline}", "XX");
    assert!(under[0].y > normal[0].y);
    let offset=marks("body{text-decoration-line:underline;text-underline-offset:calc(0.25em - 2px);text-decoration-color:#aabbcc;text-decoration-thickness:15%}","XX");
    assert_eq!(offset[0].y, 3.);
    assert_eq!(offset[0].thickness, 3.);
    assert_eq!(offset[0].color, [170, 187, 204, 255]);
    // Blink `TextDecorationInfo::ComputeThickness`：HTML 文字的线至少 1px，0px 不会去掉线。
    let thin = marks("body{text-decoration:underline 0px}", "XX");
    assert_eq!(thin.len(), 1);
    assert_eq!(thin[0].thickness, 1.);
}

#[test]
fn patterned_strokes_stay_in_their_text_fragment() {
    let line = |style: &str| {
        marks(
            &format!("body{{text-decoration:underline 2px;text-decoration-style:{style}}}"),
            "XXXXX",
        )
    };
    let double = line("double");
    assert_eq!(double.len(), 2);
    assert!(double[0].y + double[0].thickness < double[1].y);
    let dotted = line("dotted");
    let dashed = line("dashed");
    let wavy = line("wavy");
    assert!(dotted.len() > dashed.len() && dashed.len() > 1);
    assert!(dotted[0].width < dashed[0].width);
    assert!(wavy.iter().any(|m| m.y > wavy[0].y + 1.));
    for pattern in [dotted, dashed, wavy] {
        assert!(pattern
            .iter()
            .all(|m| m.x >= 0. && m.x + m.width <= 100. && m.thickness > 0.));
    }
}

#[test]
fn wide_dashes_use_shorter_segments_relative_to_their_weight() {
    let thin = marks("body{text-decoration:underline dashed 2px}", "XXXXXXXXXX");
    let thick = marks("body{text-decoration:underline dashed 3px}", "XXXXXXXXXX");
    assert_eq!(thin[0].width, 3. * thin[0].thickness);
    assert_eq!(thick[0].width, 2. * thick[0].thickness);
    for line in [thin, thick] {
        let last = line.last().unwrap();
        assert_eq!(last.x + last.width, 200.);
    }
}

#[test]
fn automatic_offset_rounds_half_width_away_from_the_baseline() {
    let under = marks("body{font-size:24px;text-decoration:underline}", "XX");
    let explicit = marks(
        "body{font-size:24px;text-decoration:underline;text-underline-offset:0}",
        "XX",
    );
    assert_eq!(under[0].y, 2.);
    assert_eq!(explicit[0].y, 0.);
}

#[test]
fn patterned_text_uses_inert_vectors_without_changing_legacy_commands() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use fl_engine::{
        dom::DomTree,
        frame::Command,
        pipeline::{render_frame, Axes},
    };
    let html = r#"<!doctype html><style>
    @font-face {font-family:test;src:url("tests/corpus/assets/ahem.woff")}
    body{margin:0;font:20px test;font-size:20px;font-family:test;text-decoration-skip-ink:none;}
    div{text-decoration:underline wavy #c12345}
    span{text-decoration-style:dashed;text-decoration-line:line-through}
    </style><div><span>XXXX</span></div>"#;
    let opts = RenderOptions {
        case_id: "vector-lines".into(),
        viewport_width: 200.,
        viewport_height: 180.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let (legacy, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    assert_eq!(frame.schema, fl_engine::frame::SCHEMA);
    let paths: Vec<_> = frame
        .images
        .iter()
        .map(|resource| {
            let src = resource.strip_prefix("data:image/svg+xml;base64,").unwrap();
            let path = String::from_utf8(STANDARD.decode(src).unwrap()).unwrap();
            assert!(path.contains("<path ") && !path.contains("href") && !path.contains("<script"));
            path
        })
        .collect();
    assert_eq!(paths.len(), 2);
    assert!(paths.iter().any(|s| s.contains('C')));
    let commands: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::Image { .. } => Some('d'),
            Command::GlyphRun { .. } => Some('g'),
            _ => None,
        })
        .collect();
    assert_eq!(commands, ['d', 'g', 'd']);
    assert!(
        legacy
            .display_list
            .items
            .iter()
            .filter(|item| matches!(item, DisplayItem::TextDecoration { .. }))
            .count()
            > 2
    );
}

#[test]
#[ignore = "需要锁定 Noto Serif 字体"]
fn skip_ink_only_excludes_the_portion_of_the_glyph_touching_the_line() {
    let css = r#"@font-face {font-family:serif-test;src:url("../../conformance/fonts/files/NotoSerif.ttf")}
        body{font-family:serif-test;font-size:20px;text-decoration:underline;text-decoration-skip-ink:auto}"#;
    let skipped = marks(css, "apa");
    let full = marks(
        &format!("{css}body{{text-decoration-skip-ink:none}}"),
        "apa",
    );
    assert_eq!(full.len(), 1);
    assert_eq!(skipped.len(), 2);
    let gap = skipped[1].x - skipped[0].x - skipped[0].width;
    // p 的下伸部比字腹窄；若使用整个字形包围盒则缺口大于 10px。
    assert!(gap > 0. && gap < 10.);
    assert_eq!(skipped[1].x + skipped[1].width, full[0].width);
}

#[cfg(all(windows, feature = "windows-skia"))]
#[test]
fn native_waves_are_bounded_repeat_patterns_and_keep_legacy_output() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use fl_engine::{
        dom::DomTree,
        frame::Command,
        pipeline::{render_parsed_frame_windows, Axes},
    };
    let html = r#"<!doctype html><style>
    @font-face {font-family:test;src:url("tests/corpus/assets/ahem.woff")}
    body{margin:0;font-size:20px;font-family:test;text-decoration-skip-ink:none;}
    div{text-decoration:underline wavy #c12345} .second{text-decoration-color:blue}
    </style><div>XXXXXXXX</div><div class="second">XXXX</div>"#;
    let opts = RenderOptions {
        case_id: "vector-pattern".into(),
        viewport_width: 260.,
        viewport_height: 210.,
        device_pixel_ratio: 1.5,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let (legacy, _, frame) = render_parsed_frame_windows(
        DomTree::parse_document(html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    assert_eq!(frame.images.len(), 2);
    let mut paths = Vec::new();
    for resource in &frame.images {
        let svg = String::from_utf8(
            STANDARD
                .decode(resource.strip_prefix("data:image/svg+xml;base64,").unwrap())
                .unwrap(),
        )
        .unwrap();
        assert!(
            svg.contains("<pattern ")
                && svg.contains("url(#ink)")
                && !svg.contains("href")
                && !svg.contains("script")
        );
        paths.push(
            svg.split(" d=\"")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
                .to_owned(),
        );
    }
    assert_eq!(paths[0], paths[1]);
    assert!(
        frame
            .commands
            .iter()
            .filter(|v| matches!(v, Command::Image { .. }))
            .count()
            == 2
    );
    assert!(legacy
        .display_list
        .items
        .iter()
        .any(|m| matches!(m, DisplayItem::TextDecoration { .. })));
}

#[test]
fn fractional_superscript_does_not_shift_the_link_rule_off_grid() {
    use fl_engine::{
        dom::DomTree,
        frame::Command,
        pipeline::{render_frame, Axes},
    };
    let html = r#"<!doctype html><style>@font-face{font-family:test;src:url("tests/corpus/assets/ahem.woff")}
        body{margin:0;font-family:test;font-size:14px} a{text-decoration-color:#843566;text-decoration-skip-ink:none}
        </style><sup>X</sup><a href="/x">link</a>"#;
    let opts = RenderOptions {
        case_id: "link-origin".into(),
        viewport_width: 360.,
        viewport_height: 250.,
        device_pixel_ratio: 3.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let (out, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    let raw = out
        .display_list
        .items
        .iter()
        .find_map(|v| match v {
            DisplayItem::TextDecoration { y, .. } => Some(*y),
            _ => None,
        })
        .unwrap();
    assert_ne!(raw.fract(), 0.);
    let pos = frame
        .commands
        .iter()
        .find_map(|v| match v {
            Command::Box {
                color: [132, 53, 102, 255],
                rect,
                ..
            } => Some(rect.y),
            _ => None,
        })
        .unwrap();
    assert_eq!(pos, raw.round());
}

#[cfg(all(windows, feature = "windows-skia"))]
#[test]
#[ignore = "需要锁定 Noto Serif 字体"]
fn dash_intercepts_clip_ink_without_resetting_the_period() {
    use fl_engine::{
        dom::DomTree,
        frame::Command,
        pipeline::{render_parsed_frame_windows, Axes},
    };
    let html = r#"<!doctype html><style>
        @font-face{font-family:body-test;src:url("../../conformance/fonts/files/NotoSerif.ttf")}
        body{margin:0;font-family:body-test;font-size:32px;text-decoration:underline dashed;text-underline-offset:2px}
        </style>type gypsy"#;
    let opts = RenderOptions {
        case_id: "dash-skip".into(),
        viewport_width: 350.,
        viewport_height: 150.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let (_, _, frame) = render_parsed_frame_windows(
        DomTree::parse_document(html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    let mut clips = Vec::new();
    let mut strokes = Vec::new();
    for command in frame.commands {
        match command {
            Command::Push {
                clip: Some(clip), ..
            } => clips.push(clip.rect),
            Command::Image { rect, resource } => strokes.push((rect, resource)),
            _ => {}
        }
    }
    assert!(strokes.len() > 1);
    assert_eq!(clips.len(), strokes.len());
    assert!(strokes.iter().all(|s| s == &strokes[0]));
    // 仅留下下边缘的裁剪块和普通可见块高度不同，但都从同一个重复图案取色。
    let full = clips.iter().map(|r| r.height).fold(0.0_f64, f64::max);
    assert!(clips.iter().any(|r| r.height < full));
    assert!(clips.iter().all(|r| r.width > 0. && r.height > 0.));
}

#[test]
#[ignore = "需要锁定 Noto Sans JP 字体"]
fn skip_ink_auto_is_per_cluster_not_per_font_or_language() {
    let css = r#"@font-face {font-family:jp;src:url("../../conformance/fonts/files/NotoSansJP.ttf")}
      body{font-family:jp;font-size:20px; text-decoration:underline; text-underline-offset:-3px;}"#;
    let sample = |mode: &str, text: &str| {
        marks(
            &format!("{css}body{{text-decoration-skip-ink:{mode}}}"),
            text,
        )
    };
    let full = sample("none", "東西");
    let auto = sample("auto", "東西");
    assert_eq!(full.len(), 1);
    assert_eq!(auto.len(), 1);
    assert_eq!(full[0].width, auto[0].width);
    let width = |m: &[Mark]| m.iter().map(|v| v.width).sum::<f64>();
    assert!(width(&sample("all", "東西")) < width(&auto));
    let mixed = sample("auto", "東p西");
    assert!(width(&mixed) < width(&sample("none", "東p西")));
    // p 的墨迹避让区可以延伸到相邻字身。自动模式只保留这一个缺口，
    // 强制 all 会另行扣除两侧汉字轮廓所占的笔画带。
    assert!(width(&mixed) > width(&sample("all", "東p西")));
}

#[test]
fn block_ancestors_propagate_but_atomic_inlines_stop_the_rule() {
    // 块级祖先的装饰进入流内块后代（Blink 的行盒根装饰盒）。
    let lines = marks(
        "div{text-decoration:underline red} p{margin:0}",
        "<div><p>XX</p></div>",
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].color, [255, 0, 0, 255]);
    // inline-block 截断传播，它之后的普通文字仍有线。
    let lines = marks(
        "",
        r#"<u>XX<span style="display:inline-block">XX</span>XX</u>"#,
    );
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|m| m.width == 40.));
}

#[test]
fn outer_decorations_paint_before_inner_ones() {
    let lines = marks(
        "body{text-decoration:underline red} span{text-decoration:underline blue}",
        "<span>XX</span>",
    );
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].color, [255, 0, 0, 255]);
    assert_eq!(lines[1].color, [0, 0, 255, 255]);
}

#[test]
fn rounded_lengths_and_auto_gap_follow_blink() {
    // 长度粗细四舍五入；auto 偏移的间隙为 max(1, ceil(t/2))。
    let lines = marks("body{text-decoration:underline 2.6px}", "XX");
    assert_eq!(lines[0].thickness, 3.);
    assert_eq!(lines[0].y, 2.);
    // 双线的第二条相距粗细加 1px。
    let lines = marks("body{text-decoration:underline double 2px}", "XX");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1].y - lines[0].y, 3.);
}

#[test]
fn text_stroke_follows_its_glyph_run() {
    use fl_engine::{
        dom::DomTree,
        frame::Command,
        pipeline::{render_frame, Axes},
    };
    let html = r#"<!doctype html><style>
    @font-face {font-family:test;src:url("tests/corpus/assets/ahem.woff")}
    body{margin:0;font-size:20px;font-family:test}
    span{-webkit-text-stroke:2px blue}
    </style><span>XX</span> YY"#;
    let opts = RenderOptions {
        case_id: "text-stroke".into(),
        viewport_width: 200.,
        viewport_height: 100.,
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
    let (_, _, frame) = render_frame(
        DomTree::parse(html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    let strokes: Vec<_> = frame
        .commands
        .iter()
        .enumerate()
        .filter_map(|(i, cmd)| match cmd {
            Command::GlyphStroke { width, color, .. } => Some((i, *width, *color)),
            _ => None,
        })
        .collect();
    assert_eq!(strokes.len(), 1);
    let (index, width, color) = strokes[0];
    assert_eq!((width, color), (2., [0, 0, 255, 255]));
    assert!(matches!(
        frame.commands[index - 1],
        Command::GlyphRun { .. }
    ));
}

#[test]
fn vertical_text_gets_vertical_rules() {
    let html = r#"<!doctype html><style>
        @font-face {font-family:test;src:url("tests/corpus/assets/ahem.woff")}
        body{margin:0;font-family:test;font-size:20px;writing-mode:vertical-rl;text-decoration-skip-ink:none}
        </style><body><u>XXXX</u></body>"#;
    let opts = RenderOptions {
        case_id: "vertical-decoration".into(),
        viewport_width: 200.,
        viewport_height: 200.,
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
    let output = render_html(html, Path::new(env!("CARGO_MANIFEST_DIR")), &opts).unwrap();
    let rules: Vec<_> = output
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::TextDecoration {
                width, thickness, ..
            } => Some((*width, *thickness)),
            _ => None,
        })
        .collect();
    assert_eq!(rules.len(), 1);
    // 竖排的线沿 y 延伸：宽为线粗，高为文字长度。
    assert_eq!(rules[0], (2., 80.));
}

#[test]
fn thick_dotted_line_exactly_two_dots_long_is_a_round_capped_stroke() {
    // 片段长 8px、笔宽 4px：Blink `SelectBestDashGap` 的间隔为无穷，Skia 拒绝虚线效果，
    // 画成整段的圆头实线（CfT 158 实测横排、竖排都是 8×4 的胶囊形），不是单个圆点。
    let css = "body{font-size:8px} span{text-decoration:underline dotted 4px}";
    let horizontal = marks(css, "<span>X</span>");
    assert_eq!(horizontal.len(), 1, "{horizontal:?}");
    assert_eq!((horizontal[0].width, horizontal[0].thickness), (8., 4.));
    let vertical = marks(
        &format!("{css} body{{writing-mode:vertical-rl}}"),
        "<span>X</span>",
    );
    assert_eq!(vertical.len(), 1, "{vertical:?}");
    assert_eq!((vertical[0].width, vertical[0].thickness), (4., 8.));
}
