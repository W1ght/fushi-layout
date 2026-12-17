//! 中日文间距属性在行内布局里的接线（`layout.rs` 的子模块）：
//!
//! - `text-spacing-trim` 行首挤压：段首（`trim-start`）与折行行首（`space-first` /
//!   `trim-start`）的开标点加 `halt` / `vhal`（Blink `HanKerning` 的 `apply_start`，
//!   见 `inline_node.cc` 与 `shaping_line_breaker.cc::FirstSafeOffset`）；
//! - `text-autospace`：表意文字与西文字母 / 数字之间加 1/8 个表意字宽
//!   （Blink `TextAutoSpace` + `ShapeResult::ApplyTextAutoSpacing`）。行末的间距随行切断自然
//!   消失（Blink `UnapplyAutoSpacing`），因为每行只拿行内的后续字符作上下文；
//! - `text-justify`：按 `JustificationContext` 求每个字素簇前后的扩展机会。
//!
//! 字符分类本身在 [`crate::text::cjk_spacing`]。

use rustybuzz::ttf_parser::Tag;
use rustybuzz::Feature;

use super::{InlineItem, InlinePayload, LayoutContext, StyledFontSubrun};
use crate::dom::NodeId;
use crate::style::{ComputedStyle, Display, TextAutospace, TextJustify};
use crate::text::cjk_spacing::{
    self, maybe_han_kerning_open, should_trim_start_of_paragraph,
    should_trim_start_of_wrapped_line, JustificationContext, JustifySlot,
};
use crate::text::{shape_run, ShapeOptions, ShapedRun};

/// 行首开标点挤压使用的 OpenType 特性：直立竖排为 `vhal`，其余为 `halt`。
pub(super) fn line_start_trim_feature(text: &str, axis_vertical: bool) -> Option<Feature> {
    let ch = text.chars().next()?;
    if !maybe_han_kerning_open(ch) {
        return None;
    }
    let tag = if axis_vertical {
        Tag::from_bytes(b"vhal")
    } else {
        Tag::from_bytes(b"halt")
    };
    Some(Feature::new(tag, 1, 0..ch.len_utf8()))
}

