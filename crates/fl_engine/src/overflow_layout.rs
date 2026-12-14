//! 溢出与包含的布局机制（对照 Blink / Chromium 分支 8127）：
//!
//! - 滚动条占位：`LayoutBox::ComputeScrollbarsInternal` 与 `HasScrollbarGutters`。
//!   参考端以 `--hide-scrollbars` 启动，`ComputeScrollbarExistence` 因此不产生真实滚动条；
//!   但 `scrollbar-gutter: stable` 仍按主题的假想厚度（Linux 经典 Aura 主题 15px，
//!   `scrollbar-width: thin` 为 2/3 取整得 10px）预留，覆盖式（overlay）主题不预留。
//!   见 [`ScrollbarTheme`]。
//! - `text-overflow`：`LineTruncator::TruncateLine`，在行盒放置完成后按物理坐标隐藏越界的
//!   字形与原子行内盒，并把省略号紧贴在剩余内容末端。
//! - `-webkit-line-clamp`（旧式行为，`CSSLineClamp` 未启用）：`BlockLineClampData`。
//!   行数跨非独立格式化上下文的后代块累计；到达截断行且其后仍有内容时在该行放省略号，
//!   截断链上每个块的自动高度取截断时的流内位置加自身块轴结束侧内边距与边框；
//!   截断点之后的内容仍然排版、绘制（溢出由 overflow 裁剪）。
//! - 尺寸包含与 `content-visibility`：`EffectiveContainment`、`contain-intrinsic-size`。
//!   被跳过的内容仍做强制布局（参考端读取几何会触发），但不绘制。
//!   `auto` 首帧按 Blink `DisplayLockDocumentState` 的同步交叉观察处理：在「全部锁定」的
//!   位置上，以视口 50% 外扩目标矩形，与视口有面积重叠的才解锁。
use std::collections::BTreeSet;

use super::{
    snap_layout_unit, BlockResult, DisplayItem, InlineItem, InlinePayload, LayoutContext, LineGeom,
    MarginStrut, NodeId, PositionedGlyph, Rect, IDENTITY,
};
use crate::style::overflow_style::{ClipBox, ContentVisibility, ScrollbarWidth, TextOverflow};
use crate::style::{ComputedStyle, Direction, LengthOrAuto, Overflow, WritingMode};
use crate::text::{ceil_layout_unit, shape_run, ShapeOptions};

/// 滚动条主题。决定真实滚动条是否占位，以及 `scrollbar-gutter` 的预留厚度。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScrollbarTheme {
    /// 参考端：经典 Aura 主题 + `--hide-scrollbars`。真实滚动条不存在，稳定槽仍预留。
    #[default]
    HiddenClassic,
    /// 经典（非覆盖式）滚动条：`scroll` 恒定占位，`auto` 溢出时占位。
    Classic,
    /// 覆盖式滚动条：既不占位，也不预留稳定槽。
    Overlay,
}

/// Blink `ScrollbarThemeAura` 读取的原生轨道宽度（`NativeThemeBase::scrollbar_width_`）。
const CLASSIC_THICKNESS: f64 = 15.;

impl ScrollbarTheme {
    /// `ScrollbarThemeAura::ScrollbarThickness`：轨道宽度乘比例后截断为整数。
    fn thickness(self, width: ScrollbarWidth) -> f64 {
        match width {
            ScrollbarWidth::None => 0.,
            ScrollbarWidth::Thin => (CLASSIC_THICKNESS * 2. / 3.).trunc(),
            ScrollbarWidth::Auto => CLASSIC_THICKNESS,
        }
    }
}

/// 截断行的块轴结束位置。绝对坐标会被之后的外边距折叠平移，所以挂在随子树移动的锚上。
#[derive(Debug, Clone, Copy)]
enum Anchor {
    Text {
        node: NodeId,
        cluster: usize,
        dy: f64,
    },
    Box {
        id: NodeId,
        dy: f64,
    },
    Abs(f64),
}

#[derive(Debug, Clone, Copy)]
struct Clamp {
    root: NodeId,
    /// Blink `lines_until_clamp`：为 1 时当前行就是截断行，可以变成负数。
    lines_until_clamp: i64,
    /// 截断后的流内位置（截断行底边，或链上已截断块的边框盒底边）。
    bottom: Option<Anchor>,
    /// 截断行的基线。
    baseline: Option<Anchor>,
}

