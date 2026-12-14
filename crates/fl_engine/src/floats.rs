//! 浮动与排除区（CSS 2.1 §9.5、§10.3.5；对应 Blink `ExclusionSpace` /
//! `LayoutOpportunity` / `LineLayoutOpportunity`）。
//!
//! - 一个块格式化上下文（BFC）一个 [`ExclusionSpace`]：建立独立格式化上下文的盒子进入时
//!   换入空的空间、退出时换回（见 `layout_block`）。非 BFC 的后代块共享祖先 BFC 的空间，
//!   因此浮动可以「伸出」父块，影响后续兄弟的行盒与清除。
//! - 坐标是排版期的绝对坐标，与 `box_rects` 同系。外边距折叠的事后平移会经
//!   `shift_subtree_y` 一并平移所属浮动的排除区，行盒与浮动始终在同一坐标下求交。
//! - 浮动放置、`clear` 与新格式化上下文避让只看外边距盒；行盒另按 `shape-outside`
//!   求逐行区间（见 shapes.rs）。
//! - 行盒的逐行可用区间通过 [`LineSlot`] 交给断行：`LayoutContext::line_slots` 在断行期间
//!   给出第 i 行的偏移与宽度，`line_width_at` 是断行代码读取它的唯一入口。
//!   其他需要逐行宽度的断行策略（如 `text-wrap: balance / pretty`）应复用同一入口。

use super::shapes::ShapeExclusion;
use super::{
    trim_trailing_spaces, rejoin_cluster_fragments, BlockResult, CollapsedMark, InlineItem,
    LayoutContext, LineInfo, NodeId,
};
use crate::style::FloatSide;
use crate::text::floor_layout_unit;

const EPS: f64 = 1e-9;
/// 断行与逐行区间互相依赖（行高决定下一行的位置），迭代到不动点的最大轮数。
const MAX_LINE_ROUNDS: usize = 6;
/// 外推逐行区间时最多预备的行数（远超任何浮动高度内的行数）。
const MAX_EXTRAPOLATED_LINES: usize = 4096;

/// 一个浮动的排除区：外边距盒，加可选的 shape-outside 几何。
#[derive(Debug, Clone)]
pub(super) struct Exclusion {
    node: NodeId,
    side: FloatSide,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    shape: Option<ShapeExclusion>,
}

impl Exclusion {
    /// 与块向区间 [top, bottom) 相交；零高度区间按单点判断。
    fn overlaps(&self, top: f64, bottom: f64) -> bool {
        if bottom > top {
            self.top < bottom && self.bottom > top
        } else {
            self.top <= top && top < self.bottom
        }
    }

    /// 外边距盒朝向内容一侧的边：左浮动取右缘，右浮动取左缘。
    fn edge(&self) -> f64 {
        if self.side == FloatSide::Left {
            self.right
        } else {
            self.left
        }
    }

    /// 行带内本浮动朝向内容一侧的边；`None` 表示本行不受它影响。
    /// 有形状时按 Blink `ShapeOutsideInfo::ComputeDeltasForContainingBlockLine`：
    /// 形状区间夹在外边距盒内，再截断到 LayoutUnit。
    fn line_edge(&self, top: f64, bottom: f64) -> Option<f64> {
        if !self.overlaps(top, bottom) {
            return None;
        }
        let Some(shape) = &self.shape else {
            return Some(self.edge());
        };
        let width = (self.right - self.left).max(0.);
        let (x1, x2) = shape.excluded_interval(top - self.top, bottom.max(top) - self.top)?;
        let x = if self.side == FloatSide::Left { x2 } else { x1 };
        Some(self.left + floor_layout_unit(x.clamp(0., width)))
    }
}

/// 块格式化上下文内的全部浮动。
#[derive(Debug, Default)]
pub(super) struct ExclusionSpace {
    list: Vec<Exclusion>,
}

