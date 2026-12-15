//! CSS Lists 3。列表符号位置由首行基线、标记字体和书写方向决定，不把宿主生成的标签导出到 L1。
//! https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/layout/list/list_marker.cc
//! https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/paint/text_fragment_painter.cc
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::{
    ceil_layout_unit, floor_layout_unit, pick_font_for_cluster, shape_run, ComputedStyle,
    Direction, Display, DisplayItem, LayoutContext, LineHeight, ListStylePosition, ListStyleType,
    LoadedFont, NodeId, PaintRuns, PositionedGlyph, Rect, Scene, ShapeOptions, VExtent,
    WritingMode, IDENTITY,
};
use crate::text::ShapedRun;

/// 标记文字按字体分段整形的结果。`runs` 按视觉次序（从左到右）排列。
struct MarkerRuns {
    runs: Vec<ShapedRun>,
    total_advance: f64,
}

fn disclosure_size(style: &ComputedStyle) -> f64 {
    floor_layout_unit(style.font_size * 0.66)
}
fn bullet_size(ascent: f64) -> f64 {
    ((ascent * 2. / 3.).floor() + 1.).div_euclid(2.)
}
/// Blink `kCMarkerPaddingPx`：图片标记与内容之间的间距。
const MARKER_PADDING: f64 = 7.;

