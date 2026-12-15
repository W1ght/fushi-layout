//! 其余带影子结构的输入控件，按 Chromium 158 Linux 对齐：
//! - `type=color`（`ColorInputType`）：kSquareButton 外观的宿主里放色块外层
//!   `::-webkit-color-swatch-wrapper` 与色块 `::-webkit-color-swatch`。
//! - `type=file`（`FileInputType`）：影子里是 `type=button` 的上传按钮
//!   `::-webkit-file-upload-button` 与状态文字 span。选择文件的对话框属于平台交互，不建模。
//! - `type=number`（`TextFieldInputType::CreateShadowSubtree`）：装饰容器
//!   `::-webkit-textfield-decoration-container` → 编辑视口 → 内部编辑区，外加上下调节按钮
//!   `::-webkit-inner-spin-button`（`NativeThemeBase::PaintInnerSpinButton`）。
//! - `appearance: none` 的 meter：html.css 的渐变条与渐变值块。
//! - 日期 / 时间输入的日历与时钟图标（`::-webkit-calendar-picker-indicator` 的背景图）。
use super::super::{apply_declaration, ComputedStyle, DomTree, NodeId};
use super::temporal::Type;
use super::{push_element, push_text, text_width, Control, Kind, MeterBand, Styles};
use crate::css_math::LengthContext;
use crate::fonts::FontRegistry;
use crate::fragments::Rect;
use crate::frame::Scene;

/// `NativeThemeBase::GetSize(kInnerSpinButton)` 的宽度（`AdjustInnerSpinButtonStyle` 写入
/// `width` 与 `min-width`）。
pub(super) const SPIN_BUTTON_WIDTH: f64 = 15.;

/// 按 CSS 声明合成影子元素的样式：继承 `parent`，逐条应用声明，再走与元素级联相同的收尾
/// （`ComputedStyle::finish_box_values` / `resolve_box_colors`）。
fn synth(parent: &ComputedStyle, decls: &[(&str, &str)]) -> ComputedStyle {
    let mut s = ComputedStyle::inherit_from(parent);
    let ctx = LengthContext {
        em: s.font_size,
        root_fs: s.font_size,
        viewport_w: 0.,
        viewport_h: 0.,
        percent_base: None,
    };
    for (key, value) in decls {
        apply_declaration(&mut s, parent, key, value, ctx);
    }
    s.finish_box_values(parent);
    s.resolve_box_colors();
    s
}

// ---------------------------------------------------------------------------
// color

/// `ColorInputType::SanitizeValue`：只接受合法简单颜色（`#` 加 6 位十六进制），转为小写；
/// 其余（含缺省）取 `#000000`。
pub(super) fn sanitize_color(raw: Option<&str>) -> String {
    match raw {
        Some(v)
            if v.len() == 7
                && v.starts_with('#')
                && v[1..].bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            v.to_ascii_lowercase()
        }
        _ => "#000000".to_owned(),
    }
}

/// color 输入的影子：色块外层（`display: flex; padding: 4px 2px; box-sizing: border-box;
/// width: 100%; height: 100%`）与色块（`background-color: 值; border: 1px solid #777777;
/// flex: 1; min-width: 0`，配色固定为浅色）。
pub(super) fn color(tree: &mut DomTree, computed: &mut Styles, id: NodeId, host: &ComputedStyle) {
    let value = sanitize_color(tree.attr(id, "value"));
    let wrapper = push_element(tree, id, "::-webkit-color-swatch-wrapper");
    let wrapper_style = synth(
        host,
        &[
            ("display", "flex"),
            ("padding", "4px 2px"),
            ("box-sizing", "border-box"),
            ("width", "100%"),
            ("height", "100%"),
        ],
    );
    let swatch = push_element(tree, wrapper, "::-webkit-color-swatch");
    let swatch_style = synth(
        &wrapper_style,
        &[
            ("display", "block"),
            ("background-color", value.as_str()),
            ("border", "1px solid #777777"),
            ("flex", "1"),
            ("min-width", "0"),
        ],
    );
    computed.insert(wrapper, wrapper_style);
    computed.insert(swatch, swatch_style);
}

// ---------------------------------------------------------------------------
// file

