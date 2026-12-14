//! 横排网格：按顺序自动放置，每个流内项目占一格，列尺寸由跨行的内在贡献决定。
use super::{
    floor_layout_unit, snap_layout_unit, AlignItems, ComputedStyle, Direction, FlexItem,
    FlexItemKind, LayoutContext, LengthOrAuto, NodeId,
};
use crate::style::grid_style::Track;
use crate::style::JustifyContent;

#[derive(Default, Clone, Copy)]
struct Column {
    min: f64,
    preferred: f64,
    factor: f64,
    auto: bool,
}

fn sizes(columns: &[Column], available: f64) -> Vec<f64> {
    let mut widths: Vec<_> = columns.iter().map(|c| c.min).collect();
    let mut free = available - widths.iter().sum::<f64>();
    // 先让有上限的内在轨道按等量增长。达到上限的轨道不再参与分配。
    let mut pending: Vec<_> = (0..columns.len())
        .filter(|&i| columns[i].preferred > widths[i])
        .collect();
    while free > 0. && !pending.is_empty() {
        let share = free / pending.len() as f64;
        pending.retain(|&i| {
            let room = columns[i].preferred - widths[i];
            let extra = room.min(share);
            widths[i] += extra;
            free -= extra;
            room > share
        });
        if pending.is_empty() || free < 1e-8 {
            break;
        }
    }
    // 低于最小贡献的 fr 列先固定，再以可用余量重新计算每一份的宽度。
    let mut flex: Vec<_> = (0..columns.len())
        .filter(|&i| columns[i].factor > 0.)
        .collect();
    if !flex.is_empty() {
        while !flex.is_empty() {
            let weight = flex.iter().map(|&i| columns[i].factor).sum::<f64>().max(1.);
            let space = free + flex.iter().map(|&i| widths[i]).sum::<f64>();
            let unit = space / weight;
            let n = flex.len();
            flex.retain(|&i| unit * columns[i].factor >= widths[i]);
            if flex.len() == n {
                // Blink 的 fr 份额以 1/64 px 为单位用单精度计算。每条轨道先取整数部分，
                // 再把小数余量留给下一条参与分配的轨道；不能四舍五入累计网格线。
                // https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/layout/grid/grid_track_sizing_algorithm.cc
                let fraction = (space * 64.) as f32 / weight as f32;
                let mut carry = 0_f32;
                for &i in &flex {
                    let share = fraction * columns[i].factor as f32 + carry;
                    if share.is_finite() {
                        let raw = (share + f32::EPSILON).floor();
                        let width = f64::from(raw) / 64.;
                        if width >= widths[i] {
                            widths[i] = width;
                            carry = (share - raw).max(0.);
                        }
                    } else {
                        widths[i] = floor_layout_unit(unit * columns[i].factor);
                    }
                }
                break;
            }
        }
    } else if free > 0. {
        // auto 轨道在剩余轨道之间均分尚未分配的整数 LayoutUnit。
        let mut auto = columns.iter().filter(|c| c.auto).count();
        for (size, col) in widths.iter_mut().zip(columns) {
            if col.auto {
                let share = floor_layout_unit(free / auto as f64);
                *size += share;
                free -= share;
                auto -= 1;
            }
        }
    }
    // 内在轨道增长可能留下分数，按其网格线量化。fr 轨道此时已经是整数 LayoutUnit。
    let mut offset = 0.;
    for w in &mut widths {
        let start = snap_layout_unit(offset);
        offset += *w;
        *w = snap_layout_unit(offset) - start;
    }
    widths
}

