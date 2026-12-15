//! CSS Inline 3 §7 首字下沉（`::first-letter { initial-letter: <size> [<sink>] }`）。
//!
//! 对齐 Blink（分支 refs/branch-heads/8127）：
//! - 字号：`StyleResolver::ComputeInitialLetterFont`——目标大写字母高度为
//!   `段落行高 × (size − 1) + 段落大写字母高度`，按首字母字体的大写高度比例换算字号，
//!   实际大写高度仍超出时逐次减 1px；
//! - 盒尺寸：`CalculateInitialLetterBoxInlineSize` / `AdjustInitialLetterInTextPosition`——行内尺寸为
//!   text-indent 加字形墨迹宽度，块尺寸为墨迹高度，字形按墨迹左上角对齐；
//! - 块方向位置：`ComputeInitialLetterBoxBlockOffset`（`InitialLetterBlockPositioning` 已稳定）——
//!   size ≥ sink 时周围文字整体下移 `行高 × (size − sink)`，字母基线落在第 size 行的基线；
//!   size < sink 时文字不动，盒占满 sink 行；
//! - 排除区：`CreateExclusionSpaceForInitialLetterBox`——外边距盒位于首行行首（含段落 text-indent），
//!   登记在本块格式化上下文的排除区（floats.rs 的 `ExclusionSpace`）里，与浮动共用逐行避让
//!   （`break_lines_around_floats` 的逐行区间）；它不参与 `clear`，所在段落的高度也不包含它：
//!   段落比下沉盒短时，后继段落的行同样让开它（CfT 158 实测：单行段落高 15px，
//!   下一段首行从盒右缘起排）。
use super::{line_indent, LayoutContext, NodeId, PositionedGlyph, ShapeOptions};
use crate::display_list::DisplayItem;
use crate::dom::NodeKind;
use crate::fragments::Rect;
use crate::style::{ComputedStyle, Direction, FloatSide};

/// Blink `LayoutUnit(float)`：按 1/64 向零截断。
fn layout_unit(v: f64) -> f64 {
    (v * 64.).trunc() / 64.
}

