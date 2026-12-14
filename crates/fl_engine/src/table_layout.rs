//! CSS Tables 的水平自动布局：列约束、跨列分配、标题与行组。
use super::{
    ceil_layout_unit, floor_layout_unit, snap_layout_unit, BlockResult, Direction, Display,
    LayoutContext, MarginStrut, NodeId, Rect,
};
use crate::style::TableRole as Role;

#[derive(Clone, Copy)]
struct Cell {
    id: NodeId,
    column: usize,
    span: usize,
    rows: usize,
}
struct Row {
    id: NodeId,
    group: Option<NodeId>,
    cells: Vec<Cell>,
}
struct Table {
    rows: Vec<Row>,
    captions: Vec<NodeId>,
    min: Vec<f64>,
    max: Vec<f64>,
    edges: [f64; 4],
    gap: [f64; 2],
    min_outer: f64,
    max_outer: f64,
}

// 均分或按可增长量加权，LayoutUnit 截断后的余量给最后一个可增长的列。
fn grow(values: &mut [f64], target: f64, weights: &[f64]) {
    let extra = target - values.iter().sum::<f64>();
    if extra <= 0. || values.is_empty() {
        return;
    }
    let total = weights.iter().sum::<f64>();
    let count = values.len() as f64;
    let last = weights
        .iter()
        .rposition(|&w| w > 0.)
        .unwrap_or(values.len() - 1);
    let mut left = extra;
    for (i, v) in values.iter_mut().enumerate().take(last + 1) {
        let w = if total > 0. {
            weights[i] / total
        } else {
            1. / count
        };
        let delta = if i == last {
            left
        } else {
            floor_layout_unit(w * extra)
        };
        *v += delta;
        left -= delta;
    }
}
fn horizontal(a: [f64; 4]) -> f64 {
    a[1] + a[3]
}
fn vertical(a: [f64; 4]) -> f64 {
    a[0] + a[2]
}