/// 网格列的 `justify-content`：返回（首列起点偏移, 每列之间追加的间距）。
///
/// 原先与弹性布局共用 `LayoutContext::justify_offsets`；弹性布局改用 `ContentAlign` 后该函数被删，
/// 这里按原语义保留给网格。`start / flex-start` 同为起点，`end / flex-end` 同为终点，
/// `left / right` 按行内方向折算。
fn justify_offsets(style: &ComputedStyle, free: f64, count: usize) -> (f64, f64) {
    let n = count as f64;
    // 居中是 LayoutUnit 的有符号整数除法，奇数个最小单位时余数留在末端。
    let center = (free * 32.).trunc() / 64.;
    let ltr = style.direction == Direction::Ltr;
    match style.justify_content {
        JustifyContent::FlexStart | JustifyContent::Start => (0.0, 0.0),
        JustifyContent::FlexEnd | JustifyContent::End => (free, 0.0),
        JustifyContent::Left => (if ltr { 0.0 } else { free }, 0.0),
        JustifyContent::Right => (if ltr { free } else { 0.0 }, 0.0),
        JustifyContent::Center => (center, 0.0),
        JustifyContent::SpaceBetween => {
            if free <= 0.0 || count < 2 {
                (0.0, 0.0)
            } else {
                (0.0, free / (n - 1.0))
            }
        }
        JustifyContent::SpaceAround => {
            if free <= 0.0 {
                (center, 0.0)
            } else {
                (free / n / 2.0, free / n)
            }
        }
        JustifyContent::SpaceEvenly => {
            if free <= 0.0 {
                (center, 0.0)
            } else {
                (free / (n + 1.0), free / (n + 1.0))
            }
        }
    }
}