/// 上传按钮文字（`IDS_FORM_FILE_BUTTON_LABEL` / `IDS_FORM_MULTIPLE_FILES_BUTTON_LABEL`，en）。
fn file_button_label(dom: &DomTree, id: NodeId) -> &'static str {
    if dom.attr(id, "multiple").is_some() {
        "Choose Files"
    } else {
        "Choose File"
    }
}

/// 未选文件时的状态文字（`IDS_FORM_FILE_NO_FILE_LABEL`，en）。静态页面没有已选文件。
const NO_FILE_LABEL: &str = "No file chosen";

/// 上传按钮的 UA 声明（html.css 中 `input[type=button]` 一组与 `::-webkit-file-upload-button`
/// 的 `margin: 0; font-size: inherit`）。级联时以 UA 来源注入，作者的 `::file-selector-button` /
/// `::-webkit-file-upload-button` 规则可以覆盖。
pub(in crate::style) fn file_button_declarations(
    dark: bool,
    disabled: bool,
) -> Vec<(&'static str, &'static str)> {
    let (color, background, border) = match (dark, disabled) {
        (false, false) => ("#000000", "#efefef", "#767676"),
        (true, false) => ("#ffffff", "#6b6b6b", "#6b6b6b"),
        (false, true) => (
            "rgba(16, 16, 16, 0.3)",
            "rgba(239, 239, 239, 0.3)",
            "rgba(118, 118, 118, 0.3)",
        ),
        (true, true) => (
            "rgba(255, 255, 255, 0.3)",
            "rgba(19, 1, 1, 0.3)",
            "rgba(195, 195, 195, 0.3)",
        ),
    };
    vec![
        ("display", "inline-block"),
        ("box-sizing", "border-box"),
        ("padding", "1px 6px"),
        ("border-width", "2px"),
        ("border-style", "outset"),
        ("border-color", border),
        ("background-color", background),
        ("color", color),
        ("text-align", "center"),
        ("text-indent", "0"),
        ("letter-spacing", "normal"),
        ("word-spacing", "normal"),
        ("text-transform", "none"),
        ("white-space", "nowrap"),
        ("margin", "0"),
        ("margin-inline-end", "4px"),
    ]
}

/// 级联得到的上传按钮样式（`::file-selector-button`，见 style.rs compute_node）。
fn file_button_style(host: &ComputedStyle) -> Option<&ComputedStyle> {
    host.generated
        .iter()
        .find(|(kind, _, _)| *kind == super::super::Pseudo::FileSelectorButton)
        .map(|(_, _, style)| style)
}

/// file 输入的影子：上传按钮与状态文字。
pub(super) fn file(tree: &mut DomTree, computed: &mut Styles, id: NodeId, host: &ComputedStyle) {
    let label = file_button_label(tree, id);
    let Some(button_style) = file_button_style(host) else {
        return;
    };
    let button = push_element(tree, id, "::-webkit-file-upload-button");
    computed.insert(button, button_style.clone());
    push_text(tree, button, label.to_owned());
    let status = push_element(tree, id, "span");
    computed.insert(status, ComputedStyle::inherit_from(host));
    push_text(tree, status, NO_FILE_LABEL.to_owned());
}

/// `FileUploadControlIntrinsicInlineSize`：取 34 个「0」的宽度与「状态文字 + 按钮 max-content +
/// 4px 间距（`kAfterButtonSpacing`，与按钮的 margin 无关）」的较大者，向上取整。按钮 max-content
/// 按级联后的按钮样式算：标签文字宽加行内向内边距与边框（作者可经 `::file-selector-button` 改写）。
pub(super) fn file_width(
    dom: &DomTree,
    id: NodeId,
    style: &ComputedStyle,
    fonts: &FontRegistry,
) -> f64 {
    let min_default = 34. * text_width(fonts, style, "0") as f32;
    let button = file_button_style(style).map_or(0., |b| {
        crate::text::ceil_layout_unit(text_width(fonts, b, file_button_label(dom, id)))
            + b.padding[1]
            + b.padding[3]
            + b.border_width[1]
            + b.border_width[3]
    });
    let label = text_width(fonts, style, NO_FILE_LABEL) as f32 + (button + 4.) as f32;
    f64::from(min_default.max(label).ceil())
}