/// 布局机会：从 `top` 起、行内方向 [left, right) 的可用区域。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Opportunity {
    pub(super) top: f64,
    pub(super) left: f64,
    pub(super) right: f64,
}

/// 单个行盒的可用区间：相对内容区左缘的偏移、可用宽度，以及因放不下而整体下移的距离。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct LineSlot {
    pub(crate) offset: f64,
    pub(crate) width: f64,
    pub(crate) skip: f64,
}

impl ExclusionSpace {
    pub(super) fn len(&self) -> usize {
        self.list.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// 撤销试排时登记的浮动。
    pub(super) fn truncate(&mut self, len: usize) {
        self.list.truncate(len);
    }

    /// CSS 2.1 §9.5.2：被清除一侧所有浮动外边距盒底边的最大值。
    pub(super) fn clearance_offset(&self, side: FloatSide) -> Option<f64> {
        self.clearance_in(side, 0..self.list.len())
    }

    /// 只看下标在 `range` 内的浮动（区分本盒之前已有的浮动与本盒内新放的浮动）。
    pub(super) fn clearance_in(
        &self,
        side: FloatSide,
        range: std::ops::Range<usize>,
    ) -> Option<f64> {
        if side == FloatSide::None {
            return None;
        }
        self.list
            .get(range)?
            .iter()
            .filter(|a| side == FloatSide::Both || a.side == side)
            .map(|a| a.bottom)
            .reduce(f64::max)
    }

    /// 所有浮动外边距盒的最低底边（BFC 根的自动高度要包含它）。
    pub(super) fn max_bottom(&self) -> Option<f64> {
        self.clearance_offset(FloatSide::Both)
    }

    /// CSS 2.1 §9.5.1 规则 5：浮动的顶边不能高于此前任何浮动的顶边。
    fn last_float_top(&self) -> Option<f64> {
        self.list.iter().map(|a| a.top).reduce(f64::max)
    }

    /// 前 `count` 个浮动中是否有底边低于 `y` 的。为真时，在 `y` 之下排好的内容若事后
    /// 平移，就会与这些（不随之平移的）浮动错位，需要重排。
    pub(super) fn reaches_below(&self, count: usize, y: f64) -> bool {
        self.list
            .iter()
            .take(count)
            .any(|a| a.bottom > y + EPS)
    }

    /// 浮动所在子树平移时同步平移其排除区。
    pub(super) fn shift_node(&mut self, node: NodeId, dx: f64, dy: f64) {
        for a in self.list.iter_mut().filter(|a| a.node == node) {
            a.left += dx;
            a.right += dx;
            a.top += dy;
            a.bottom += dy;
        }
    }

    /// 只看外边距盒的矩形区间：块向范围 [top, bottom) 内、限定在 [left, right) 中的可用区间。
    pub(super) fn band(&self, top: f64, bottom: f64, left: f64, right: f64) -> (f64, f64) {
        let (mut l, mut r) = (left, right);
        for a in self.list.iter().filter(|a| a.overlaps(top, bottom)) {
            match a.side {
                FloatSide::Left => l = l.max(a.right),
                FloatSide::Right => r = r.min(a.left),
                _ => {}
            }
        }
        (l, r.max(l))
    }

    /// 与块向范围相交、且确实压缩了 [left, right) 的浮动中最小的底边（下一个机会的顶边）。
    fn next_bottom(&self, top: f64, bottom: f64, left: f64, right: f64) -> Option<f64> {
        self.list
            .iter()
            .filter(|a| a.overlaps(top, bottom))
            .filter(|a| match a.side {
                FloatSide::Left => a.right > left + EPS,
                FloatSide::Right => a.left < right - EPS,
                _ => false,
            })
            .map(|a| a.bottom)
            .filter(|&b| b > top + EPS)
            .reduce(f64::min)
    }

    /// Blink `ExclusionSpace::FindLayoutOpportunity`：从 `top` 起向下找第一个
    /// 宽度至少 `min_width`、且在 [t, t + block_size) 内都不被更窄浮动侵入的机会。
    /// 没有浮动再挡住时返回此处的区间（即使仍比 `min_width` 窄）。
    pub(super) fn find_opportunity(
        &self,
        top: f64,
        left: f64,
        right: f64,
        min_width: f64,
        block_size: f64,
    ) -> Opportunity {
        let mut t = top;
        loop {
            let bottom = t + block_size.max(0.);
            let (l, r) = self.band(t, bottom, left, right);
            if r - l + EPS >= min_width {
                return Opportunity {
                    top: t,
                    left: l,
                    right: r,
                };
            }
            match self.next_bottom(t, bottom, left, right) {
                Some(b) => t = b,
                None => {
                    return Opportunity {
                        top: t,
                        left: l,
                        right: r,
                    }
                }
            }
        }
    }

    /// 行盒的可用区间（考虑 shape-outside）。
    fn line_band(&self, top: f64, bottom: f64, left: f64, right: f64) -> (f64, f64) {
        let (mut l, mut r) = (left, right);
        for a in &self.list {
            let Some(edge) = a.line_edge(top, bottom) else {
                continue;
            };
            match a.side {
                FloatSide::Left => l = l.max(edge),
                FloatSide::Right => r = r.min(edge),
                _ => {}
            }
        }
        (l, r.max(l))
    }

    /// 行带内实际压缩了行盒的浮动中最小的底边。
    fn next_line_bottom(&self, top: f64, bottom: f64, left: f64, right: f64) -> Option<f64> {
        self.list
            .iter()
            .filter(|a| match (a.side, a.line_edge(top, bottom)) {
                (FloatSide::Left, Some(e)) => e > left + EPS,
                (FloatSide::Right, Some(e)) => e < right - EPS,
                _ => false,
            })
            .map(|a| a.bottom)
            .filter(|&b| b > top + EPS)
            .reduce(f64::min)
    }

    /// Blink `NGInlineLayoutAlgorithm`：在 [top, top + height) 求行盒的可用区间；`used` 是
    /// 上一轮这行内容的宽度，被浮动压窄的区间放不下时，下移到最近的浮动底边再试。
    pub(super) fn line_slot(
        &self,
        top: f64,
        height: f64,
        left: f64,
        right: f64,
        used: Option<f64>,
    ) -> LineSlot {
        let mut t = top;
        loop {
            let bottom = t + height.max(0.);
            let (l, r) = self.line_band(t, bottom, left, right);
            let narrowed = l > left + EPS || r < right - EPS;
            if narrowed && used.is_some_and(|u| u > r - l + 1. / 64.) {
                if let Some(b) = self.next_line_bottom(t, bottom, left, right) {
                    t = b;
                    continue;
                }
            }
            return LineSlot {
                offset: l - left,
                width: (r - l).max(0.),
                skip: t - top,
            };
        }
    }
}

/// 一次试排前的可撤销状态（显示列表长度、排除区数量与兄弟间的注解空白）。
#[derive(Debug, Clone, Copy)]
pub(super) struct FlowCheckpoint {
    display_len: usize,
    exclusions: usize,
    annotation: (f64, f64),
    anonymous_after_sibling: bool,
}

impl LayoutContext<'_> {
    pub(super) fn flow_checkpoint(&self) -> FlowCheckpoint {
        FlowCheckpoint {
            display_len: self.display_items.len(),
            exclusions: self.exclusions.len(),
            annotation: (
                self.horizontal_annotation_space,
                self.horizontal_annotation_end,
            ),
            anonymous_after_sibling: self.anonymous_after_sibling,
        }
    }