impl LayoutContext<'_> {
    fn grid_columns(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &[FlexItem],
        available: Option<f64>,
    ) -> Vec<Column> {
        let tracks = &style.grid.columns;
        let n = tracks.len().max(1);
        let mut columns = vec![Column::default(); n];
        for (i, item) in items.iter().enumerate() {
            let c = &mut columns[i % n];
            let (mn, mx) = match &item.kind {
                FlexItemKind::Element(child) => self.outer_intrinsic_contribution(*child),
                FlexItemKind::Anonymous(nodes) => self.inline_intrinsic(id, nodes),
            };
            c.min = c.min.max(mn);
            c.preferred = c.preferred.max(mx);
        }
        for (i, c) in columns.iter_mut().enumerate() {
            match tracks.get(i).copied().unwrap_or(Track::Auto) {
                Track::Auto => c.auto = true,
                Track::MinContent => c.preferred = c.min,
                Track::MaxContent => c.min = c.preferred,
                Track::Px(v) => {
                    c.min = floor_layout_unit(v);
                    c.preferred = c.min;
                }
                Track::Percent(v) => {
                    if let Some(width) = available {
                        c.min = floor_layout_unit(v * width);
                        c.preferred = c.min;
                    }
                }
                Track::Fraction { factor, min } => {
                    if let Some(min) = min {
                        c.min = floor_layout_unit(min);
                    }
                    c.factor = factor;
                    if available.is_some() {
                        c.preferred = c.min;
                    }
                }
            }
        }
        columns
    }

    pub(super) fn intrinsic_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        children: &[NodeId],
    ) -> (f64, f64) {
        let items = self.flex_items(children);
        let columns = self.grid_columns(id, style, &items, None);
        let gaps = style.gap * (columns.len() - 1) as f64;
        let unit = columns
            .iter()
            .filter(|c| c.factor > 0.)
            .map(|c| c.preferred / c.factor.max(1.))
            .fold(0., f64::max);
        let min = columns.iter().map(|c| c.min).sum::<f64>();
        let max = columns
            .iter()
            .map(|c| c.preferred.max(c.factor * unit))
            .sum::<f64>();
        (min + gaps, max + gaps)
    }

    pub(super) fn layout_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &mut [FlexItem],
        origin: (f64, f64),
        available: f64,
        height: Option<f64>,
    ) -> (f64, Option<f64>) {
        let (x, y) = origin;
        let columns = self.grid_columns(id, style, items, Some(available));
        let n = columns.len();
        let gaps = style.gap * (n - 1) as f64;
        let widths = sizes(&columns, available - gaps);
        let free = available - gaps - widths.iter().sum::<f64>();
        let (start, extra) = justify_offsets(style, free, n);
        let rows = items.len().div_ceil(n);
        let mut heights = vec![0f64; rows];
        let mut baselines = vec![0f64; rows];
        let mut pos = Vec::with_capacity(items.len());
        for (row, group) in items.chunks_mut(n).enumerate() {
            let mut cursor = start;
            let mut descent = 0f64;
            for (item, &width) in group.iter_mut().zip(&widths) {
                let (m, ma, hp, _) = self.flex_item_mbp(item);
                let mut size = (width - m[1] - m[3] - hp).max(0.);
                if let FlexItemKind::Element(c) = item.kind {
                    let s = self.style(c);
                    if let Some(px) = self.resolve_length_raw(s.width, Some(width)) {
                        size = Self::to_content_size(px, hp, s.box_sizing);
                    }
                    size = self.clamp_content_width(size, s, width, hp);
                }
                let rem = width - size - hp - m[1] - m[3];
                let left = if ma[1] && ma[3] {
                    rem.max(0.) / 2.
                } else if ma[3] || (style.direction == Direction::Rtl && !ma[1]) {
                    rem
                } else {
                    0.
                };
                let ix = if style.direction == Direction::Rtl {
                    x + available - cursor - width
                } else {
                    x + cursor
                };
                let ix = snap_layout_unit(ix + left);
                pos.push(ix);
                let first = self.display_items.len();
                let (h, base) = self.layout_flex_item_at(id, item, ix, y, size);
                item.paint_range = first..self.display_items.len();
                item.border_cross = h;
                item.target = size;
                item.baseline = base;
                heights[row] = heights[row].max(h + m[0] + m[2]);
                if self.item_align(style, item) == AlignItems::Baseline {
                    baselines[row] = baselines[row].max(base.unwrap_or(h) + m[0]);
                    descent = descent.max(h - base.unwrap_or(h) + m[2]);
                    heights[row] = heights[row].max(baselines[row] + descent);
                }
                cursor += width + style.gap + extra;
            }
        }
        let h = heights.iter().sum::<f64>() + style.row_gap * rows.saturating_sub(1) as f64;
        let extra = (height.unwrap_or(h) - h).max(0.) / rows.max(1) as f64;
        let mut offset = 0.;
        let mut first = None;
        for (row, group) in items.chunks(n).enumerate() {
            let row_h = heights[row] + extra;
            for (col, item) in group.iter().enumerate() {
                let (m, ma, _, vp) = self.flex_item_mbp(item);
                let rem = row_h - m[0] - m[2] - item.border_cross;
                let baseline = item.baseline.unwrap_or(item.border_cross);
                let align = self.item_align(style, item);
                let delta = if ma[0] && ma[2] {
                    rem / 2.
                } else if ma[0] {
                    rem
                } else if ma[2] {
                    0.
                } else {
                    match align {
                        AlignItems::Center => floor_layout_unit(rem / 2.),
                        AlignItems::FlexEnd => rem,
                        AlignItems::Baseline => baselines[row] - baseline - m[0],
                        _ => 0.,
                    }
                };
                if row == 0 && col == 0 {
                    first = Some(m[0] + baseline + delta);
                }
                let dy = snap_layout_unit(offset + delta);
                if let FlexItemKind::Element(c) = item.kind {
                    let cs = self.style(c);
                    if !ma[0]
                        && !ma[2]
                        && align == AlignItems::Stretch
                        && rem > 0.
                        && matches!(cs.height, LengthOrAuto::Auto)
                        && !crate::images::is_replaced(self.dom.tag_name(c))
                    {
                        let target = self.clamp_content_height(
                            (row_h - m[0] - m[2] - vp).max(0.),
                            cs,
                            None,
                            vp,
                        );
                        if self.dom.tag_name(c) == Some("button")
                            || cs.grid.active
                            || matches!(
                                cs.display,
                                super::Display::Flex | super::Display::InlineFlex
                            )
                        {
                            self.display_items.discard(item.paint_range.clone());
                            self.height_override.insert(c, target);
                            self.layout_flex_item_at(
                                id,
                                item,
                                pos[row * n + col],
                                y + dy,
                                item.target,
                            );
                            self.height_override.remove(&c);
                            continue;
                        }
                        if let Some(rect) = self.box_rects.get_mut(&c) {
                            rect.height = snap_layout_unit(target + vp);
                        }
                    }
                }
                if dy != 0. {
                    self.shift_nodes_y(&item.nodes(), dy);
                }
            }
            offset += row_h + style.row_gap;
        }
        (h, first)
    }
}