impl LayoutContext<'_> {
    /// 主字体的大写字母高度（OS/2 sCapHeight；缺失时取 `H` 的字形上沿）。
    fn cap_height(&self, style: &ComputedStyle, size: f32) -> f32 {
        self.fonts
            .primary_font(&style.font_family)
            .and_then(|font| font.rustybuzz_face(style.font_weight))
            .and_then(|face| {
                let units = face
                    .capital_height()
                    .filter(|&h| h > 0)
                    .map(i32::from)
                    .or_else(|| {
                        face.glyph_index('H')
                            .and_then(|g| face.glyph_bounding_box(g))
                            .map(|b| i32::from(b.y_max))
                    })?;
                Some(units as f32 * size / face.units_per_em() as f32)
            })
            .unwrap_or(size * 0.7)
    }

    /// 放置首字下沉盒并登记排除区；不适用时返回 false，由调用方按普通浮动处理。
    ///
    /// `content_x` / `width` 为段落内容区（绝对坐标），`top` 为首行行盒的顶边（绝对坐标）。
    pub(super) fn place_initial_letter(
        &mut self,
        id: NodeId,
        container_id: NodeId,
        content_x: f64,
        width: f64,
        top: f64,
    ) -> bool {
        let style = self.style(id).clone();
        let Some(letter) = style.initial_letter() else {
            return false;
        };
        let text: String = self
            .dom
            .node(id)
            .children
            .iter()
            .filter_map(|&c| match &self.dom.node(c).kind {
                NodeKind::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let Some(text_node) = self
            .dom
            .node(id)
            .children
            .iter()
            .copied()
            .find(|&c| matches!(self.dom.node(c).kind, NodeKind::Text(_)))
        else {
            return false;
        };
        // 段落样式取包含块的首行样式（Blink `EffectiveStyle(kFirstLine)`）。
        let para = {
            let normal = self.style(container_id).clone();
            match normal.first_line_style() {
                Some(line) => normal.with_first_line(line),
                None => normal,
            }
        };
        let line_height = self.resolve_line_height(&para);
        let lh = line_height as f32;
        let desired = lh * (letter.size - 1.) + self.cap_height(&para, para.font_size as f32);
        let cap = self.cap_height(&style, style.font_size as f32);
        let mut size = if cap > 0. {
            desired * style.font_size as f32 / cap
        } else {
            style.font_size as f32
        };
        let size = loop {
            if size <= 1. {
                break style.font_size as f32;
            }
            if self.cap_height(&style, size) <= desired {
                break size;
            }
            size -= 1.;
        };
        let mut glyph_style = style.clone();
        glyph_style.font_size = f64::from(size);
        let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let Some(font) = super::pick_font_for_cluster(self.fonts, &glyph_style.font_family, text)
        else {
            return false;
        };
        let lang = self.dom.effective_lang(id);
        let run = super::shape_run(
            text,
            font,
            ShapeOptions {
                font_size: glyph_style.font_size,
                font_weight: glyph_style.font_weight,
                rtl: glyph_style.direction == Direction::Rtl,
                vertical: false,
                lang: lang.as_deref(),
                letter_spacing: glyph_style.letter_spacing,
                word_spacing: glyph_style.word_spacing,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &[],
                font: crate::font_features::FontContext::new(&glyph_style, self.fonts),
            },
        );
        // 墨迹边界（基线为原点，y 向下为正），按 LayoutUnit 外扩取整。
        let face = font.rustybuzz_face(glyph_style.font_weight);
        let scale = face
            .as_ref()
            .map_or(0., |f| glyph_style.font_size / f64::from(f.units_per_em()));
        let (mut x0, mut x1, mut y0, mut y1) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        let mut pen = 0.;
        let mut pens = Vec::with_capacity(run.glyphs.len());
        for g in &run.glyphs {
            let gx = pen + g.x_offset;
            if let Some(b) = face
                .as_ref()
                .and_then(|f| f.glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(g.glyph_id)))
            {
                x0 = x0.min(gx + f64::from(b.x_min) * scale);
                x1 = x1.max(gx + f64::from(b.x_max) * scale);
                y0 = y0.min(-g.y_offset - f64::from(b.y_max) * scale);
                y1 = y1.max(-g.y_offset - f64::from(b.y_min) * scale);
            }
            pens.push(gx);
            pen += g.x_advance;
        }
        let metrics = self.resolve_font_metrics(&glyph_style);
        if !x0.is_finite() {
            // 没有墨迹（空白字形）：退回字体的前进宽度与 ascent / descent。
            (x0, x1, y0, y1) = (0., pen, -metrics.ascent, metrics.descent);
        }
        // Blink `InitialLetterUtils` 取字形墨迹的外接整数矩形（`gfx::ToEnclosingRect`）：
        // CfT 158 实测 Ahem 47.5px 的「T」盒宽 48、28.75px 的「S」盒宽 29。
        let (x0, x1, y0, y1) = (x0.floor(), x1.ceil(), y0.floor(), y1.ceil());
        let ink_width = x1 - x0;
        let ascent = -y0;
        let indent = line_indent(&style, width, true);
        let content_width = indent + ink_width;
        let content_height = y1 - y0;
        let [mt, mr, mb, ml] = style.margin;
        let pad = style.padding;
        let border = style.border_width;
        let border_width = content_width + pad[1] + pad[3] + border[1] + border[3];
        let border_height = content_height + pad[0] + pad[2] + border[0] + border[2];
        let baseline_in_box = border[0] + pad[0] + ascent;

        // 块方向：size ≥ sink 时周围文字下移；size < sink 时盒占满 sink 行。
        let sink = letter.sink as f32;
        let (adjust, sink_end) = if letter.size < sink {
            (0., Some(line_height * f64::from(sink)))
        } else {
            (
                layout_unit(line_height * f64::from(letter.size - sink)),
                None,
            )
        };
        // 段落字体高度加半行距后的 descent（Blink `CalculateLeadingSpace`）。
        let pm = self.resolve_font_metrics(&para);
        let leading = line_height - (pm.ascent + pm.descent);
        let ascent_leading = layout_unit(leading / 2.);
        let descent = pm.descent + (leading - ascent_leading);
        let offset =
            layout_unit(line_height * f64::from(letter.size)) - baseline_in_box - descent + mt;
        let block_size = match sink_end {
            Some(end) => border_height.max(end - offset),
            None => border_height,
        };
        let margin_box_width = (border_width + ml + mr).max(0.);
        let margin_box_height = (block_size + mt + mb).max(0.);
        let para_indent = line_indent(&para, width, true);
        let rtl = para.direction == Direction::Rtl;
        let local_top = offset - mt;
        let exclusion_top = top + local_top.min(0.);
        let exclusion_bottom = top + local_top + margin_box_height;
        let (side, inline, border_left) = if rtl {
            let end = width - para_indent;
            (
                FloatSide::Right,
                (end - margin_box_width, end),
                end - mr - border_width,
            )
        } else {
            (
                FloatSide::Left,
                (para_indent, para_indent + margin_box_width),
                para_indent + ml,
            )
        };
        self.exclusions.push_initial_letter(
            id,
            side,
            (content_x + inline.0, content_x + inline.1),
            (exclusion_top, exclusion_bottom),
        );
        // 首行起始处已由下沉盒占据（含段落 text-indent），首行不再另加缩进。
        self.lines.initial_letter = Some(adjust);

        // 盒与字形。字形墨迹左上角对齐内容区（加上首字母自身的 text-indent）。
        let box_x = content_x + border_left;
        let box_y = top + offset;
        self.box_rects.insert(
            id,
            Rect {
                x: box_x,
                y: box_y,
                width: border_width,
                height: border_height,
            },
        );
        let content_x = box_x + border[3] + pad[3] + indent;
        let content_y = box_y + border[0] + pad[0];
        let baseline = content_y + ascent;
        let pen_x = content_x - x0;
        let glyphs: Vec<PositionedGlyph> = run
            .glyphs
            .iter()
            .zip(&pens)
            .map(|(g, &gx)| PositionedGlyph {
                glyph_id: g.glyph_id,
                x: pen_x + gx,
                y: baseline - g.y_offset,
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            })
            .collect();
        // 字素簇矩形：横向取各簇前进范围（末簇到墨迹外接矩形的右缘）；纵向按 ::first-letter 的
        // 计算样式（字号不随下沉放大，CfT 158 的 getComputedStyle 仍是段落字号）排在首行里，
        // 再整像素地退回首行的下移量：首行文字顶边（行顶加半行距）减去按半舍入取整的 `adjust`。
        // CfT 158 实测（Ahem 10px，行高 13/15/17/20px，initial-letter 1.25–5）：小数部分保留，
        // 如 15px 行高、2.5 的下移 7.5 → 文字顶边 9.5，首字矩形 y = 9.5 − 7 = 2.5；2.25 → 5.75 − 4。
        let fm = self.resolve_font_metrics(&style);
        let text_height = fm.ascent + fm.descent;
        let snapped_adjust = (adjust - 0.5).ceil();
        let text_top =
            top + layout_unit((line_height - text_height) / 2.).floor() + adjust - snapped_adjust;
        let box_end = content_x + ink_width;
        let dom = self.dom;
        let skipped = match &dom.node(text_node).kind {
            // 拆分出的首字母只有一个文本子节点；开头被跳过的空白不占位置。
            NodeKind::Text(full) => full.len().saturating_sub(text.len()),
            _ => 0,
        };
        if let Some(clusters) = self.text_clusters.get_mut(&text_node) {
            let mut starts: Vec<(usize, f64)> = run
                .glyphs
                .iter()
                .zip(&pens)
                .map(|(g, &gx)| (g.cluster_byte + skipped, pen_x + gx))
                .collect();
            starts.sort_by_key(|a| a.0);
            let edge = |byte: usize| {
                starts
                    .iter()
                    .find(|(b, _)| *b >= byte)
                    .map_or(box_end, |s| s.1)
            };
            for (i, slice) in clusters.slices.iter().enumerate() {
                let start = edge(slice.byte_start);
                let end = edge(slice.byte_start + slice.text.len());
                clusters.rects[i] = vec![Rect {
                    x: start.min(end),
                    y: text_top,
                    width: (end - start).abs(),
                    height: text_height,
                }];
            }
        }
        let color = style.color;
        let linear = self.glyph_transform(&glyph_style, &run.font_family, crate::frame::IDENTITY);
        self.display_items.push_linear(
            text_node,
            linear,
            DisplayItem::GlyphRun {
                font_family: run.font_family.clone(),
                font_size: glyph_style.font_size,
                font_weight: glyph_style.font_weight,
                color,
                baseline_y: baseline,
                glyphs,
                source: crate::style::paint_color::PaintColor::from_color(style.current_color())
                    .source,
            },
        );
        true
    }
}