    /// 撤销试排：几何表（`box_rects` 等）由重排覆盖，这里只回退会累加的状态。
    pub(super) fn restore_flow(&mut self, cp: FlowCheckpoint) {
        self.tracks.rollback(cp.display_len);
        self.display_items.truncate(cp.display_len);
        self.exclusions.truncate(cp.exclusions);
        (
            self.horizontal_annotation_space,
            self.horizontal_annotation_end,
        ) = cp.annotation;
        self.anonymous_after_sibling = cp.anonymous_after_sibling;
    }

    /// 断行读取第 `line` 行可用宽度的唯一入口：没有逐行区间时返回整个内容宽度。
    pub(super) fn line_width_at(&self, line: usize, width: f64) -> f64 {
        self.line_slots
            .as_ref()
            .and_then(|slots| slots.get(line))
            .map_or(width, |s| s.width)
    }

    /// CSS 2.1 §9.5.1：放置一个浮动并登记其排除区。
    ///
    /// `cb_left` / `cb_width` 为包含块内容区（绝对坐标），`top` 为浮动外边距盒可以开始的最高位置
    /// （当前行或块的位置）。规则 5 与 `clear` 再把它往下推，然后自上而下找第一个放得下
    /// 外边距盒宽度的机会；放不下的过宽浮动停在不再有浮动阻挡的位置。
    pub(super) fn place_float(&mut self, id: NodeId, cb_left: f64, cb_width: f64, top: f64) {
        let s = self.style(id).clone();
        let [mt, mr, mb, ml] = s.margin;
        let hp = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
        let natural = match self.resolve_length_raw(s.width, Some(cb_width)) {
            Some(v) => Self::to_content_size(v, hp, s.box_sizing),
            None => {
                let (min, max) = self.intrinsic_widths(id);
                (cb_width - ml - mr - hp).max(min).min(max)
            }
        };
        let content = self.clamp_content_width(natural, &s, cb_width, hp);
        let outer = ml + content + hp + mr;
        let mut top = top;
        if let Some(t) = self.exclusions.last_float_top() {
            top = top.max(t);
        }
        if let Some(c) = self.exclusions.clearance_offset(s.clear) {
            top = top.max(c);
        }
        let opp = self
            .exclusions
            .find_opportunity(top, cb_left, cb_left + cb_width, outer, 0.);
        let x = if s.float == FloatSide::Left {
            opp.left
        } else {
            opp.right - outer
        };
        let saved = self.width_override.insert(id, content);
        let res: BlockResult = self.layout_block(id, x, opp.top + mt, content, true);
        if let Some(w) = saved {
            self.width_override.insert(id, w);
        } else {
            self.width_override.remove(&id);
        }
        // 按实际边框盒登记高度。空宽浮动不占据行内空间，仍可由 clear 清除。
        let height = (mt + res.border_height + mb).max(0.);
        let shape = self.float_shape(id, &s, (outer.max(0.), height));
        self.exclusions.list.push(Exclusion {
            node: id,
            side: s.float,
            left: x,
            right: x + outer.max(0.),
            top: opp.top,
            bottom: opp.top + height,
            shape,
        });
    }