// ---------------------------------------------------------------------------
// number

/// `Decimal` 的有效数字位数与小数点后位数（`CalculateRenderSize`）。不是合法浮点数时为 `None`。
fn render_size(raw: &str) -> Option<(u32, u32)> {
    let raw = raw.trim_matches(|c: char| c.is_ascii_whitespace());
    let value: f64 = raw.parse().ok().filter(|v: &f64| v.is_finite())?;
    // HTML「合法浮点数」：可选负号、数字、可选小数部分、可选指数；不允许前导 `+` 与 `.`。
    let body = raw.strip_prefix('-').unwrap_or(raw);
    if !body.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let (mantissa, exp) = match body.find(['e', 'E']) {
        Some(i) => (
            &body[..i],
            body[i + 1..].trim_start_matches('+').parse::<i32>().ok()?,
        ),
        None => (body, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{int}{frac}");
    let coefficient = digits.trim_start_matches('0');
    let coefficient = if coefficient.is_empty() {
        "0"
    } else {
        coefficient
    };
    let size_of_digits = coefficient.len() as i32;
    let exponent = exp - frac.len() as i32;
    let sign = u32::from(value < 0.);
    if exponent >= 0 {
        // Blink 只数系数的位数，不把正指数展开成补零。
        return Some((sign + size_of_digits as u32, 0));
    }
    let before = exponent + size_of_digits;
    if before > 0 {
        Some((sign + before as u32, (size_of_digits - before) as u32))
    } else {
        Some((sign + 1, (-before + size_of_digits) as u32))
    }
}

/// `NumberInputType::GetSizeWithDecoration`：`step` 不是 any 且 min、max 都是有限数时，按三者
/// 位数的最大值给出字数（含小数点），宽度另加调节按钮。
pub(super) fn number_size_with_decoration(dom: &DomTree, id: NodeId) -> Option<u32> {
    let step = dom.attr(id, "step");
    if step.is_some_and(|s| s.eq_ignore_ascii_case("any")) {
        return None;
    }
    let min = render_size(dom.attr(id, "min")?)?;
    let max = render_size(dom.attr(id, "max")?)?;
    let step = step.and_then(render_size).unwrap_or((1, 0));
    let before = min.0.max(max.0).max(step.0);
    let after = min.1.max(max.1).max(step.1);
    Some(before + after + u32::from(after > 0))
}

/// 建立 number 的装饰容器（`display: flex; align-items: center`）、编辑视口
/// （`EditingViewPortElement`：`flex-grow: 1; min-width: 0; min-height: 0`）与调节按钮
/// （`display: inline-block` 被弹性容器块化；`flex: none; align-self: stretch`，宽 15px）。
/// 返回编辑视口，内部编辑区由调用方放进去。
pub(super) fn spin_container(
    tree: &mut DomTree,
    computed: &mut Styles,
    id: NodeId,
    host: &ComputedStyle,
    control: Control,
) -> NodeId {
    let container = push_element(tree, id, "::-webkit-textfield-decoration-container");
    let container_style = synth(host, &[("display", "flex"), ("align-items", "center")]);
    let viewport = push_element(tree, container, "::-internal-editing-view-port");
    let viewport_style = synth(
        &container_style,
        &[
            ("display", "block"),
            ("flex-grow", "1"),
            ("min-width", "0"),
            ("min-height", "0"),
        ],
    );
    let spin = push_element(tree, container, "::-webkit-inner-spin-button");
    let size = "15px";
    let mut spin_style = if host.writing_mode.is_vertical() {
        synth(
            &container_style,
            &[
                ("display", "block"),
                ("flex", "none"),
                ("align-self", "stretch"),
                ("height", size),
                ("min-height", size),
            ],
        )
    } else {
        synth(
            &container_style,
            &[
                ("display", "block"),
                ("flex", "none"),
                ("align-self", "stretch"),
                ("width", size),
                ("min-width", size),
            ],
        )
    };
    // html.css：`opacity: 0`，只有 `input:enabled:read-write:-webkit-any(:focus,:hover)` 时为 1。
    // 静态页面只有自动聚焦能满足该条件。
    spin_style.control = Some(control.shadow(Kind::SpinButton(control.active)));
    computed.insert(container, container_style);
    computed.insert(viewport, viewport_style);
    computed.insert(spin, spin_style);
    viewport
}

/// 用不抗锯齿的填充画多边形（Skia 默认 `PaintFlags` 不开抗锯齿）。几何在设备像素中给出。
fn polygon(
    scene: &mut Scene,
    bounds: Rect,
    points: impl Fn(f64) -> Vec<[f64; 2]> + 'static,
    color: [u8; 4],
) {
    scene.raster_with_mode(move |dpr, _viewport, _mode| {
        let pts = points(dpr);
        let x0 = (bounds.x * dpr).floor();
        let y0 = (bounds.y * dpr).floor();
        let x1 = ((bounds.x + bounds.width) * dpr).ceil();
        let y1 = ((bounds.y + bounds.height) * dpr).ceil();
        if x1 <= x0 || y1 <= y0 || pts.len() < 3 {
            return Ok(None);
        }
        let mut pixmap =
            tiny_skia::Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32).ok_or("控件图形分配失败")?;
        let mut pb = tiny_skia::PathBuilder::new();
        pb.move_to((pts[0][0] - x0) as f32, (pts[0][1] - y0) as f32);
        for p in &pts[1..] {
            pb.line_to((p[0] - x0) as f32, (p[1] - y0) as f32);
        }
        pb.close();
        let Some(path) = pb.finish() else {
            return Ok(None);
        };
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
        paint.anti_alias = false;
        pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            tiny_skia::Transform::identity(),
            None,
        );
        Ok(Some((
            Rect {
                x: x0 / dpr,
                y: y0 / dpr,
                width: (x1 - x0) / dpr,
                height: (y1 - y0) / dpr,
            },
            pixmap,
        )))
    });
}

