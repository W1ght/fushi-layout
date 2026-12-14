//! 顺序填充的等宽列。先得到实际行盒和块流，再按合法断点规划各段，最后按段移动。
//! 列高由外层给定，行内尺寸不随列号变化，跨栏无需重做整形。
//! 断点规则（强制断点、避免断开、孤行寡行）见 docs/pagination.md；
//! 碎片化种类做成参数，原生分页复用同一套规则。
use super::{
    union_rect, Direction, Display, FloatSide, LayoutContext, NodeId, NodeKind, Rect, WritingMode,
};
use crate::style::{BreakBetween, FragmentationKind};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Tracks {
    pub enabled: bool,
    pub lines: BTreeMap<NodeId, Vec<(f64, usize)>>,
    pub fragments: BTreeMap<NodeId, Vec<Rect>>,
}

impl Tracks {
    /// 隐藏的 details 内容和正交子树试排会撤销临时绘制命令。
    /// 同时撤销对应的行号索引，防止将后续复用这些槽位的字形误当成试排内容。
    pub(super) fn rollback(&mut self, retained: usize) {
        if self.enabled {
            self.lines
                .retain(|_, lines| lines.last().is_some_and(|&(_, end)| end <= retained));
        }
    }
}

#[derive(Clone, Copy)]
struct Columns {
    top: f64,
    height: f64,
    step: f64,
    /// 碎片化上下文种类，决定哪些 `break-*` 取值构成强制断点或避免断开。
    kind: FragmentationKind,
}

#[derive(Clone, Copy, Default)]
struct Offset {
    column: usize,
    dy: f64,
}

impl Offset {
    fn advance(&mut self, source_y: f64, cols: Columns) {
        self.column += 1;
        self.dy = cols.top - source_y;
    }
    fn dx(self, cols: Columns) -> f64 {
        self.column as f64 * cols.step
    }
}

/// 当前栏里整块放置、尚可整体回退到下一栏的兄弟（CSS Fragmentation 3 §4.4 规则 2 的回退候选）。
#[derive(Clone, Copy)]
struct Placed {
    id: NodeId,
    offset: Offset,
    source_top: f64,
    /// 它与前一个兄弟之间是否存在 A 类断点（父盒的首个子盒之前没有）。
    breakable: bool,
    /// 该断点上合并后的 `break-*` 取值。
    junction: BreakBetween,
}