    /// CSS 2.1 §9.5 / Blink `LayoutNewFormattingContext`：建立独立格式化上下文的流内块，
    /// 其边框盒不能与本 BFC 中浮动的外边距盒重叠。自 `top`（边框盒顶的假设位置）起逐个
    /// 机会试排：在机会内排版，若排出的边框盒在整个块向高度内都不碰到浮动就采用。
    ///
    /// 返回（子盒排版起点 x、可用宽度、被浮动推下后的边框盒顶）。正的相邻外边距可以与浮动
    /// 区域重叠，百分比宽度仍相对原包含块。
    pub(super) fn place_beside_floats(
        &mut self,
        child: NodeId,
        content_x: f64,
        content_width: f64,
        top: f64,
    ) -> (f64, f64, Option<f64>) {
        let style = self.style(child).clone();
        let [mt, mr, _, ml] = style.margin;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let fixed = self.resolve_length_raw(style.width, Some(content_width));
        let required = Self::to_content_size(fixed.unwrap_or(0.), hp, style.box_sizing);
        let border_width = self.clamp_content_width(required, &style, content_width, hp) + hp;
        let right_limit = content_x + content_width;
        let mut min_width = border_width.max(1. / 64.);
        let geometry = |opp: Opportunity| {
            let inset_left = (opp.left - content_x - ml.max(0.)).max(0.);
            let inset_right = (right_limit - opp.right - mr.max(0.)).max(0.);
            let width = if fixed.is_none() {
                (content_width - inset_left - inset_right).max(0.)
            } else {
                content_width
            };
            (content_x + inset_left, width)
        };
        let mut opp = self
            .exclusions
            .find_opportunity(top, content_x, right_limit, min_width, 0.);
        let mut chosen = None;
        for _ in 0..=2 * self.exclusions.len() + 1 {
            let (x, width) = geometry(opp);
            chosen = Some((x, width, opp.top));
            // 试排得到实际边框盒，再检查整个块向高度。
            let cp = self.flow_checkpoint();
            let res = self.layout_block(child, x, opp.top - mt, width, false);
            let rect = self.box_rects.get(&child).copied();
            self.restore_flow(cp);
            let Some(rect) = rect else { break };
            let h = res.border_height;
            let (l, r) = self
                .exclusions
                .band(opp.top, opp.top + h, content_x, right_limit);
            if l <= rect.x + EPS && r + EPS >= rect.x + rect.width {
                break;
            }
            // 放不下：至少要在整个高度内容下这次的边框盒宽度。同一顶边处更窄的区间
            // （下方有浮动从侧面伸入）也是新的机会，自动宽度的盒子会随之收窄。
            min_width = min_width.max(rect.width.min(content_width));
            let next = self
                .exclusions
                .find_opportunity(opp.top, content_x, right_limit, min_width, h);
            if next == opp {
                // 已没有浮动可以让开：就地放下（溢出）。
                break;
            }
            opp = next;
        }
        let (x, width, placed_top) = chosen.unwrap_or((content_x, content_width, top));
        (x, width, (placed_top > top + EPS).then_some(placed_top))
    }

