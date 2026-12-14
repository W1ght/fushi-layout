//! CSS Lists 3。列表符号位置由首行基线、标记字体和书写方向决定，不把宿主生成的标签导出到 L1。
//! https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/layout/list/list_marker.cc
//! https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/paint/text_fragment_painter.cc
use super::{
    ceil_layout_unit, floor_layout_unit, pick_font_for_cluster, shape_run, ComputedStyle,
    Direction, Display, DisplayItem, LayoutContext, ListStylePosition, ListStyleType, NodeId,
    PaintRuns, PositionedGlyph, Rect, Scene, ShapeOptions, WritingMode, IDENTITY,
};
use crate::text::ShapedRun;

fn disclosure_size(style: &ComputedStyle) -> f64 {
    floor_layout_unit(style.font_size * 0.66)
}
fn bullet_size(ascent: f64) -> f64 {
    ((ascent * 2. / 3.).floor() + 1.).div_euclid(2.)
}

impl LayoutContext<'_> {
    fn marker_shape(&self, id: NodeId, style: &ComputedStyle, text: &str) -> Option<ShapedRun> {
        let lang = self.dom.effective_lang(id);
        // ::marker 可用 text-transform（UA marker.css 设为 none，作者规则可覆盖）。
        let transformed;
        let text = if style.text_transform == crate::style::TextTransform::None {
            text
        } else {
            transformed = crate::case_map::transform_text_node(
                &crate::text::segment_graphemes(text),
                style.text_transform,
                lang.as_deref(),
            )
            .concat();
            transformed.as_str()
        };
        let font = pick_font_for_cluster(self.fonts, &style.font_family, text)?;
        // Blink marker.css：`::marker { font-variant-numeric: tabular-nums }`。本引擎尚不解析
        // font-variant-numeric，标记一律按 UA 默认的等宽数字整形。
        let tabular = [rustybuzz::Feature::new(
            rustybuzz::ttf_parser::Tag::from_bytes(b"tnum"),
            1,
            ..,
        )];
        Some(shape_run(
            text,
            font,
            ShapeOptions {
                font_size: style.font_size,
                font_weight: style.font_weight,
                rtl: style.direction == Direction::Rtl,
                vertical: false,
                lang: lang.as_deref(),
                letter_spacing: style.letter_spacing,
                word_spacing: style.word_spacing,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &tabular,
            },
        ))
    }
    fn marker_run(&self, id: NodeId, style: &ComputedStyle) -> Option<ShapedRun> {
        let (marker, text) = style.marker_content();
        if let Some(value) = text {
            return self.marker_shape(id, marker, value);
        }
        if style.list_style_type == ListStyleType::Decimal {
            let number = style.marker_ordinal;
            let value = if marker.direction == Direction::Rtl {
                format!(" .{number}")
            } else {
                format!("{number}. ")
            };
            return self.marker_shape(id, marker, &value);
        }
        None
    }
    pub(super) fn inside_marker_width(&self, id: NodeId) -> Option<f64> {
        let style = self.style(id);
        if style.display != Display::ListItem
            || style.list_style_position != ListStylePosition::Inside
        {
            return None;
        }
        let (marker, text) = style.marker_content();
        if text.is_some() || style.list_style_type == ListStyleType::Decimal {
            return self
                .marker_run(id, style)
                .map(|r| ceil_layout_unit(r.total_advance))
                .filter(|&w| w > 0.);
        }
        match style.list_style_type {
            ListStyleType::DisclosureClosed | ListStyleType::DisclosureOpen => {
                Some(disclosure_size(marker) + floor_layout_unit(marker.font_size * 0.4))
            }
            ListStyleType::Disc | ListStyleType::Circle | ListStyleType::Square => Some(
                bullet_size(self.resolve_font_metrics(marker).ascent)
                    + 1.
                    + floor_layout_unit(marker.font_size),
            ),
            _ => None,
        }
    }

    pub(super) fn paint_marker(&self, id: NodeId, rect: Rect, scene: &mut Scene) {
        let style = self.style(id);
        let implicit = self.dom.tag_name(id) == Some("details")
            && !self
                .dom
                .node(id)
                .children
                .iter()
                .any(|&c| self.dom.tag_name(c) == Some("summary"));
        if (!implicit && style.display != Display::ListItem)
            || style.writing_mode != WritingMode::HorizontalTb
        {
            return;
        }
        let fm = self.resolve_font_metrics(style);
        let y = rect.y + style.border_width[0] + style.padding[0];
        let (dx, ascent) = self.marker_edges.get(&id).copied().unwrap_or_else(|| {
            (
                0.,
                fm.ascent
                    + ((self.resolve_line_height(style) - fm.line_height_normal) / 2.).floor(),
            )
        });
        let baseline = y + ascent;
        let rtl = style.direction == Direction::Rtl;
        let edge = dx
            + if rtl {
                rect.x + rect.width - style.border_width[1] - style.padding[1]
            } else {
                rect.x + style.border_width[3] + style.padding[3]
            };
        let inside = implicit || style.list_style_position == ListStylePosition::Inside;
        let start = |width: f64| if inside == rtl { edge - width } else { edge };
        let (marker, text) = style.marker_content();
        if marker.font_size <= 0. || marker.color[3] == 0 {
            return;
        }
        let ty = if implicit {
            if self.dom.attr(id, "open").is_some() {
                ListStyleType::DisclosureOpen
            } else {
                ListStyleType::DisclosureClosed
            }
        } else {
            style.list_style_type
        };
        if !implicit && (text.is_some() || ty == ListStyleType::Decimal) {
            if let Some(run) = self.marker_run(id, style) {
                let x = start(ceil_layout_unit(run.total_advance));
                let linear = self.glyph_transform(marker, &run.font_family, IDENTITY);
                paint_run(id, marker, run, x, baseline, linear, scene);
            }
            return;
        }
        match ty {
            ListStyleType::DisclosureClosed | ListStyleType::DisclosureOpen => {
                let size = disclosure_size(marker);
                let x = start(size)
                    + if inside {
                        0.
                    } else if rtl {
                        8.
                    } else {
                        -8.
                    };
                let bounds = Rect {
                    x,
                    // 与同一行文字共享对齐后的 CSS 基线，再向上量取符号尺寸。
                    // 先减尺寸再取整会丢掉三角路径自身的亚像素几何。
                    y: (baseline + 0.5).floor() - size,
                    width: size,
                    height: size,
                };
                triangle(
                    scene,
                    bounds,
                    ty == ListStyleType::DisclosureOpen,
                    rtl,
                    marker.color,
                );
                if implicit {
                    if let Some(run) = self.marker_shape(id, marker, "Details") {
                        let gap = size + floor_layout_unit(marker.font_size * 0.4);
                        let x = start(ceil_layout_unit(run.total_advance))
                            + if rtl { -gap } else { gap };
                        let linear = self.glyph_transform(marker, &run.font_family, IDENTITY);
                        paint_run(id, marker, run, x, baseline, linear, scene);
                    }
                }
            }
            ListStyleType::Disc | ListStyleType::Circle | ListStyleType::Square => {
                let a = self.resolve_font_metrics(marker).ascent;
                let offset = (a * 2. / 3.).floor();
                let w = bullet_size(a);
                let outside_offset = if inside { 0. } else { offset + 7. };
                let x = if rtl {
                    edge + outside_offset - w
                } else {
                    edge - outside_offset
                };
                let y = baseline - a + ((a - offset) * 1.5).floor();
                let mut bounds = Rect {
                    x: x.round(),
                    y: y.round(),
                    width: w,
                    height: w,
                };
                if ty == ListStyleType::Square {
                    scene.box_item(bounds, [[0.; 2]; 4], None, marker.color);
                } else {
                    let stroke = if ty == ListStyleType::Circle {
                        bounds.x -= 0.5;
                        bounds.y -= 0.5;
                        bounds.width += 1.;
                        bounds.height += 1.;
                        Some([1.; 4])
                    } else {
                        None
                    };
                    scene.box_item(bounds, [[bounds.width * 0.5; 2]; 4], stroke, marker.color);
                }
            }
            _ => {}
        }
    }
}