/// 本模块在排版期间维护的状态。
#[derive(Debug, Default)]
pub(super) struct OverflowState {
    pub(super) theme: ScrollbarTheme,
    clamp: Option<Clamp>,
    /// 被 `text-overflow` / line-clamp 省略号隐藏的原子行内盒（Blink `SetIsTruncated`）。
    pub(super) truncated: BTreeSet<NodeId>,
    /// `content-visibility` 跳过内容的元素：自身照常绘制，后代不绘制。
    pub(super) skipped: BTreeSet<NodeId>,
    /// 已解锁的 `content-visibility: auto` 元素比锁定时多出的高度之和，
    /// 用于换算「全部锁定」时后续元素的位置。
    cv_unlock_shift: f64,
    /// 经典滚动条主题下因 `overflow: auto` 溢出而出现竖向滚动条的元素。
    auto_scrollbar: BTreeSet<NodeId>,
}

/// 一行放置完成后交给 [`LayoutContext::finish_line_overflow`] 的信息。
pub(super) struct LineOverflow<'x> {
    pub(super) container_id: NodeId,
    pub(super) style: &'x ComputedStyle,
    /// 本行开始放置前的显示项数。
    pub(super) paint_start: usize,
    /// 扣除 `text-indent` 后的行内可用区间（物理 x）。
    pub(super) line_left: f64,
    pub(super) line_width: f64,
    pub(super) geom: LineGeom,
    /// 本行内容的物理左右端。
    pub(super) edges: (f64, f64),
    pub(super) line_items: &'x [InlineItem],
    /// 同一行内格式化上下文中本行之后还有行。
    pub(super) more_lines: bool,
    /// 本行内格式化上下文的最后一个子节点（用来向后查找截断点之后的内容）。
    pub(super) last_child: Option<NodeId>,
}

fn ellipsis_eps() -> f64 {
    1. / 128.
}