    /// 与浮动相交的一段行内内容：逐行求可用区间，再按区间宽度断行。行高决定下一行的
    /// 位置，下一行的位置又决定它的区间，因此反复「断行 → 求行高 → 求区间」直到区间不变。
    /// 返回断行结果与断行所用的逐行区间（二者一致）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn break_lines_around_floats(
        &mut self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        origin_x: f64,
        origin_y: f64,
        max_width: f64,
        collapsed: &mut Vec<CollapsedMark>,
        marker_width: Option<f64>,
        after_sibling: bool,
    ) -> (Vec<LineInfo>, Vec<LineSlot>) {
        let style = self.style(container).clone();
        let (left, right) = (origin_x, origin_x + max_width);
        let default_height = self.resolve_line_height(&style).max(1. / 64.);
        let floats_end = self.exclusions.max_bottom().unwrap_or(origin_y);
        let base_items = items.clone();
        let base_collapsed = collapsed.clone();
        // 初始假设：每行都是支柱行高，从 origin_y 依次排下。
        let mut slots = self.extrapolate_slots(Vec::new(), origin_y, default_height, floats_end, left, right);
        let mut result = Vec::new();
        for round in 0..MAX_LINE_ROUNDS {
            if round > 0 {
                items.clone_from(&base_items);
                collapsed.clone_from(&base_collapsed);
            }
            self.line_slots = Some(slots.clone());
            let lines = self.break_ruby_lines(container, items, text, max_width, collapsed);
            self.line_slots = None;
            let (geoms, end_y, _) = self.line_geoms(
                container,
                &style,
                &lines,
                items,
                origin_y,
                marker_width,
                after_sibling,
                &slots,
            );
            // 按本轮实际行高与行宽重新求每行区间：先去掉本行上一轮的下移量得到「不下移时」的顶边。
            let mut next = Vec::with_capacity(slots.len());
            for (i, line) in lines.iter().enumerate() {
                let old_skip = slots.get(i).map_or(0., |s| s.skip);
                let top = geoms[i].top - old_skip;
                let height = geoms[i].bottom - geoms[i].top;
                let trim_end = trim_trailing_spaces(items, line.range.start, line.range.end);
                let merged = rejoin_cluster_fragments(&items[line.range.start..trim_end]);
                let mut used = self.measure_line_inline_size(merged.as_ref(), false);
                used += super::line_indent(&style, max_width, i == 0);
                next.push(self.exclusions.line_slot(top, height, left, right, Some(used)));
            }
            let next = self.extrapolate_slots(next, end_y, default_height, floats_end, left, right);
            let converged = next == slots;
            result = lines;
            if converged {
                break;
            }
            if round + 1 == MAX_LINE_ROUNDS {
                // 没有收敛：保留最后一轮断行与它所用的区间，二者仍然一致。
                break;
            }
            slots = next;
        }
        (result, slots)
    }

    /// 在已有逐行区间后补上假设行高的行，直到越过所有浮动（其后各行不受影响，取整宽）。
    fn extrapolate_slots(
        &self,
        mut slots: Vec<LineSlot>,
        mut y: f64,
        height: f64,
        floats_end: f64,
        left: f64,
        right: f64,
    ) -> Vec<LineSlot> {
        while y < floats_end && slots.len() < MAX_EXTRAPOLATED_LINES {
            let slot = self.exclusions.line_slot(y, height, left, right, None);
            y += slot.skip + height;
            slots.push(slot);
        }
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(side: FloatSide, left: f64, right: f64, top: f64, bottom: f64) -> Exclusion {
        Exclusion {
            node: NodeId::default(),
            side,
            left,
            right,
            top,
            bottom,
            shape: None,
        }
    }

    #[test]
    fn opposing_floats_release_space_at_the_nearest_bottom() {
        let space = ExclusionSpace {
            list: vec![
                rect(FloatSide::Left, 0., 30., 0., 20.),
                rect(FloatSide::Right, 90., 100., 0., 40.),
            ],
        };
        let at = |w: f64| {
            let o = space.find_opportunity(0., 0., 100., w, 0.);
            (o.top, o.left, o.right)
        };
        assert_eq!(at(45.), (0., 30., 90.));
        assert_eq!(at(65.), (20., 0., 90.));
        assert_eq!(at(115.), (40., 0., 100.));
        assert_eq!(space.clearance_offset(FloatSide::Left), Some(20.));
        assert_eq!(space.clearance_offset(FloatSide::Both), Some(40.));
    }

    #[test]
    fn block_size_sees_floats_that_start_lower() {
        // 30px 高的盒子从 0 开始会碰到 10px 处开始的左浮动。
        let space = ExclusionSpace {
            list: vec![rect(FloatSide::Left, 0., 50., 10., 25.)],
        };
        let o = space.find_opportunity(0., 0., 100., 80., 30.);
        assert_eq!((o.top, o.left), (25., 0.));
        let o = space.find_opportunity(0., 0., 100., 40., 30.);
        assert_eq!((o.top, o.left), (0., 50.));
    }

    #[test]
    fn lines_overflowing_a_narrowed_band_move_below_the_float() {
        let space = ExclusionSpace {
            list: vec![rect(FloatSide::Left, 0., 60., 0., 30.)],
        };
        let fits = space.line_slot(0., 10., 0., 100., Some(35.));
        assert_eq!(fits, LineSlot { offset: 60., width: 40., skip: 0. });
        let pushed = space.line_slot(0., 10., 0., 100., Some(55.));
        assert_eq!(pushed, LineSlot { offset: 0., width: 100., skip: 30. });
        // 浮动在行中间结束：整行都受影响。
        let partial = space.line_slot(25., 10., 0., 100., None);
        assert_eq!(partial.offset, 60.);
    }
}