/// `NativeThemeBase::GetArrowRect`：正方形箭头区，奇数余量放在上 / 左。整数设备像素。
fn arrow_rect(x: i64, y: i64, w: i64, h: i64) -> [f64; 4] {
    let (min, max) = (w.min(h), w.max(h));
    let inset = (max + 3) / 4;
    let side = min.min(max - inset * 2);
    [
        (x + (w - side + 1) / 2) as f64,
        (y + (h - side + 1) / 2) as f64,
        side as f64,
        side as f64,
    ]
}

/// `NativeThemeBase::PathForArrow` 的上 / 下箭头：先按上箭头构造，下箭头绕中心竖直镜像。
fn arrow_path([x, y, w, h]: [f64; 4], down: bool) -> Vec<[f64; 2]> {
    let arrow_height = (h.round() as i64 / 2 + 1) as f64;
    let half = (arrow_height as i64 / 2) as f64;
    let bottom = y + h;
    let start = [x, bottom - half + 1.];
    let pts = vec![
        start,
        [start[0] + w, start[1]],
        [start[0] + w - w / 2., start[1] - arrow_height],
    ];
    if down {
        let cy = y + h / 2.;
        pts.into_iter().map(|[px, py]| [px, 2. * cy - py]).collect()
    } else {
        pts
    }
}