impl LayoutContext<'_> {
    /// 标记文字的字体分段：与正文一样逐个字素簇沿 `font-family` 回退栈取字体
    /// （Blink 对 ::marker 的文字走普通的 `FontFallbackIterator`），相邻同字体的簇合并。
    /// 例如「甲甲. 」里的汉字取日文字体，后缀的句点与空格仍取首个拉丁字体。
    fn marker_segments(
        &self,
        style: &ComputedStyle,
        text: &str,
    ) -> Vec<(Range<usize>, &LoadedFont)> {
        let mut out: Vec<(Range<usize>, &LoadedFont)> = Vec::new();
        for (start, cluster) in text.grapheme_indices(true) {
            let Some(font) = pick_font_for_cluster(self.fonts, &style.font_family, cluster) else {
                continue;
            };
            let end = start + cluster.len();
            match out.last_mut() {
                Some((range, f)) if std::ptr::eq(*f, font) && range.end == start => range.end = end,
                _ => out.push((start..end, font)),
            }
        }
        out
    }

    fn marker_shape(&self, id: NodeId, style: &ComputedStyle, text: &str) -> Option<MarkerRuns> {
        let lang = self.dom.effective_lang(id);
        let rtl = style.direction == Direction::Rtl;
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
        let mut runs: Vec<ShapedRun> = self
            .marker_segments(style, text)
            .into_iter()
            .map(|(range, font)| {
                shape_run(
                    &text[range.clone()],
                    font,
                    ShapeOptions {
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        rtl,
                        vertical: false,
                        lang: lang.as_deref(),
                        letter_spacing: style.letter_spacing,
                        word_spacing: style.word_spacing,
                        han_kerning: false,
                        prev_char: text[..range.start].chars().next_back(),
                        next_char: text[range.end..].chars().next(),
                        extra_features: &[],
                        font: crate::font_features::FontContext::new(style, self.fonts),
                    },
                )
            })
            .collect();
        if runs.is_empty() {
            return None;
        }
        // 从右到左整形时每段的字形已是视觉次序，段与段之间也要倒过来。
        if rtl {
            runs.reverse();
        }
        let total_advance = runs.iter().map(|r| r.total_advance).sum();
        Some(MarkerRuns {
            runs,
            total_advance,
        })
    }

    /// 各段字形的局部变换：合成斜体（::marker 的 font-style）与正文相同，按所选字体决定。
    fn marker_linears(
        &self,
        style: &ComputedStyle,
        runs: &MarkerRuns,
    ) -> Vec<crate::frame::Linear> {
        runs.runs
            .iter()
            .map(|run| self.glyph_transform(style, &run.font_family, IDENTITY))
            .collect()
    }

    /// 标记文字（`::marker` 的 content 字符串或计数器表示 + 后缀）。
    fn marker_text(style: &ComputedStyle) -> Option<String> {
        let (marker, text) = style.marker_content();
        if let Some(value) = text {
            return Some(value.to_owned());
        }
        let (body, suffix) = style.marker_counter.as_ref()?;
        // Blink `ListMarker::MarkerText`：prefix + 表示 + suffix；从右到左时 suffix 落在视觉左侧。
        Some(if marker.direction == Direction::Rtl {
            format!("{}{body}", suffix.chars().rev().collect::<String>())
        } else {
            format!("{body}{suffix}")
        })
    }

    fn marker_run(&self, id: NodeId, style: &ComputedStyle) -> Option<MarkerRuns> {
        let (marker, _) = style.marker_content();
        self.marker_shape(id, marker, &Self::marker_text(style)?)
    }

    /// 文字标记的行盒度量。Blink `InlineBoxState::AccumulateUsedFonts`：`line-height: normal`
    /// 时标记文字实际用到的回退字体按各自的正常行距撑开标记所在的行（外置标记是独立的行内
    /// 格式化上下文，同样累积）。图片与 disc / circle / square 等图形标记只用主字体。
    pub(super) fn marker_line_extent(&self, id: NodeId) -> VExtent {
        let style = self.style(id);
        let (marker, _) = style.marker_content();
        let mut ext = self.box_extent(marker);
        if marker.line_height != LineHeight::Normal || self.marker_image(style).is_some() {
            return ext;
        }
        let Some(text) = Self::marker_text(style) else {
            return ext;
        };
        let primary = self.fonts.primary_font(&marker.font_family);
        for (_, font) in self.marker_segments(marker, &text) {
            if !primary.is_some_and(|p| std::ptr::eq(p, font)) {
                ext.unite(Self::used_font_extent(font, marker.font_size));
            }
        }
        ext
    }

    /// 图片标记的地址与尺寸。Blink `LayoutListMarkerImage`：有固有尺寸时取固有尺寸，
    /// 否则按默认对象尺寸（边长为标记字体 ascent 的一半的正方形）求具体尺寸；
    /// 图片无法解码时回退到 `list-style-type`（返回 `None`）。
    fn marker_image(&self, style: &ComputedStyle) -> Option<(String, f64, f64)> {
        let url = style.marker_image()?;
        let (w, h, ratio) = crate::images::data_url_intrinsic(url)?;
        let (marker, _) = style.marker_content();
        let side = self.resolve_font_metrics(marker).ascent / 2.;
        let (w, h) = match (w, h, ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) if r > 0. => (w, w / r),
            (None, Some(h), Some(r)) => (h * r, h),
            (Some(w), None, _) => (w, side),
            (None, Some(h), _) => (side, h),
            // 只有比例：在默认正方形内按 contain 适配。
            (None, None, Some(r)) if r > 0. => {
                if r >= 1. {
                    (side, side / r)
                } else {
                    (side * r, side)
                }
            }
            _ => (side, side),
        };
        Some((url.to_owned(), w, h))
    }
    pub(super) fn inside_marker_width(&self, id: NodeId) -> Option<f64> {
        let style = self.style(id);
        if style.display != Display::ListItem
            || style.list_style_position != ListStylePosition::Inside
        {
            return None;
        }
        if let Some((_, w, _)) = self.marker_image(style) {
            // Blink `InlineMarginsForInside`：图片标记的行尾外边距为 7px。
            return Some(w + MARKER_PADDING);
        }
        let (marker, text) = style.marker_content();
        if text.is_some() || style.marker_counter.is_some() {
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
        if !implicit {
            if let Some((url, w, h)) = self.marker_image(style) {
                // Blink `InlineMarginsForOutside`：外侧图片标记的起始外边距为 -(宽 + 7)；
                // 图片作为原子行内盒，下边缘落在首行基线上；图片不受标记颜色影响。
                let x = if inside {
                    start(w)
                } else if rtl {
                    edge + MARKER_PADDING
                } else {
                    edge - w - MARKER_PADDING
                };
                scene.image(
                    &url,
                    Rect {
                        x,
                        y: baseline - h,
                        width: w,
                        height: h,
                    },
                );
                return;
            }
        }
        let ty = if implicit {
            if self.dom.attr(id, "open").is_some() {
                ListStyleType::DisclosureOpen
            } else {
                ListStyleType::DisclosureClosed
            }
        } else {
            style.list_style_type.clone()
        };
        if marker.font_size <= 0. || marker.color[3] == 0 {
            return;
        }
        if !implicit && (text.is_some() || style.marker_counter.is_some()) {
            if let Some(runs) = self.marker_run(id, style) {
                let x = start(ceil_layout_unit(runs.total_advance));
                let linears = self.marker_linears(marker, &runs);
                paint_runs(id, marker, runs, x, baseline, linears, scene);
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
                    if let Some(runs) = self.marker_shape(id, marker, "Details") {
                        let gap = size + floor_layout_unit(marker.font_size * 0.4);
                        let x = start(ceil_layout_unit(runs.total_advance))
                            + if rtl { -gap } else { gap };
                        let linears = self.marker_linears(marker, &runs);
                        paint_runs(id, marker, runs, x, baseline, linears, scene);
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

/// 按视觉次序逐段绘制标记文字，每段一个字形串（各用自己的字体）。
fn paint_runs(
    id: NodeId,
    style: &ComputedStyle,
    shaped: MarkerRuns,
    mut x: f64,
    baseline: f64,
    // 各段的字形变换（见 `marker_linears`）。
    linears: Vec<crate::frame::Linear>,
    scene: &mut Scene,
) {
    // 与正文一致，先把行基线对齐到 CSS 像素，再应用字形偏移及视口 DPR。
    // 否则半像素行高和折叠外边距会使较高倍率下的序号与首行错开。
    let baseline = (baseline + 0.5).floor();
    let mut runs = PaintRuns::default();
    let mut any = false;
    for (run, linear) in shaped.runs.into_iter().zip(linears) {
        if run.glyphs.is_empty() {
            continue;
        }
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
                // 标记用 `color`，光栅流水线源色同样按全精度 currentColor 求出。
                source: crate::style::paint_color::PaintColor::from_color(style.current_color())
                    .source,
            },
        );
        any = true;
    }
    if !any {
        return;
    }
    // ::marker 继承列表项的 text-shadow。
    scene.text_shadowed(&mut runs, id, &style.used_text_shadows());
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