impl LayoutContext<'_> {
    /// Blink `LayoutBox::ComputeScrollbarsInternal`（含稳定槽），物理上、右、下、左。
    pub(super) fn scrollbar_strut(&self, id: NodeId, style: &ComputedStyle) -> [f64; 4] {
        let mut strut = [0.; 4];
        // 非原子行内盒不遵从 overflow（`RespectsCSSOverflow`）。
        if matches!(
            style.display,
            crate::style::Display::Inline | crate::style::Display::Contents
        ) {
            return strut;
        }
        // 视口定义元素的 overflow 与 scrollbar-gutter 传播给视口，本身不预留。
        if self.is_viewport_defining(id) {
            return strut;
        }
        let theme = self.overflow.theme;
        let thickness = theme.thickness(style.overflow_ext.scrollbar_width);
        let scrollable =
            |o: Overflow| matches!(o, Overflow::Auto | Overflow::Scroll | Overflow::Hidden);
        let horizontal = style.writing_mode == WritingMode::HorizontalTb;
        let x = &style.overflow_ext;
        let gutter = x.scrollbar_gutter_stable && theme != ScrollbarTheme::Overlay;
        let left = horizontal && style.direction == Direction::Rtl;
        // 竖向滚动条（右侧，RTL 横排在左侧）。
        let vertical_bar = if gutter && horizontal && scrollable(style.overflow_y) {
            Some(x.scrollbar_gutter_both)
        } else if theme == ScrollbarTheme::Classic
            && (style.overflow_y == Overflow::Scroll
                || (style.overflow_y == Overflow::Auto
                    && self.overflow.auto_scrollbar.contains(&id)))
        {
            Some(false)
        } else {
            None
        };
        if let Some(both) = vertical_bar {
            if left || both {
                strut[3] = thickness;
            }
            if !left || both {
                strut[1] = thickness;
            }
        }
        // 横向滚动条（底部），稳定槽只对竖排生效。
        if gutter && !horizontal && scrollable(style.overflow_x) {
            strut[2] = thickness;
            if x.scrollbar_gutter_both {
                strut[0] = thickness;
            }
        } else if theme == ScrollbarTheme::Classic && style.overflow_x == Overflow::Scroll {
            strut[2] = thickness;
        }
        strut
    }

    /// Blink `Document::ViewportDefiningElement`：根元素；根为 visible 时其 body。
    pub(super) fn is_viewport_defining(&self, id: NodeId) -> bool {
        let Some(root) = self.dom.document_element() else {
            return false;
        };
        if id == root {
            return true;
        }
        let root_style = self.style(root);
        self.dom.tag_name(id) == Some("body")
            && self.dom.node(id).parent == Some(root)
            && !root_style.overflow_x.clips()
            && !root_style.overflow_y.clips()
    }

    /// 块盒排版入口：在 [`Self::layout_block_box_flow`] 外处理 line-clamp 状态、
    /// 尺寸包含、`content-visibility` 与经典滚动条的 auto 重排。
    pub(super) fn layout_block_box(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        let style = self.style(id);
        let clamp_lines = style.overflow_ext.line_clamp;
        let independent = is_bfc_root || style.flow_root || self.establishes_independent_fc(id);
        // 独立格式化上下文内的行不计入外层 line-clamp（Blink `IsFormattingContextRoot`）。
        let saved_clamp = if clamp_lines > 0 {
            Some(self.overflow.clamp.replace(Clamp {
                root: id,
                lines_until_clamp: i64::from(clamp_lines),
                bottom: None,
                baseline: None,
            }))
        } else if independent {
            Some(self.overflow.clamp.take())
        } else {
            None
        };
        let clamped_before = self.overflow.clamp.is_some_and(|c| c.bottom.is_some());
        let paint_start = self.display_items.len();
        let cv_shift_before = self.overflow.cv_unlock_shift;

        let mut result =
            self.layout_block_box_flow(id, avail_x, avail_y, containing_width, is_bfc_root);
        if self.wants_auto_scrollbar(id) {
            // 经典主题：auto 溢出后出现竖向滚动条，按缩窄后的内容宽度重排一次。
            self.tracks.rollback(paint_start);
            self.display_items.truncate(paint_start);
            self.overflow.auto_scrollbar.insert(id);
            self.overflow.cv_unlock_shift = cv_shift_before;
            if let Some(c) = self.overflow.clamp.as_mut() {
                if !clamped_before {
                    c.bottom = None;
                    c.baseline = None;
                }
            }
            result =
                self.layout_block_box_flow(id, avail_x, avail_y, containing_width, is_bfc_root);
        }
        if !clamped_before {
            self.apply_clamp_size(id, &mut result);
        }
        if let Some(saved) = saved_clamp {
            self.overflow.clamp = saved;
        }
        self.apply_size_containment(id, paint_start, cv_shift_before, &mut result);
        result
    }

    fn wants_auto_scrollbar(&self, id: NodeId) -> bool {
        let style = self.style(id);
        if self.overflow.theme != ScrollbarTheme::Classic
            || style.overflow_y != Overflow::Auto
            || style.writing_mode != WritingMode::HorizontalTb
            || style.overflow_ext.scrollbar_gutter_stable
            || style.overflow_ext.scrollbar_width == ScrollbarWidth::None
            || self.overflow.auto_scrollbar.contains(&id)
            || self.is_viewport_defining(id)
        {
            return false;
        }
        let Some(r) = self.box_rects.get(&id) else {
            return false;
        };
        let [bt, _, bb, _] = style.border_width;
        let bottom = (r.y + r.height - bb).round();
        r.height - bt - bb > 0. && self.scrolls_past(id, [f64::INFINITY, bottom])
    }

    fn anchor_y(&self, anchor: Anchor) -> Option<f64> {
        match anchor {
            Anchor::Text { node, cluster, dy } => self
                .text_clusters
                .get(&node)?
                .rects
                .get(cluster)?
                .last()
                .map(|r| r.y + dy),
            Anchor::Box { id, dy } => self.box_rects.get(&id).map(|r| r.y + dy),
            Anchor::Abs(y) => Some(y),
        }
    }

    /// 把绝对坐标 `y` 挂到本行第一个有几何的项上。
    fn line_anchor(&self, items: &[InlineItem], y: f64) -> Anchor {
        for it in items {
            match it.payload {
                InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } => {
                    if let Some(r) = self
                        .text_clusters
                        .get(&text_node_id)
                        .and_then(|tc| tc.rects.get(cluster_idx))
                        .and_then(|rs| rs.last())
                    {
                        return Anchor::Text {
                            node: text_node_id,
                            cluster: cluster_idx,
                            dy: y - r.y,
                        };
                    }
                }
                InlinePayload::Atomic { elem_id } => {
                    if let Some(r) = self.box_rects.get(&elem_id) {
                        return Anchor::Box {
                            id: elem_id,
                            dy: y - r.y,
                        };
                    }
                }
                _ => {}
            }
        }
        Anchor::Abs(y)
    }

    /// Blink 旧式 line-clamp：截断链上的块以截断时的流内位置为自动高度，
    /// 不再吸收后续子盒的外边距，也不再从截断点之后取基线。
    fn apply_clamp_size(&mut self, id: NodeId, result: &mut BlockResult) {
        let Some(clamp) = self.overflow.clamp else {
            return;
        };
        let Some(bottom) = clamp.bottom.and_then(|a| self.anchor_y(a)) else {
            return;
        };
        let style = self.style(id).clone();
        if style.writing_mode != WritingMode::HorizontalTb
            || !matches!(style.height, LengthOrAuto::Auto)
            || self.height_override.contains_key(&id)
        {
            return;
        }
        let Some(mut rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        let [pt, _, pb, _] = style.padding;
        let [bt, _, bb, _] = style.border_width;
        let strut = self.scrollbar_strut(id, &style);
        let vp = pt + pb + bt + bb;
        let content_top = rect.y + bt + pt + strut[0];
        let content = self.clamp_content_height((bottom - content_top).max(0.), &style, None, vp);
        let height = snap_layout_unit(content + vp + strut[0] + strut[2]);
        rect.height = height;
        self.box_rects.insert(id, rect);
        result.border_height = height;
        result.margin_bottom = MarginStrut::from_margin(style.margin[2]);
        result.collapsed_through = false;
        if let Some(b) = clamp.baseline.and_then(|a| self.anchor_y(a)) {
            result.last_baseline = Some(b - rect.y);
        }
        if let Some(c) = self.overflow.clamp.as_mut() {
            c.bottom = Some(Anchor::Box { id, dy: height });
        }
    }

    /// `contain: size`、`content-visibility: hidden`，以及首帧不与视口相交的 `auto`。
    fn apply_size_containment(
        &mut self,
        id: NodeId,
        paint_start: usize,
        cv_shift_before: f64,
        result: &mut BlockResult,
    ) {
        let style = self.style(id).clone();
        let visibility = style.overflow_ext.content_visibility;
        let eligible = style.eligible_for_size_containment();
        let size_contained = style.contains_size();
        if !eligible || (!size_contained && visibility == ContentVisibility::Visible) {
            self.overflow.skipped.remove(&id);
            return;
        }
        let Some(rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        let horizontal = style.writing_mode == WritingMode::HorizontalTb;
        let auto_height = horizontal
            && matches!(style.height, LengthOrAuto::Auto)
            && !self.height_override.contains_key(&id);
        let [pt, _, pb, _] = style.padding;
        let [bt, _, bb, _] = style.border_width;
        let strut = self.scrollbar_strut(id, &style);
        let vp = pt + pb + bt + bb;
        let locked_height = if auto_height {
            let content = self.clamp_content_height(
                style.overflow_ext.contain_intrinsic[1].px(),
                &style,
                None,
                vp,
            );
            snap_layout_unit(content + vp + strut[0] + strut[2])
        } else {
            rect.height
        };
        let skip = match visibility {
            ContentVisibility::Hidden => true,
            ContentVisibility::Auto => {
                let locked = Rect {
                    y: rect.y - self.overflow.cv_unlock_shift,
                    height: locked_height,
                    ..rect
                };
                !self.relevant_to_viewport(locked)
            }
            ContentVisibility::Visible => false,
        };
        if skip {
            // 被跳过的后代不绘制；它们的几何仍保留（参考端读取几何会强制布局）。
            let end = self.display_items.len();
            self.display_items.discard(paint_start..end);
            self.overflow.skipped.insert(id);
            self.overflow.cv_unlock_shift = cv_shift_before;
            result.first_baseline = None;
            result.last_baseline = None;
        } else {
            self.overflow.skipped.remove(&id);
            if visibility == ContentVisibility::Auto && !size_contained {
                self.overflow.cv_unlock_shift += rect.height - locked_height;
                return;
            }
        }
        if !(skip || size_contained) || !auto_height {
            return;
        }
        let rect = Rect {
            height: locked_height,
            ..rect
        };
        self.box_rects.insert(id, rect);
        result.border_height = locked_height;
        result.margin_bottom = MarginStrut::from_margin(style.margin[2]);
        result.collapsed_through = false;
    }

    /// Blink 内容可见性交叉观察：目标按视口尺寸的 50% 外扩，与视口有面积重叠即相关。
    fn relevant_to_viewport(&self, r: Rect) -> bool {
        let mx = self.viewport_width * 0.5;
        let my = self.viewport_height * 0.5;
        let (l, t) = (r.x - mx, r.y - my);
        let (rt, b) = (r.x + r.width + mx, r.y + r.height + my);
        l.max(0.) < rt.min(self.viewport_width) && t.max(0.) < b.min(self.viewport_height)
    }

    /// 尺寸包含的元素以 `contain-intrinsic-*` 作为内在行内尺寸；滚动条占位计入内在尺寸。
    pub(super) fn intrinsic_widths(&mut self, id: NodeId) -> (f64, f64) {
        let style = self.style(id);
        let horizontal = style.writing_mode == WritingMode::HorizontalTb;
        let contained = style.contains_size() || style.contains_inline_size();
        let strut = self.scrollbar_strut(id, style);
        let gutter = strut[1] + strut[3];
        if contained {
            let w = style.overflow_ext.contain_intrinsic[if horizontal { 0 } else { 1 }].px();
            return (w + gutter, w + gutter);
        }
        let (min, max) = self.intrinsic_widths_flow(id);
        (min + gutter, max + gutter)
    }

    /// 截断点之后是否还有内容：本行之后的兄弟及祖先的后续兄弟（直到截断根）。
    fn content_follows(&self, root: NodeId, after: Option<NodeId>) -> bool {
        let Some(mut node) = after else {
            return false;
        };
        while node != root {
            let Some(parent) = self.dom.node(node).parent else {
                return false;
            };
            let siblings = &self.dom.node(parent).children;
            let after = siblings
                .iter()
                .position(|&c| c == node)
                .map_or(0, |i| i + 1);
            if siblings[after..].iter().any(|&n| self.has_flow_content(n)) {
                return true;
            }
            node = parent;
        }
        false
    }

    fn has_flow_content(&self, id: NodeId) -> bool {
        match &self.dom.node(id).kind {
            crate::dom::NodeKind::Text(t) => !t
                .chars()
                .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')),
            crate::dom::NodeKind::Element { .. } => self.styles.get(&id).is_some_and(|s| {
                s.display != crate::style::Display::None && !s.position.out_of_flow()
            }),
            _ => false,
        }
    }

    /// 一行放置完成后：推进 line-clamp 计数，并按 Blink `GetLineClampState` 决定是否截断。
    pub(super) fn finish_line_overflow(&mut self, line: LineOverflow<'_>) {
        // 试排可能已把本行的原子盒标成截断，按本次放置结果重新判断。
        for it in line.line_items {
            if let InlinePayload::Atomic { elem_id } = it.payload {
                self.overflow.truncated.remove(&elem_id);
            }
        }
        let mut clamp_here = false;
        if let Some(mut c) = self.overflow.clamp {
            if c.lines_until_clamp == 1 {
                let more = line.more_lines || self.content_follows(c.root, line.last_child);
                if more {
                    clamp_here = true;
                    c.bottom = Some(self.line_anchor(line.line_items, line.geom.bottom));
                    c.baseline = Some(self.line_anchor(line.line_items, line.geom.baseline));
                }
            }
            c.lines_until_clamp -= 1;
            self.overflow.clamp = Some(c);
        }
        let style = line.style;
        let text = if clamp_here {
            None
        } else {
            let overflows = line.edges.1 - line.edges.0 > line.line_width + ellipsis_eps();
            if !overflows || !style.has_non_visible_overflow() {
                return;
            }
            match &style.overflow_ext.text_overflow {
                TextOverflow::Clip => return,
                TextOverflow::Ellipsis => None,
                TextOverflow::Text(s) => Some(s.clone()),
            }
        };
        self.truncate_line(&line, text);
    }

    /// Blink `LineTruncator::TruncateLine`。`custom` 为 `text-overflow` 字符串，否则用省略号。
    fn truncate_line(&mut self, line: &LineOverflow<'_>, custom: Option<String>) {
        let style = line.style;
        let Some(font) = self.fonts.primary_font(&style.font_family) else {
            return;
        };
        let text = custom.unwrap_or_else(|| {
            if font.has_glyph('\u{2026}') {
                "\u{2026}".to_owned()
            } else {
                "...".to_owned()
            }
        });
        let rtl = style.direction == Direction::Rtl;
        let lang = self.dom.effective_lang(line.container_id);
        let run = shape_run(
            &text,
            font,
            ShapeOptions {
                font_size: style.font_size,
                font_weight: style.font_weight,
                rtl,
                vertical: false,
                lang: lang.as_deref(),
                letter_spacing: 0.0,
                word_spacing: 0.0,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &[],
            },
        );
        let width = ceil_layout_unit(run.total_advance);
        let eps = ellipsis_eps();
        let range = line.paint_start..self.display_items.len();
        // 省略号之前允许保留的物理区间端点。
        let limit = if rtl {
            line.line_left + width
        } else {
            line.line_left + line.line_width - width
        };
        let fits = |start: f64, end: f64| {
            if rtl {
                start >= limit - eps
            } else {
                end <= limit + eps
            }
        };
        let atomics: Vec<(NodeId, Rect)> = line
            .line_items
            .iter()
            .filter_map(|it| match it.payload {
                InlinePayload::Atomic { elem_id } => {
                    self.box_rects.get(&elem_id).map(|r| (elem_id, *r))
                }
                _ => None,
            })
            .collect();
        let content_fits = if rtl {
            line.edges.0 >= limit - eps
        } else {
            line.edges.1 <= limit + eps
        };
        let anchor = if content_fits {
            // 内容放得下省略号（只会出现在 line-clamp 截断行）：省略号紧随内容末端。
            if rtl {
                line.edges.0
            } else {
                line.edges.1
            }
        } else {
            // 第一遍：找逻辑首个可见单元（LTR 最左、RTL 最右），并看是否有单元放得下。
            let mut first: Option<(usize, usize, f64)> = None;
            let mut any_fits = atomics.iter().any(|(_, r)| fits(r.x, r.x + r.width));
            for (index, item) in self.display_items.items_mut(range.clone()) {
                let Some(DisplayItem::GlyphRun { glyphs, .. }) = item else {
                    continue;
                };
                for (gi, g) in glyphs.iter().enumerate() {
                    let (s, e) = (g.x, g.x + g.x_advance);
                    any_fits |= fits(s, e);
                    let lead = if rtl { -e } else { s };
                    if first.is_none_or(|(_, _, f)| lead < f) {
                        first = Some((index, gi, lead));
                    }
                }
            }
            // 首个单元放不下时 Blink 仍保留它（文字保留一个字符，原子盒整体保留）。
            let first_atomic = atomics.iter().copied().min_by(|a, b| {
                let key = |r: &Rect| if rtl { -(r.x + r.width) } else { r.x };
                key(&a.1).total_cmp(&key(&b.1))
            });
            let mut forced_glyph = None;
            let mut forced_atomic = None;
            if !any_fits {
                let atomic_lead =
                    first_atomic.map(|(_, r)| if rtl { -(r.x + r.width) } else { r.x });
                match (atomic_lead, first) {
                    (Some(a), Some((_, _, g))) if a <= g => forced_atomic = first_atomic,
                    (Some(_), None) => forced_atomic = first_atomic,
                    (_, Some((index, gi, _))) => forced_glyph = Some((index, gi)),
                    _ => {}
                }
            }
            let mut kept: Option<f64> = None;
            let mut keep_edge = |start: f64, end: f64| {
                let edge = if rtl { start } else { end };
                kept =
                    Some(kept.map_or(edge, |k: f64| if rtl { k.min(edge) } else { k.max(edge) }));
            };
            for (index, item) in self.display_items.items_mut(range.clone()) {
                let Some(DisplayItem::GlyphRun { glyphs, .. }) = item else {
                    continue;
                };
                let mut gi = 0;
                glyphs.retain(|g| {
                    let (s, e) = (g.x, g.x + g.x_advance);
                    let ok = fits(s, e) || forced_glyph == Some((index, gi));
                    gi += 1;
                    if ok {
                        keep_edge(s, e);
                    }
                    ok
                });
            }
            for &(elem, r) in &atomics {
                if fits(r.x, r.x + r.width) || forced_atomic.is_some_and(|(f, _)| f == elem) {
                    keep_edge(r.x, r.x + r.width);
                } else {
                    self.overflow.truncated.insert(elem);
                }
            }
            let Some(edge) = kept else {
                return;
            };
            // 装饰线截到剩余内容的末端。
            for (_, item) in self.display_items.items_mut(range.clone()) {
                let mut remove = false;
                if let Some(DisplayItem::TextDecoration { x, width: w, .. }) = item.as_mut() {
                    if rtl {
                        let right = *x + *w;
                        if right <= edge {
                            remove = true;
                        } else if *x < edge {
                            *w = right - edge;
                            *x = edge;
                        }
                    } else if *x >= edge {
                        remove = true;
                    } else {
                        *w = w.min(edge - *x);
                    }
                }
                if remove {
                    *item = None;
                }
            }
            edge
        };
        let start_x = if rtl { anchor - width } else { anchor };
        let baseline_y = snap_layout_unit(line.geom.baseline);
        let mut pen = start_x;
        let glyphs = run
            .glyphs
            .iter()
            .map(|g| {
                let p = PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: snap_layout_unit(pen + g.x_offset),
                    y: snap_layout_unit(baseline_y - g.y_offset),
                    x_advance: g.x_advance,
                    y_advance: g.y_advance,
                };
                pen += g.x_advance;
                p
            })
            .collect();
        let paint_start = self.display_items.len();
        self.display_items.push_linear(
            line.container_id,
            self.glyph_transform(style, &run.font_family, IDENTITY),
            DisplayItem::GlyphRun {
                font_family: run.font_family.clone(),
                font_size: style.font_size,
                font_weight: style.font_weight,
                color: style.glyph_color(),
                baseline_y,
                glyphs,
            },
        );
        self.display_items
            .record_horizontal(paint_start, baseline_y - line.geom.top);
    }

    /// 绘制时的溢出裁剪轴：overflow 非 visible 的轴，paint 包含时两轴都裁剪。
    pub(super) fn clip_axes(&self, style: &ComputedStyle) -> (bool, bool) {
        if style.contains_paint() {
            return (true, true);
        }
        (style.overflow_x.clips(), style.overflow_y.clips())
    }

    /// Blink `LayoutBox::OverflowClipRect` 中的 `overflow-clip-margin`：只在两轴均为
    /// `clip`（或 paint 包含且非滚动容器）时生效。返回 `(裁剪矩形, 圆角)`；
    /// `None` 表示沿用内边距盒。`rect` 为边框盒，`widths` 为已缩放的边框宽度。
    pub(super) fn overflow_clip_margin(
        &self,
        style: &ComputedStyle,
        rect: Rect,
        widths: [f64; 4],
        padding: [f64; 4],
        outer_radii: [[f64; 2]; 4],
    ) -> Option<(Rect, [[f64; 2]; 4])> {
        let (reference, margin) = style.overflow_ext.clip_margin?;
        let scroll_container = [style.overflow_x, style.overflow_y]
            .iter()
            .any(|o| matches!(o, Overflow::Hidden | Overflow::Scroll | Overflow::Auto));
        let clip_both = style.overflow_x == Overflow::Clip && style.overflow_y == Overflow::Clip;
        if scroll_container || !(clip_both || style.contains_paint()) {
            return None;
        }
        let inset = match reference {
            ClipBox::Border => [0.; 4],
            ClipBox::Padding => widths,
            ClipBox::Content => std::array::from_fn(|i| widths[i] + padding[i]),
        };
        let [t, r, b, l] = inset;
        let bounds = Rect {
            x: rect.x + l - margin,
            y: rect.y + t - margin,
            width: (rect.width - l - r + 2. * margin).max(0.),
            height: (rect.height - t - b + 2. * margin).max(0.),
        };
        let mut radii = crate::style::inset_radii(outer_radii, inset);
        for corner in &mut radii {
            if corner[0] > 0. && corner[1] > 0. {
                corner[0] += margin;
                corner[1] += margin;
            }
        }
        Some((bounds, radii))
    }

    /// 被 `content-visibility` 跳过内容的元素不绘制后代。
    pub(super) fn skips_contents(&self, id: NodeId) -> bool {
        self.overflow.skipped.contains(&id)
    }
}