/// `NativeThemeBase::PaintInnerSpinButton` 经 `NativeThemeAura::PaintArrowButton`：上下各占一半
/// （整数除法），底色 kColorWebNativeControlScrollbarArrowBackground，`kNewScrollbarArrowRadius`
/// 开启且不要求圆角时为直角矩形；箭头色 kColorWebNativeControlScrollbarArrow。
pub(super) fn paint_spin(scene: &mut Scene, rect: Rect, dark: bool) {
    let (background, arrow) = if dark {
        ([0x42, 0x42, 0x42, 255], [0xff, 0xff, 0xff, 255])
    } else {
        ([0xf1, 0xf1, 0xf1, 255], [0x50, 0x50, 0x50, 255])
    };
    polygon(
        scene,
        rect,
        move |dpr| {
            // ThemePainter 收到像素对齐后的设备像素矩形。
            let x = (rect.x * dpr).round() as i64;
            let y = (rect.y * dpr).round() as i64;
            let w = ((rect.x + rect.width) * dpr).round() as i64 - x;
            let h = ((rect.y + rect.height) * dpr).round() as i64 - y;
            let half = h / 2;
            let quad = |top: i64| {
                vec![
                    [x as f64, top as f64],
                    [(x + w) as f64, top as f64],
                    [(x + w) as f64, (top + half) as f64],
                    [x as f64, (top + half) as f64],
                ]
            };
            let mut pts = quad(y);
            pts.extend(quad(y + half));
            pts
        },
        background,
    );
    for down in [false, true] {
        polygon(
            scene,
            rect,
            move |dpr| {
                let x = (rect.x * dpr).round() as i64;
                let y = (rect.y * dpr).round() as i64;
                let w = ((rect.x + rect.width) * dpr).round() as i64 - x;
                let h = ((rect.y + rect.height) * dpr).round() as i64 - y;
                let half = h / 2;
                let top = if down { y + half } else { y };
                arrow_path(arrow_rect(x, top, w, half), down)
            },
            arrow,
        );
    }
}

// ---------------------------------------------------------------------------
// meter（appearance: none）

/// `appearance: none` 的 meter 由 html.css 的影子元素绘制：
/// - `::-webkit-meter-bar`：`position: absolute`，放在网格 `1fr [line1] 2fr [line2] 1fr` 的
///   中间行，`block-size: 100%`、`inline-size: 100%`，背景
///   `linear-gradient(to bottom, #ddd, #eee 20%, #ccc 45%, #ccc 55%, #ddd)`，`overflow: hidden`，
///   无边框与圆角（`:-internal-shadow-host-has-non-auto-appearance` 的规则只对 auto 外观生效）。
/// - 值块：`inline-size` 为比例的百分数，`block-size: 100%`，按区段取三种渐变之一。
pub(super) fn plain_meter(
    scene: &mut Scene,
    content: Rect,
    style: &ComputedStyle,
    position: f64,
    region: MeterBand,
) {
    let quarter = crate::text::snap_layout_unit(content.height / 4.);
    let bar = Rect {
        x: content.x,
        y: content.y + quarter,
        width: content.width,
        height: crate::text::snap_layout_unit(content.height / 2.),
    };
    if bar.width <= 0. || bar.height <= 0. {
        return;
    }
    gradient_box(
        scene,
        style,
        bar,
        "linear-gradient(to bottom, #ddd, #eee 20%, #ccc 45%, #ccc 55%, #ddd)",
    );
    let width = crate::text::floor_layout_unit(bar.width * position);
    let x = if style.direction == super::Direction::Rtl {
        bar.x + bar.width - width
    } else {
        bar.x
    };
    let value = Rect { x, width, ..bar };
    let gauge = match region {
        MeterBand::Optimal => {
            "linear-gradient(to bottom, #ad7, #cea 20%, #7a3 45%, #7a3 55%, #ad7)"
        }
        MeterBand::Suboptimal => {
            "linear-gradient(to bottom, #fe7, #ffc 20%, #db3 45%, #db3 55%, #fe7)"
        }
        MeterBand::EvenLessGood => {
            "linear-gradient(to bottom, #f77, #fcc 20%, #d44 45%, #d44 55%, #f77)"
        }
    };
    if value.width > 0. {
        gradient_box(scene, style, value, gauge);
    }
}

/// 用普通 CSS 背景渐变的绘制路径画一个无边框、无圆角的盒。
fn gradient_box(scene: &mut Scene, host: &ComputedStyle, rect: Rect, image: &str) {
    let mut s = ComputedStyle::inherit_from(host);
    let ctx = LengthContext {
        em: s.font_size,
        root_fs: s.font_size,
        viewport_w: 0.,
        viewport_h: 0.,
        percent_base: None,
    };
    super::super::gradient::apply(&mut s, host, "background-image", image, ctx);
    s.border_width = [0.; 4];
    // 不是 `background-attachment: fixed`，视口尺寸不参与定位。
    super::super::gradient::enqueue(scene, &s, rect, [[0.; 2]; 4], false, [0.; 2]);
}

// ---------------------------------------------------------------------------
// 日期 / 时间的图标