impl LayoutContext<'_> {
    pub(super) fn table_children(&self, id: NodeId) -> Vec<(NodeId, Role)> {
        self.dom
            .node(id)
            .children
            .iter()
            .filter_map(|&c| {
                let style = self.styles.get(&c)?;
                (style.display != Display::None && !style.position.out_of_flow())
                    .then_some((c, style.table.role))
            })
            .collect()
    }

    fn table_data(&mut self, id: NodeId) -> Table {
        let style = self.style(id).clone();
        let collapsed = style.table.collapse;
        let gap = if collapsed {
            [0.; 2]
        } else {
            style.table.spacing
        };
        let mut captions = Vec::new();
        let mut raw_rows = Vec::new();
        let mut children = self.table_children(id);
        children.sort_by_key(|(_, r)| match r {
            Role::Header => 0,
            Role::Footer => 2,
            _ => 1,
        });
        for (child, role) in children {
            match role {
                Role::Caption => captions.push(child),
                Role::Row => raw_rows.push((child, None)),
                Role::Header | Role::Group | Role::Footer => {
                    for (row, _) in self
                        .table_children(child)
                        .into_iter()
                        .filter(|(_, r)| *r == Role::Row)
                    {
                        raw_rows.push((row, Some(child)));
                    }
                }
                _ => {}
            }
        }
        let mut n = 0;
        // HTML 的 rowspan=0 延伸至当前行组末尾，不能穿透下一行组。
        let mut ends = vec![0; raw_rows.len()];
        for i in (0..raw_rows.len()).rev() {
            ends[i] = if i + 1 < raw_rows.len() && raw_rows[i].1 == raw_rows[i + 1].1 {
                ends[i + 1]
            } else {
                i + 1
            };
        }
        let mut occupied = Vec::<usize>::new();
        let rows: Vec<Row> = raw_rows
            .into_iter()
            .enumerate()
            .map(|(index, (row, group))| {
                let mut cells = vec![];
                let mut column = 0;
                for (cell, _) in self
                    .table_children(row)
                    .into_iter()
                    .filter(|(_, r)| *r == Role::Cell)
                {
                    let span = self
                        .dom
                        .attr(cell, "colspan")
                        .and_then(|s| s.trim().parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, 1000);
                    while occupied.get(column).is_some_and(|end| *end > index) {
                        column += 1;
                    }
                    let requested = self
                        .dom
                        .attr(cell, "rowspan")
                        .and_then(|s| s.trim().parse::<usize>().ok())
                        .unwrap_or(1);
                    let rows = if requested == 0 {
                        ends[index] - index
                    } else {
                        requested.min(65534).min(ends[index] - index)
                    };
                    if rows > 1 {
                        if occupied.len() < column + span {
                            occupied.resize(column + span, 0);
                        }
                        occupied[column..column + span].fill(index + rows);
                    }
                    cells.push(Cell {
                        rows,
                        id: cell,
                        column,
                        span,
                    });
                    column += span;
                }
                n = n.max(column);
                Row {
                    id: row,
                    group,
                    cells,
                }
            })
            .collect();
        let mut min = vec![0.0f64; n];
        let mut max = min.clone();
        let mut edges = style.border_width;
        if collapsed {
            edges = edges.map(|v| v * 0.5);
        } else {
            for (e, p) in edges.iter_mut().zip(style.padding) {
                *e += p;
            }
        }
        let mut constraints = vec![];
        for (i, row) in rows.iter().enumerate() {
            for cell in &row.cells {
                let cs = self.style(cell.id).clone();
                let border = cs.border_width.map(|b| if collapsed { b * 0.5 } else { b });
                if collapsed {
                    for (j, outer) in [
                        i == 0,
                        cell.column + cell.span == n,
                        i + cell.rows == rows.len(),
                        cell.column == 0,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if outer {
                            edges[j] = edges[j].max(border[j]);
                        }
                    }
                }
                let padding = horizontal(cs.padding) + horizontal(border);
                let (mi, ma) = self.intrinsic_widths(cell.id);
                let preferred = self
                    .resolve_length_raw(cs.width, None)
                    .map_or(0., |w| Self::to_content_size(w, padding, cs.box_sizing));
                let lower = ceil_layout_unit(mi.max(preferred)) + padding;
                let upper = ceil_layout_unit(ma.max(preferred)) + padding;
                if cell.span == 1 {
                    min[cell.column] = min[cell.column].max(lower);
                    max[cell.column] = max[cell.column].max(upper);
                } else {
                    constraints.push((*cell, lower, upper));
                }
            }
        }
        constraints.sort_by_key(|(c, _, _)| c.span);
        for (cell, lo, hi) in constraints {
            let range = cell.column..cell.column + cell.span;
            let cols = &mut min[range.clone()];
            let pref = &mut max[range];
            let gaps = gap[0] * (cell.span - 1) as f64;
            grow(cols, lo - gaps, pref);
            for (p, m) in pref.iter_mut().zip(cols.iter()) {
                *p = p.max(*m);
            }
            // 已达最大约束时不分配临时向量。超出时按列既有的最大宽度成比例增长。
            if hi - gaps > pref.iter().sum::<f64>() {
                let weights = Vec::from(&*pref);
                grow(pref, hi - gaps, &weights);
            }
        }
        // Blink `BorderScrollbarPadding`：滚动条与 `scrollbar-gutter` 位于边框与内边距之间，
        // 与边框、内边距一起从表格网格的可用空间中扣除（表格只可能是 overflow: hidden）。
        let scrollbar = self.scrollbar_strut(id, &style);
        for (e, s) in edges.iter_mut().zip(scrollbar) {
            *e += s;
        }
        let gutters = horizontal(edges) + if n > 0 { gap[0] * (n + 1) as f64 } else { 0. };
        let mut min_outer = min.iter().sum::<f64>() + gutters;
        for &caption in &captions {
            min_outer = min_outer.max(self.outer_intrinsic_contribution(caption).0);
        }
        let max_outer = (max.iter().sum::<f64>() + gutters).max(min_outer);
        Table {
            rows,
            captions,
            min,
            max,
            edges,
            gap,
            min_outer,
            max_outer,
        }
    }

    pub(super) fn table_intrinsic(&mut self, id: NodeId) -> (f64, f64) {
        let t = self.table_data(id);
        (
            t.min_outer - horizontal(t.edges),
            t.max_outer - horizontal(t.edges),
        )
    }

    pub(super) fn layout_table(
        &mut self,
        id: NodeId,
        ax: f64,
        ay: f64,
        available: f64,
        bfc: bool,
    ) -> BlockResult {
        let style = self.style(id).clone();
        let t = self.table_data(id);
        let width = self
            .width_override
            .get(&id)
            .map(|&w| w + horizontal(t.edges))
            .or_else(|| self.resolve_length_raw(style.width, Some(available)))
            .unwrap_or_else(|| (available - horizontal(style.margin)).min(t.max_outer))
            .max(t.min_outer);
        let n = t.min.len();
        let [gx, gy] = if n == 0 { [0.; 2] } else { t.gap };
        let inside = width - horizontal(t.edges) - gx * (n + 1) as f64;
        let mut cols = t.min;
        let weights: Vec<f64> = t.max.iter().zip(&cols).map(|(a, b)| a - b).collect();
        grow(&mut cols, inside.min(t.max.iter().sum()), &weights);
        grow(&mut cols, inside, &t.max);
        let extra = (available - width - horizontal(style.margin)).max(0.);
        let x = snap_layout_unit(
            ax + style.margin[3]
                + if style.margin_auto[3] {
                    if style.margin_auto[1] {
                        extra / 2.
                    } else {
                        extra
                    }
                } else {
                    0.
                },
        );
        let top = snap_layout_unit(ay + if bfc { 0. } else { style.margin[0] });
        let mut y = top;
        for &c in &t.captions {
            if !self.style(c).table.caption_bottom {
                y += self.layout_block(c, x, y, width, true).border_height;
            }
        }
        let left = x + t.edges[3] + gx;
        y += t.edges[0] + gy;
        let track = inside + gx * n.saturating_sub(1) as f64;
        let mut offsets = vec![0.];
        for w in cols {
            offsets.push(offsets.last().unwrap() + w + gx);
        }
        let mut first = None;
        let mut last = None;
        let mut section: Option<(NodeId, f64)> = None;
        let mut measured = Vec::new();
        let mut heights = vec![0f64; t.rows.len()];
        let mut spans = Vec::new();
        for (i, row) in t.rows.iter().enumerate() {
            heights[i] = self
                .resolve_length_raw(self.style(row.id).height, None)
                .unwrap_or_default();
            let mut rendered = vec![];
            for c in &row.cells {
                let cs = self.style(c.id).clone();
                let w = offsets[c.column + c.span] - offsets[c.column] - gx;
                let offset = if style.direction == Direction::Rtl {
                    track - offsets[c.column] - w
                } else {
                    offsets[c.column]
                };
                // 单元格布局仍沿用普通块的内容算法。合并边框时，外边界落在边框中线。
                let trim = if style.table.collapse {
                    cs.border_width.map(|b| b * 0.5)
                } else {
                    [0.; 4]
                };
                let content = (w - horizontal(cs.padding) - horizontal(cs.border_width)
                    + horizontal(trim))
                .max(0.);
                self.width_override.insert(c.id, content);
                let result = self.layout_block(
                    c.id,
                    left + offset - trim[3] - cs.margin[3],
                    y - trim[0],
                    w,
                    true,
                );
                self.width_override.remove(&c.id);
                let h = result.border_height - vertical(trim);
                if c.rows == 1 {
                    heights[i] = heights[i].max(h);
                } else {
                    spans.push((i, c.rows, h));
                }
                rendered.push((c.id, left + offset, w, h, result, trim[0], c.rows));
            }
            measured.push(rendered);
        }
        spans.sort_by_key(|(_, count, _)| *count);
        for (i, count, h) in spans {
            let rows = &mut heights[i..i + count];
            let weights = Vec::from(&*rows);
            grow(rows, h - gy * (count - 1) as f64, &weights);
        }
        // CSS Tables：使用高度不能低于网格自然高度。定位时的百分比已在
        // 包含块坐标系里解析到内容区；非定位表格按其包含块的确定高度解析。
        let edges = vertical(t.edges);
        let target = self.height_override.get(&id).copied().or_else(|| {
            self.resolve_length_raw(style.height, self.containing_block_definite_height(id))
                .map(|h| Self::to_content_size(h, edges, style.box_sizing))
        });
        if let Some(height) = target {
            if heights.is_empty() {
                y += height;
            } else {
                let weights = heights.clone();
                let cells = (height - gy * (heights.len() + 1) as f64).max(0.);
                grow(&mut heights, cells, &weights);
            }
        }
        let mut positions = vec![y];
        for &h in &heights {
            positions.push(positions.last().unwrap() + h + gy);
        }
        let grid_y = y;
        for (i, (row, rendered)) in t.rows.into_iter().zip(measured).enumerate() {
            let rh = heights[i];
            for (cell, cx, w, h, result, trim, count) in rendered {
                let cell_height = positions[i + count] - positions[i] - gy;
                let cs = self.style(cell);
                let shift = if cs.align_top {
                    0.
                } else if cs.table.align_bottom {
                    cell_height - h
                } else {
                    floor_layout_unit((cell_height - h) * 0.5)
                };
                let dy = y - grid_y + shift;
                if dy > 0. {
                    self.shift_subtree_y(cell, dy);
                }
                self.box_rects.insert(
                    cell,
                    Rect {
                        x: cx,
                        y,
                        width: w,
                        height: cell_height,
                    },
                );
                if let Some(base) = result.first_baseline {
                    first.get_or_insert(y - top + base - trim + shift);
                }
                if let Some(base) = result.last_baseline {
                    last = Some(y - top + base - trim + shift);
                }
            }
            self.box_rects.insert(
                row.id,
                Rect {
                    x: left,
                    y,
                    width: track,
                    height: rh,
                },
            );
            if let Some(g) = row.group {
                let start = section
                    .filter(|(id, _)| *id == g)
                    .map_or(y, |(_, start)| start);
                section = Some((g, start));
                self.box_rects.insert(
                    g,
                    Rect {
                        x: left,
                        y: start,
                        width: track,
                        height: y + rh - start,
                    },
                );
            }
            y += rh + gy;
        }
        y += t.edges[2];
        for c in t.captions {
            if self.style(c).table.caption_bottom {
                y += self.layout_block(c, x, y, width, true).border_height;
            }
        }
        self.box_rects.insert(
            id,
            Rect {
                x,
                y: top,
                width,
                height: y - top,
            },
        );
        BlockResult {
            border_height: y - top,
            margin_top: MarginStrut::from_margin(style.margin[0]),
            margin_bottom: MarginStrut::from_margin(style.margin[2]),
            collapsed_through: false,
            first_baseline: first,
            last_baseline: last,
        }
    }
}