fn paint_run(
    id: NodeId,
    style: &ComputedStyle,
    run: ShapedRun,
    mut x: f64,
    baseline: f64,
    // 合成斜体（::marker 的 font-style）与正文相同，走字形变换。
    linear: crate::frame::Linear,
    scene: &mut Scene,
) {
    if run.glyphs.is_empty() {
        return;
    }
    // 与正文一致，先把行基线对齐到 CSS 像素，再应用字形偏移及视口 DPR。
    // 否则半像素行高和折叠外边距会使较高倍率下的序号与首行错开。
    let baseline = (baseline + 0.5).floor();
    let glyphs = run
        .glyphs
        .iter()
        .map(|g| {
            let glyph = PositionedGlyph {
                glyph_id: g.glyph_id,
                x: x + g.x_offset,
                y: baseline - g.y_offset,
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            };
            x += g.x_advance;
            glyph
        })
        .collect();
    let mut runs = PaintRuns::default();
    runs.push_linear(
        id,
        linear,
        DisplayItem::GlyphRun {
            font_family: run.font_family,
            font_size: style.font_size,
            font_weight: style.font_weight,
            color: style.color,
            baseline_y: baseline,
            glyphs,
        },
    );
    scene.text(&mut runs, id);
}

/// 用受控内嵌矢量资源承载三角形，避免透明位图预合成使边缘再次量化。
/// 图元坐标与方向由排版端给出，不包含页面提供的 URL、脚本或 XML 文本。
fn triangle(scene: &mut Scene, rect: Rect, open: bool, rtl: bool, [r, g, b, a]: [u8; 4]) {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let path = if open {
        "M0 0.07 L0.5 0.93 L1 0.07 Z"
    } else if rtl {
        "M1 0 L0.14 0.5 L1 1 Z"
    } else {
        "M0 0 L0.86 0.5 L0 1 Z"
    };
    // 标记不应沿三角形本身的外框再裁剪一次。保留透明边距，使 SVG 视口
    // 裁剪与路径的抗锯齿像素互不重叠，图元仍占据原来的排版位置。
    let rect = Rect {
        x: rect.x - rect.width / 2.,
        y: rect.y - rect.height / 2.,
        width: rect.width * 2.,
        height: rect.height * 2.,
    };
    let alpha = f64::from(a) / 255.;
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2" viewBox="-0.5 -0.5 2 2" preserveAspectRatio="none"><path d="{path}" fill="#{r:02x}{g:02x}{b:02x}" fill-opacity="{alpha}"/></svg>"##
    );
    scene.image(
        &format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg)),
        rect,
    );
}