/// Chromium `third_party/blink/renderer/core/html/forms/resources/calendar_icon.svg`
/// （及深色方案的 `calendar_icon_white.svg`），`WindowText` 按浅色方案解析为黑色。
const CALENDAR_ICON: (&str, f64, f64) = (
    "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"15\" viewBox=\"0 0 24 24\"><path fill=\"FILL\" d=\"M20 3h-1V1h-2v2H7V1H5v2H4c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zm0 18H4V8h16v13z\"/><path fill=\"none\" d=\"M0 0h24v24H0z\"/></svg>",
    16.,
    15.,
);

/// Chromium `.../forms/resources/time_icon.svg`（及 `time_icon_white.svg`）。
const TIME_ICON: (&str, f64, f64) = (
    "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"14\" height=\"14\" viewBox=\"0 0 24 24\"><path fill=\"FILL\" d=\"M11.99 2C6.47 2 2 6.48 2 12s4.47 10 9.99 10C17.52 22 22 17.52 22 12S17.52 2 11.99 2zM12 20c-4.42 0-8-3.58-8-8s3.58-8 8-8 8 3.58 8 8-3.58 8-8 8z\"/><path d=\"M0 0h24v24H0z\" fill=\"none\"/><path fill=\"FILL\" d=\"M12.5 7H11v6l5.25 3.15.75-1.23-4.5-2.67z\"/></svg>",
    14.,
    14.,
);

/// 图标按 `background-size: contain; background-origin: content-box; background-repeat: no-repeat`
/// 放在内容盒左上角（`background-position` 初始值 0% 0%）。禁用或只读时 `visibility: hidden`。
pub(super) fn paint_picker(
    scene: &mut Scene,
    content: Rect,
    ty: Type,
    control_dark: bool,
    hidden: bool,
) {
    if hidden || content.width <= 0. || content.height <= 0. {
        return;
    }
    let (svg, iw, ih) = if ty == Type::Time {
        TIME_ICON
    } else {
        CALENDAR_ICON
    };
    let fill = if control_dark { "#ffffff" } else { "#000000" };
    let svg = svg.replace("FILL", fill);
    let scale = (content.width / iw).min(content.height / ih);
    let rect = Rect {
        x: content.x,
        y: content.y,
        width: iw * scale,
        height: ih * scale,
    };
    use base64::{engine::general_purpose::STANDARD, Engine};
    let uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg));
    scene.image(&uri, rect);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_values_are_sanitized_to_simple_colors() {
        assert_eq!(sanitize_color(Some("#3A7BC8")), "#3a7bc8");
        assert_eq!(sanitize_color(Some("red")), "#000000");
        assert_eq!(sanitize_color(Some("#abc")), "#000000");
        assert_eq!(sanitize_color(None), "#000000");
    }

    #[test]
    fn number_decoration_counts_digits_of_min_max_and_step() {
        let d = DomTree::parse(
            "<input type=number min=0 max=1000>\
             <input type=number min=-5 max=5 step=0.25>\
             <input type=number min=0 max=10 step=any>\
             <input type=number max=10>",
        );
        let inputs: Vec<NodeId> = d
            .nodes
            .iter()
            .filter(|n| d.tag_name(n.id) == Some("input"))
            .map(|n| n.id)
            .collect();
        assert_eq!(number_size_with_decoration(&d, inputs[0]), Some(4));
        // -5 → 2 位，0.25 → 1 位整数 + 2 位小数，加小数点。
        assert_eq!(number_size_with_decoration(&d, inputs[1]), Some(5));
        assert_eq!(number_size_with_decoration(&d, inputs[2]), None);
        assert_eq!(number_size_with_decoration(&d, inputs[3]), None);
    }

    #[test]
    fn arrow_rect_puts_odd_pixels_top_left() {
        assert_eq!(arrow_rect(0, 0, 15, 7), [4., 0., 7., 7.]);
        // 高 8、边长 7：余 1 个奇数像素放在上方，y = (8 - 7 + 1) / 2 = 1（与 Chromium 公式一致）。
        assert_eq!(arrow_rect(0, 0, 15, 8), [4., 1., 7., 7.]);
    }
}