impl LayoutContext<'_> {
    pub(super) fn fragment_columns(&mut self) {
        if !self.tracks.enabled {
            return;
        }
        for (&id, style) in self.styles {
            if !style.columns.sequential()
                || style.writing_mode != WritingMode::HorizontalTb
                || !matches!(
                    style.display,
                    Display::Block | Display::ListItem | Display::InlineBlock
                )
                || matches!(style.height, super::LengthOrAuto::Auto)
            {
                continue;
            }
            let Some(&r) = self.box_rects.get(&id) else {
                continue;
            };
            let [pt, pr, pb, pl] = style.padding;
            let [bt, br, bb, bl] = style.border_width;
            let available = r.width - pl - pr - bl - br;
            let height = r.height - pt - pb - bt - bb;
            if available <= 0. || height <= 0. {
                continue;
            }
            let width = style.columns.inline_size(available, style.font_size);
            let step = (width + style.columns.gap_size(available, style.font_size))
                * if style.direction == Direction::Rtl {
                    -1.
                } else {
                    1.
                };
            let cols = Columns {
                top: r.y + pt + bt,
                height,
                step,
                kind: FragmentationKind::Column,
            };
            let mut offset = Offset::default();
            // 首个子盒的 break-before 传播到多栏容器本身，在碎片化根上不再生效（§4.1）。
            if let Some(blocks) = self.column_blocks(id) {
                if blocks.is_empty() {
                    self.fragment_lines(id, cols.top, cols, &mut offset);
                } else {
                    self.fragment_siblings(&blocks, cols, &mut offset);
                }
            }
        }
    }

    // 混合匿名块、浮动及独立格式化上下文不拆开，避免以 DOM 顺序替代实际阅读顺序。
    fn column_blocks(&self, id: NodeId) -> Option<Vec<NodeId>> {
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        let mut blocks = Vec::new();
        let mut inline = false;
        for child in children {
            match &self.dom.node(child).kind {
                NodeKind::Element { .. } if self.style(child).display == Display::None => {}
                NodeKind::Element { .. } if self.style(child).float != FloatSide::None => {
                    return None
                }
                NodeKind::Element { .. } if self.is_block_level(child) => blocks.push(child),
                NodeKind::Element { .. } => inline = true,
                NodeKind::Text(t) if !t.trim().is_empty() => inline = true,
                _ => {}
            }
        }
        if inline && !blocks.is_empty() {
            None
        } else {
            Some(blocks)
        }
    }

    /// 不可在内部断开的盒：嵌套碎片化上下文、正交书写模式、非块容器、网格、替换元素与表格。
    /// 断点值也不跨过它们向上传播。
    fn is_monolithic(&self, id: NodeId) -> bool {
        let style = self.style(id);
        style.columns.active()
            || style.writing_mode != WritingMode::HorizontalTb
            || !matches!(style.display, Display::Block | Display::ListItem)
            || style.grid.active
            || crate::images::is_replaced(self.dom.tag_name(id))
            || self.dom.tag_name(id) == Some("table")
    }

    /// 盒前方断点的有效取值：首个流内块子盒的 `break-before` 传播到父盒（§4.1），
    /// 与父盒自身的取值按优先级合并，流中较后者（子盒）在平级时胜出。
    fn break_before(&self, id: NodeId) -> BreakBetween {
        let own = self.style(id).columns.before;
        if self.is_monolithic(id) {
            return own;
        }
        match self.column_blocks(id).and_then(|b| b.first().copied()) {
            Some(first) => own.join(self.break_before(first)),
            None => own,
        }
    }

    /// 盒后方断点的有效取值：末个流内块子盒的 `break-after` 传播到父盒，父盒自身的取值在流中更晚。
    fn break_after(&self, id: NodeId) -> BreakBetween {
        let own = self.style(id).columns.after;
        if self.is_monolithic(id) {
            return own;
        }
        match self.column_blocks(id).and_then(|b| b.last().copied()) {
            Some(last) => self.break_after(last).join(own),
            None => own,
        }
    }

    /// 子树内部的兄弟之间是否有强制断点。有则即使整盒放得下也必须逐个子盒排。
    fn has_forced_break(&self, id: NodeId, kind: FragmentationKind) -> bool {
        if self.is_monolithic(id) {
            return false;
        }
        let Some(children) = self.column_blocks(id) else {
            return false;
        };
        children.windows(2).any(|w| {
            self.break_after(w[0])
                .join(self.break_before(w[1]))
                .forces(kind)
        }) || children.iter().any(|&c| self.has_forced_break(c, kind))
    }

    /// 盒的首段在当前栏放不下、必须从下一栏开始时返回 true。与 fragment_block /
    /// fragment_lines 的推进条件逐条对应，只做判断不移动任何东西。
    fn starts_in_next(&self, id: NodeId, y: f64, cols: Columns) -> bool {
        let end = cols.top + cols.height;
        // 栏顶总能放下首段，保证推进。
        if y <= cols.top {
            return false;
        }
        if y >= end {
            return true;
        }
        let Some(&r) = self.box_rects.get(&id) else {
            return false;
        };
        let style = self.style(id);
        if self.is_monolithic(id) || style.columns.inside.avoids(cols.kind) {
            return y + r.height > end;
        }
        if y + r.height <= end {
            return false;
        }
        let Some(children) = self.column_blocks(id) else {
            return false;
        };
        if let Some(&first) = children.first() {
            return match self.box_rects.get(&first) {
                Some(&c) => self.starts_in_next(first, y + (c.y - r.y), cols),
                None => false,
            };
        }
        let Some(lines) = self.tracks.lines.get(&id) else {
            return true;
        };
        let count = lines.len() - 1;
        let text_top = y + style.border_width[0] + style.padding[0];
        let mut stop = 0;
        while stop < count && text_top + lines[stop + 1].0 <= end {
            stop += 1;
        }
        if stop == count {
            return false;
        }
        let (orphan, widow) = (style.orphans as usize, style.widows as usize);
        if count - stop < widow && count.saturating_sub(widow) >= orphan {
            stop = count - widow;
        }
        (stop < orphan || count - stop < widow) && text_top + lines[0].0 > cols.top
    }

    /// 依次排一组块级兄弟，处理兄弟之间的 A 类断点（§4.1、§4.4）。
    fn fragment_siblings(&mut self, children: &[NodeId], cols: Columns, pos: &mut Offset) {
        let mut placed: Vec<Placed> = Vec::new();
        let mut prev: Option<NodeId> = None;
        for (index, &child) in children.iter().enumerate() {
            let junction = prev.map_or(BreakBetween::Auto, |p| {
                self.break_after(p).join(self.break_before(child))
            });
            let forced = junction.forces(cols.kind);
            if forced {
                placed.clear();
            } else if junction.avoids(cols.kind) {
                self.avoid_break_before(child, &mut placed, cols, pos);
            }
            prev = Some(child);
            let Some(source_top) = self.box_rects.get(&child).map(|r| r.y) else {
                continue;
            };
            let whole = self.fragment_block(child, cols, pos, forced);
            if !whole {
                // 已经分段的兄弟不再整体回退。
                placed.clear();
                continue;
            }
            if placed.last().is_some_and(|p| p.offset.column != pos.column) {
                placed.clear();
            }
            placed.push(Placed {
                id: child,
                offset: *pos,
                source_top,
                breakable: index > 0,
                junction,
            });
        }
    }

    /// `child` 与前一个兄弟之间要求避免断开，而 `child` 的首段在当前栏又放不下：
    /// 往回找最近一个允许断开的兄弟间断点，把其后整块放置的兄弟一起移到下一栏
    /// （§4.4 规则 2，Blink 以「断点吸引力」挑选最靠后的完美断点）。
    /// 找不到时按规则 4 放宽避免断开，原地断开。
    fn avoid_break_before(
        &mut self,
        child: NodeId,
        placed: &mut Vec<Placed>,
        cols: Columns,
        pos: &mut Offset,
    ) {
        let Some(&r) = self.box_rects.get(&child) else {
            return;
        };
        if !self.starts_in_next(child, r.y + pos.dy, cols) {
            return;
        }
        let mut k = placed.len();
        while k > 0 {
            let p = placed[k - 1];
            if p.offset.column != pos.column || p.source_top + p.offset.dy <= cols.top {
                // 回到栏顶或跨栏都没有找到可用断点；栏顶断开不能保证推进。
                return;
            }
            if !p.breakable {
                return;
            }
            if !p.junction.avoids(cols.kind) {
                break;
            }
            k -= 1;
        }
        if k == 0 {
            return;
        }
        let from = placed[k - 1];
        let mut next = from.offset;
        next.advance(from.source_top, cols);
        for p in &mut placed[k - 1..] {
            let dx = next.dx(cols) - p.offset.dx(cols);
            let dy = next.dy - p.offset.dy;
            if dx != 0. {
                self.shift_subtree_x(p.id, dx);
            }
            if dy != 0. {
                self.shift_subtree_y(p.id, dy);
            }
            p.offset = next;
        }
        *pos = next;
        placed.drain(..k - 1);
    }

    /// 排一个块级盒。`forced` 表示它前面是强制断点。整块放置（未分段）时返回 true。
    fn fragment_block(
        &mut self,
        id: NodeId,
        cols: Columns,
        pos: &mut Offset,
        forced: bool,
    ) -> bool {
        let Some(&r) = self.box_rects.get(&id) else {
            return false;
        };
        let atom = self.is_monolithic(id);
        let style = self.style(id);
        let avoid = style.columns.inside.avoids(cols.kind);
        let margin_top = style.margin[0];
        let text_top = r.y + style.border_width[0] + style.padding[0];
        let mut y = r.y + pos.dy;
        let end = cols.top + cols.height;
        if forced {
            // §5.2：强制断点之前的外边距截断，之后的外边距保留。
            pos.advance(r.y - margin_top, cols);
            y = r.y + pos.dy;
        } else if y > cols.top && (y >= end || ((avoid || atom) && y + r.height > end)) {
            // avoid 优先移到下一列；若独占一列仍放不下，允许在内部断开。
            pos.advance(r.y, cols);
            y = cols.top;
        }
        let inner_forced = !atom && self.has_forced_break(id, cols.kind);
        if atom || (y + r.height <= end && !inner_forced) {
            self.move_column_box(id, *pos, cols);
            return true;
        }
        let Some(children) = self.column_blocks(id) else {
            self.move_column_box(id, *pos, cols);
            return true;
        };
        let mut first = *pos;
        if children.is_empty() {
            if !self.tracks.lines.contains_key(&id) {
                if y > cols.top {
                    pos.advance(r.y, cols);
                }
                self.move_column_box(id, *pos, cols);
                return true;
            }
            first = self.fragment_lines(id, text_top, cols, pos);
        } else {
            self.fragment_siblings(&children, cols, pos);
        }
        let mut fragments = Vec::new();
        for index in first.column..=pos.column {
            let top = if index == first.column {
                r.y + first.dy
            } else {
                cols.top
            };
            let bottom = if index == pos.column {
                r.y + r.height + pos.dy
            } else {
                end
            };
            fragments.push(Rect {
                x: r.x + cols.step * index as f64,
                y: top,
                width: r.width,
                height: libm::fmax(bottom - top, 0.),
            });
        }
        self.box_rects
            .insert(id, fragments.iter().copied().reduce(union_rect).unwrap());
        if fragments.len() > 1 {
            self.tracks.fragments.insert(id, fragments);
        }
        false
    }

    fn move_column_box(&mut self, id: NodeId, pos: Offset, cols: Columns) {
        if pos.column == 0 {
            return;
        }
        self.shift_subtree_x(id, pos.dx(cols));
        self.shift_subtree_y(id, pos.dy);
    }

    fn fragment_lines(&mut self, id: NodeId, top: f64, cols: Columns, pos: &mut Offset) -> Offset {
        let Some(lines) = self.tracks.lines.remove(&id) else {
            return *pos;
        };
        let count = lines.len() - 1;
        let mut start = 0;
        let mut shifts = Vec::with_capacity(count);
        let orphan = self.style(id).orphans as usize;
        let widow = self.style(id).widows as usize;
        while start < count {
            let mut stop = start;
            while stop < count && top + lines[stop + 1].0 + pos.dy <= cols.top + cols.height {
                stop += 1;
            }
            if stop < count {
                if count - stop < widow
                    && count.saturating_sub(widow) >= start.saturating_add(orphan)
                {
                    stop = count - widow;
                }
                if (stop - start < orphan || count - stop < widow)
                    && top + lines[start].0 + pos.dy > cols.top
                {
                    pos.advance(top + lines[start].0, cols);
                    continue;
                }
                stop = stop.max(start + 1);
            }
            self.display_items
                .translate_lines(lines[start].1..lines[stop].1, pos.dx(cols), pos.dy);
            shifts.resize(stop, *pos);
            start = stop;
            if start < count {
                pos.advance(top + lines[start].0, cols);
            }
        }
        if shifts.is_empty() {
            return *pos;
        }
        let shift_at = |y: f64| {
            let i = lines
                .partition_point(|(v, _)| top + v <= y)
                .saturating_sub(1)
                .min(count - 1);
            shifts[i]
        };
        self.move_inline_fragments(id, cols, &shift_at);
        shifts[0]
    }

    fn move_inline_fragments(&mut self, id: NodeId, cols: Columns, shift: &impl Fn(f64) -> Offset) {
        for child in self.dom.node(id).children.clone() {
            if self.is_out_of_flow(child) {
                continue;
            }
            match self.dom.node(child).kind {
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get_mut(&child) {
                        for rect in tc.rects.iter_mut().flatten() {
                            let pos = shift(rect.y + rect.height / 2.);
                            rect.x += pos.dx(cols);
                            rect.y += pos.dy;
                        }
                    }
                }
                NodeKind::Element { .. } => {
                    if let Some(r) = self.box_rects.get(&child).copied() {
                        let pos = shift(r.y + r.height / 2.);
                        if matches!(
                            self.style(child).display,
                            Display::InlineBlock | Display::InlineFlex
                        ) {
                            self.move_column_box(child, pos, cols);
                            continue;
                        }
                        // 跨行的行内盒可以落在不同的栏，不能整盒跟随中线所在的栏。
                        if let Some(parts) = self.tracks.fragments.get_mut(&child) {
                            for part in parts {
                                let offset = shift(part.y + part.height / 2.);
                                part.x += offset.dx(cols);
                                part.y += offset.dy;
                            }
                        }
                        self.box_rects.insert(
                            child,
                            Rect {
                                x: r.x + pos.dx(cols),
                                y: r.y + pos.dy,
                                ..r
                            },
                        );
                    }
                    self.move_inline_fragments(child, cols, shift);
                }
                _ => {}
            }
        }
    }
}