impl LayoutContext<'_> {
    /// 一行（列）从 `items[line_start]` 开始时，行首开标点是否按 `text-spacing-trim` 挤压。
    ///
    /// Blink 区分两种行首：段首（块内第一段文字或强制换行之后，`inline_node.cc` 的
    /// `is_next_start_of_paragraph`）只认 `trim-start`；自动折行的行首
    /// （`ShapingLineBreaker::IsStartOfWrappedLine`）认 `space-first` 与 `trim-start`。
    /// 取值看行首字符所属元素的样式。行首被丢弃的可折叠空白不算前文。
    pub(super) fn line_start_trim(&self, items: &[InlineItem], line_start: usize) -> bool {
        let Some(first) = items.get(line_start) else {
            return false;
        };
        if !first.is_plain_text() {
            return false;
        }
        let Some(ch) = first.shaped_text.chars().next() else {
            return false;
        };
        if !maybe_han_kerning_open(ch) {
            return false;
        }
        let value = self.style(first.owner_elem).text_spacing_trim;
        let mut k = line_start;
        while k > 0 && items[k - 1].is_space() {
            k -= 1;
        }
        let paragraph_start = k == 0 || items[k - 1].is_forced_break();
        if paragraph_start {
            should_trim_start_of_paragraph(value)
        } else {
            should_trim_start_of_wrapped_line(value)
        }
    }

    /// Blink `TextAutoSpace` 判定中文用的语言：取行内格式化上下文根（最近的非行内祖先）的
    /// `lang`，与 Blink 用 `InlineNode::Style()` 的区域设置一致。
    fn autospace_lang(&self, owner: NodeId) -> Option<String> {
        let mut cur = owner;
        loop {
            let inline = self.styles.get(&cur).is_none_or(|s| {
                matches!(
                    s.display,
                    Display::Inline | Display::Ruby | Display::RubyText | Display::Contents
                )
            });
            if !inline {
                break;
            }
            match self.dom.node(cur).parent {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        self.dom.effective_lang(cur)
    }

    /// Blink `SimpleFontData::TextAutoSpaceInlineSize`：主字体里 U+6C34「水」的前进宽度的 1/8，
    /// 字体没有该字时取字号的 1/8。
    fn autospace_inline_size(&self, style: &ComputedStyle) -> f64 {
        let ideographic = self
            .fonts
            .primary_font(&style.font_family)
            .filter(|font| font.has_glyph('\u{6C34}'))
            .map(|font| {
                shape_run(
                    "\u{6C34}",
                    font,
                    ShapeOptions {
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        rtl: false,
                        vertical: false,
                        lang: None,
                        letter_spacing: 0.0,
                        word_spacing: 0.0,
                        han_kerning: false,
                        prev_char: None,
                        next_char: None,
                        extra_features: &[],
                        // 字体度量探测（Blink `SimpleFontData`）不带元素的字体特性。
                        font: crate::font_features::FontContext::normal(),
                    },
                )
                .total_advance
            });
        ideographic.unwrap_or(style.font_size) / 8.0
    }

    /// Blink 的 SpacingApplier 在有间距机会时才推进当前文本项。
    /// 如果上个机会仍停在更早的文本项，这次跨过整个左项才找到边界，
    /// 空隙属于右项的开头。禁用间距的文本项也会推进游标，但其内部会跳过。
    fn space_at_start(&self, items: &[InlineItem], at: usize, chinese: bool) -> bool {
        if at == 0 || at >= items.len() {
            return false;
        }
        let left = &items[at - 1];
        let right = &items[at];
        if !left.is_plain_text()
            || !right.is_plain_text()
            || left.paint_owner() == right.paint_owner()
            || self.style(left.owner_elem).text_autospace != TextAutospace::Normal
            || self.style(right.owner_elem).text_autospace != TextAutospace::Normal
            || !cjk_spacing::autospace_boundary(&left.shaped_text, &right.shaped_text, chinese)
        {
            return false;
        }
        for pair in items[..at].windows(2).rev() {
            let (a, b) = (&pair[0], &pair[1]);
            if !a.is_plain_text() || !b.is_plain_text() {
                break;
            }
            if !cjk_spacing::autospace_boundary(&a.shaped_text, &b.shaped_text, chinese) {
                continue;
            }
            if self.style(a.owner_elem).text_autospace != TextAutospace::Normal {
                continue;
            }
            return b.paint_owner() != left.paint_owner();
        }
        false
    }

    /// 对一个样式 / 字体子段的整形结果加上 `text-autospace` 间距。
    ///
    /// `end` 是子段之后的第一项在 `items` 里的下标：只有该项是同样启用 `text-autospace` 的文本时，
    /// 子段末尾与它之间的边界才加间距（Blink `SpacingApplier` 两侧都未禁用才插入）。
    /// `axis_vertical` 表示字形沿竖排轴整形（直立字形）。
    pub(super) fn apply_text_autospace(
        &self,
        shaped: &mut ShapedRun,
        sub: &StyledFontSubrun,
        items: &[InlineItem],
        end: usize,
        axis_vertical: bool,
        rtl: bool,
    ) {
        let style = self.style(sub.owner_elem);
        if style.text_autospace != TextAutospace::Normal {
            return;
        }
        let next = items
            .get(end)
            .filter(|it| {
                it.is_plain_text()
                    && self.style(it.owner_elem).text_autospace == TextAutospace::Normal
            })
            .and_then(|it| it.shaped_text.chars().next());
        let lang = self.autospace_lang(sub.owner_elem);
        let is_chinese = cjk_spacing::is_macrolanguage_chinese(lang.as_deref());
        let mut offsets = cjk_spacing::autospace_offsets(&sub.text, next, is_chinese);
        let mut leading = Vec::new();
        if !rtl {
            if self.space_at_start(items, sub.item_indices[0], is_chinese) {
                leading.push(0);
            }
            offsets.retain(|&offset| {
                let index = sub.local_ranges.partition_point(|&(_, hi)| hi <= offset);
                let at = sub.item_indices.get(index).copied().unwrap_or(end);
                if !self.space_at_start(items, at, is_chinese) {
                    return true;
                }
                if offset < sub.text.len() {
                    leading.push(offset);
                }
                false
            });
        }
        if offsets.is_empty() && leading.is_empty() {
            return;
        }
        let spacing = self.autospace_inline_size(style);
        for offset in leading {
            cjk_spacing::leading_autospace(shaped, offset, spacing, axis_vertical);
        }
        cjk_spacing::apply_autospace(shaped, &offsets, spacing, axis_vertical, rtl);
    }

    /// 一行（列）的两端对齐扩展机会，按逻辑顺序（Blink `SetupJustificationOpportunity`）。
    ///
    /// 文本项取字素簇首字符，原子行内盒按 U+FFFC，纵中横按 U+3042；强制换行与列表标记不参与。
    /// `hyphen` 为行尾插入的连字符：它参与机会判定（使前一字符的后置机会不再是行末），
    /// 本身的机会记在 `usize::MAX` 上，不分配到任何项。最后若停在后置机会上，
    /// 去掉行末那一处（`allows_trailing_expansion = false`）。
    pub(super) fn justification_slots(
        &self,
        items: &[InlineItem],
        hyphen: bool,
    ) -> Vec<JustifySlot> {
        let mut ctx = JustificationContext::line_start();
        let mut slots: Vec<JustifySlot> = Vec::new();
        let mut last_method = TextJustify::Auto;
        for (unit, it) in items.iter().enumerate() {
            let ch = match it.payload {
                InlinePayload::Text { .. } => match it.shaped_text.chars().next() {
                    Some(ch) => ch,
                    None => continue,
                },
                InlinePayload::Atomic { .. } => '\u{FFFC}',
                InlinePayload::TextCombine { .. } => '\u{3042}',
                _ => continue,
            };
            let method = self.style(it.owner_elem).text_justify;
            last_method = method;
            let (before, after) = ctx.check(method, ch);
            if before {
                slots.push(JustifySlot { unit, before: true });
            }
            if after {
                slots.push(JustifySlot {
                    unit,
                    before: false,
                });
            }
        }
        if hyphen {
            let (before, after) = ctx.check(last_method, '\u{2010}');
            for (flag, is_before) in [(before, true), (after, false)] {
                if flag {
                    slots.push(JustifySlot {
                        unit: usize::MAX,
                        before: is_before,
                    });
                }
            }
        }
        if ctx.is_after_opportunity() {
            slots.pop();
        }
        slots
    }
}

/// 把 `extra` 按 Blink 规则分给各扩展机会，汇总成每项的（前置，后置）间距。
///
/// `rank` 给出每项的消费顺序（水平行用视觉顺序，与原有按视觉片段领取余数一致）；
/// 余数归顺序最后的机会。
pub(super) fn spread_justification(
    slots: &[JustifySlot],
    extra: f64,
    unit_count: usize,
    rank: &dyn Fn(usize) -> usize,
) -> Vec<(f64, f64)> {
    let mut out = vec![(0.0_f64, 0.0_f64); unit_count];
    if slots.is_empty() || extra <= 0.0 {
        return out;
    }
    let amounts = cjk_spacing::distribute_justification(extra, slots.len());
    // 与 Blink `NextExpansion` 一致：每消费一处机会计数减一，计数归零的那一处领取余数，
    // 其余领等额。行尾连字符的机会计入了总数（`SetupJustificationOpportunity` 在结果之后
    // 数 `hyphen.Text()`），但 `JustifyResults` 只对各项的 ShapeResult 与原子项施加扩展，
    // 从不消费它：计数到不了零，没有任何一处领余数，连字符那份也不分给别处。
    let per = amounts[0];
    let remainder = amounts[slots.len() - 1];
    let never_consumed = slots.iter().any(|s| s.unit >= unit_count);
    let last = slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s.unit < unit_count && !never_consumed)
        .max_by_key(|(i, s)| (rank(s.unit), !s.before, *i))
        .map(|(i, _)| i);
    for (i, slot) in slots.iter().enumerate() {
        if slot.unit >= unit_count {
            continue;
        }
        let amount = if Some(i) == last { remainder } else { per };
        if slot.before {
            out[slot.unit].0 += amount;
        } else {
            out[slot.unit].1 += amount;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyphen_opportunity_counts_but_is_never_consumed() {
        let slot = |unit, before| JustifySlot { unit, before };
        // 两处文字机会：后一处领余数。
        let out = spread_justification(&[slot(0, false), slot(1, false)], 1.0, 2, &|u| u);
        assert_eq!(out, [(0.0, 0.5), (0.0, 0.5)]);
        let out = spread_justification(&[slot(0, false), slot(1, false)], 1.0 / 3.0, 2, &|u| u);
        assert!(out[1].1 > out[0].1);
        // 行尾连字符：计入分母（三等分），但不消费，计数不归零，没有一处领余数。
        let slots = [slot(0, false), slot(1, false), slot(usize::MAX, false)];
        let out = spread_justification(&slots, 1.0, 2, &|u| u);
        let per = (65536.0_f64 / 3.0).floor() / 65536.0;
        assert_eq!(out, [(0.0, per), (0.0, per)]);
    }
}
