//! 顺序填充的等宽列。先得到实际行盒和块流，再按合法断点规划各段，最后按段移动。
//! 列高由外层给定，行内尺寸不随列号变化，跨栏无需重做整形。
use super::{
    union_rect, Direction, Display, FloatSide, LayoutContext, NodeId, NodeKind, Rect, WritingMode,
};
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

/// 见 [`LayoutContext::column_content`]。
enum ColumnContent {
    Blocks(Vec<NodeId>),
    Lines { floats: Vec<NodeId> },
}

#[derive(Clone, Copy)]
struct Columns {
    top: f64,
    height: f64,
    step: f64,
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
            };
            let mut offset = Offset::default();
            match self.column_content(id) {
                Some(ColumnContent::Blocks(blocks)) if !blocks.is_empty() => {
                    self.fragment_blocks(&blocks, cols, &mut offset);
                }
                Some(ColumnContent::Blocks(_)) => {
                    self.fragment_lines(id, cols.top, cols, &mut offset, &[]);
                }
                Some(ColumnContent::Lines { floats }) => {
                    self.fragment_lines(id, cols.top, cols, &mut offset, &floats);
                }
                None => {}
            }
        }
    }

    /// 容器在分栏中的拆分方式。块级子盒（含浮动）按块向位置排序，保持实际阅读顺序；
    /// 一段连续的行内内容旁边只有浮动时，按行拆分并让浮动随其顶边所在的行移动。
    /// 行内内容被块级子盒隔成多段时不拆开（各段的行号索引共用同一容器）。
    fn column_content(&self, id: NodeId) -> Option<ColumnContent> {
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        let mut blocks = Vec::new();
        let mut floats = Vec::new();
        let mut nested = Vec::new();
        let mut inline_runs = 0;
        let mut in_run = false;
        for child in children {
            match &self.dom.node(child).kind {
                NodeKind::Element { .. } if self.style(child).display == Display::None => {}
                NodeKind::Element { .. } if self.is_out_of_flow(child) => {}
                NodeKind::Element { .. } if self.style(child).float != FloatSide::None => {
                    floats.push(child);
                    blocks.push(child);
                }
                NodeKind::Element { .. } if self.is_block_level(child) => {
                    blocks.push(child);
                    in_run = false;
                }
                NodeKind::Element { .. } => {
                    inline_runs += usize::from(!in_run);
                    in_run = true;
                    // 行内元素里的浮动同样是这段行内内容的浮动（行内浮动不拆开行内元素）。
                    self.collect_nested_floats(child, &mut nested);
                }
                NodeKind::Text(t) if !t.trim().is_empty() => {
                    inline_runs += usize::from(!in_run);
                    in_run = true;
                }
                _ => {}
            }
        }
        if inline_runs == 0 {
            // 浮动与后续块可能并排：按边框盒顶排序，同高时保持 DOM 顺序。
            blocks.sort_by(|a, b| {
                let y = |n: &NodeId| self.box_rects.get(n).map_or(0., |r| r.y);
                y(a).total_cmp(&y(b))
            });
            Some(ColumnContent::Blocks(blocks))
        } else if inline_runs == 1 && blocks.len() == floats.len() {
            floats.extend(nested);
            Some(ColumnContent::Lines { floats })
        } else {
            None
        }
    }

    /// 不可在内部断开的盒子（Blink `IsMonolithic` 的对应子集）：替换元素、嵌套分栏、正交流、
    /// 弹性 / 网格 / 表格等本引擎不做内部分片的格式化上下文。浮动本身可以拆分。
    pub(super) fn is_monolithic(&self, id: NodeId) -> bool {
        let style = self.style(id);
        style.columns.active()
            || style.writing_mode != WritingMode::HorizontalTb
            || !matches!(style.display, Display::Block | Display::ListItem)
            || style.grid.active
            || crate::images::is_replaced(self.dom.tag_name(id))
            || self.dom.tag_name(id) == Some("table")
    }

    /// 依次分片一组块级子盒。浮动是平行流（Blink 的 parallel flow）：它从自己的位置起
    /// 单独分片，不推进其后普通流内容的栏号，旁边的块仍留在原栏。
    fn fragment_blocks(&mut self, blocks: &[NodeId], cols: Columns, pos: &mut Offset) {
        for &child in blocks {
            if self.style(child).float != FloatSide::None {
                let mut parallel = *pos;
                self.fragment_block(child, cols, &mut parallel);
            } else {
                self.fragment_block(child, cols, pos);
            }
        }
    }

    /// 行内元素后代中的浮动（不进入块级子盒与其他浮动内部）。
    fn collect_nested_floats(&self, id: NodeId, out: &mut Vec<NodeId>) {
        for &child in &self.dom.node(id).children {
            if !matches!(self.dom.node(child).kind, NodeKind::Element { .. })
                || self.is_out_of_flow(child)
            {
                continue;
            }
            if self.is_float_box(child) {
                out.push(child);
            } else if self.style(child).display == Display::Inline {
                self.collect_nested_floats(child, out);
            }
        }
    }

    fn fragment_block(&mut self, id: NodeId, cols: Columns, pos: &mut Offset) {
        let Some(&r) = self.box_rects.get(&id) else {
            return;
        };
        // 不可拆分的盒子（含不可拆分的浮动）放不下时整体移到下一栏；可拆分的浮动与普通块
        // 一样在内部断开，续到下一栏的栏顶（Blink 对浮动的块分片）。浮动在排版期已按栏
        // 断在不可拆分浮动之前（见 floats.rs 的 `place_float_in_flow`），旁边的行按全宽排版。
        let atom = self.is_monolithic(id);
        let style = self.style(id);
        let mut y = r.y + pos.dy;
        let end = cols.top + cols.height;
        // avoid 优先移到下一列；若独占一列仍放不下，允许在内部断开。
        if y > cols.top && (y >= end || ((style.columns.avoid || atom) && y + r.height > end)) {
            pos.advance(r.y, cols);
            y = cols.top;
        }
        if atom || y + r.height <= end {
            self.move_column_box(id, *pos, cols);
            return;
        }
        let Some(content) = self.column_content(id) else {
            self.move_column_box(id, *pos, cols);
            return;
        };
        let (children, floats) = match content {
            ColumnContent::Blocks(blocks) => (blocks, Vec::new()),
            ColumnContent::Lines { floats } => (Vec::new(), floats),
        };
        let mut first = *pos;
        if children.is_empty() {
            let text_top = r.y + style.border_width[0] + style.padding[0];
            if !self.tracks.lines.contains_key(&id) {
                if y > cols.top {
                    pos.advance(r.y, cols);
                }
                self.move_column_box(id, *pos, cols);
                return;
            }
            first = self.fragment_lines(id, text_top, cols, pos, &floats);
        } else {
            self.fragment_blocks(&children, cols, pos);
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
                height: (bottom - top).max(0.),
            });
        }
        self.box_rects
            .insert(id, fragments.iter().copied().reduce(union_rect).unwrap());
        if fragments.len() > 1 {
            self.tracks.fragments.insert(id, fragments);
        }
    }

    fn move_column_box(&mut self, id: NodeId, pos: Offset, cols: Columns) {
        if pos.column == 0 {
            return;
        }
        self.shift_subtree_x(id, pos.dx(cols));
        self.shift_subtree_y(id, pos.dy);
    }

    /// 按行拆分一段行内内容。`floats` 是这段内容旁边的浮动：每个浮动锚定在顶边所在的行，
    /// 浮动在当前栏放不下（且不在栏顶）时，栏在锚定行之前断开，浮动与其后的行一起进入下一栏。
    fn fragment_lines(
        &mut self,
        id: NodeId,
        top: f64,
        cols: Columns,
        pos: &mut Offset,
        floats: &[NodeId],
    ) -> Offset {
        let Some(lines) = self.tracks.lines.remove(&id) else {
            for &f in floats {
                self.move_column_box(f, *pos, cols);
            }
            return *pos;
        };
        let count = lines.len() - 1;
        // (浮动, 锚定行, 顶边, 底边, 不可拆分)
        let anchored: Vec<(NodeId, usize, f64, f64, bool)> = floats
            .iter()
            .filter_map(|&f| self.box_rects.get(&f).map(|r| (f, r.y, r.y + r.height)))
            .map(|(f, ft, fb)| {
                let k = lines
                    .partition_point(|(v, _)| top + v < ft - 1e-6)
                    .min(count);
                (f, k, ft, fb, self.is_monolithic(f))
            })
            .collect();
        let mut start = 0;
        let mut shifts = Vec::with_capacity(count);
        let orphan = self.style(id).orphans as usize;
        let widow = self.style(id).widows as usize;
        while start < count {
            let mut stop = start;
            while stop < count && top + lines[stop + 1].0 + pos.dy <= cols.top + cols.height {
                stop += 1;
            }
            // 锚定在本段内、却在本栏放不下的不可拆分浮动：在它的锚定行之前断开。
            // 可拆分的浮动不强制断开，它在内部断到下一栏。
            let end = cols.top + cols.height;
            if let Some(k) = anchored
                .iter()
                .filter(|&&(_, k, ft, fb, mono)| {
                    mono && k >= start
                        && k < stop
                        && fb + pos.dy > end
                        && ft + pos.dy > cols.top + 1e-5
                })
                .map(|&(_, k, _, _, _)| k)
                .min()
            {
                if k > start {
                    stop = k;
                } else {
                    pos.advance(top + lines[start].0, cols);
                    continue;
                }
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
            for &f in floats {
                let mut parallel = *pos;
                self.fragment_block(f, cols, &mut parallel);
            }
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
        // 浮动随锚定行所在的栏移动；锚定在末行之后的浮动跟随最后一栏。可拆分的浮动
        // 从那里起作为平行流单独分片，越过栏底的部分续到下一栏。
        for &(f, k, _, _, _) in &anchored {
            let mut offset = shifts.get(k).copied().unwrap_or(*pos);
            self.fragment_block(f, cols, &mut offset);
        }
        shifts[0]
    }

    fn move_inline_fragments(&mut self, id: NodeId, cols: Columns, shift: &impl Fn(f64) -> Offset) {
        for child in self.dom.node(id).children.clone() {
            // 浮动由 fragment_lines 按锚定行整体移动。
            if self.is_out_of_flow(child) || self.is_float_box(child) {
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
