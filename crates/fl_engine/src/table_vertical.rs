//! 竖排表格（CSS Writing Modes 4 §7、CSS Tables 3 的逻辑方向表述）。
//!
//! 表格的行内方向是物理竖直方向：列自上而下（`direction: rtl` 时自下而上）排列，
//! 行沿块轴推进，`vertical-rl` 从右向左，`vertical-lr` 从左向右。列宽、跨列、
//! 合并边框与行高算法与横排共用（table_layout.rs），这里只做逻辑到物理坐标的映射，
//! 单元格内容交给竖排块布局。
//!
//! `vertical-align: baseline`：竖排行内容的首行基线按 Blink 取 central 基线
//! （`ComputedStyle::GetFontBaseline`），由 vertical_baseline.rs 求得，相对单元格边框盒的
//! 块起点（`vertical-rl` 为右缘、`vertical-lr` 为左缘）；与表格书写模式不同（正交）的单元格
//! 没有可用基线时，与横排一样以内容盒块终点为基线（`FinalizeTableCellLayout`）。

use super::table_borders::{BLOCK_END, BLOCK_START, INLINE_END, INLINE_START};
use super::table_grid::GridCell;
use super::table_layout::{cell_block_size, has_content, table_sections, MeasuredCell, Plan};
use super::{Direction, LayoutContext, NodeId, Rect, VerticalBlockResult};
use crate::style::{BoxSizing, ComputedStyle, LengthOrAuto, WritingMode};

/// 竖排单元格一次排版的结果。
struct VerticalCell {
    /// 单元格自身边框下的物理宽度（块尺寸）。
    border_width: f64,
    /// 按解决后的边框换算的逻辑块尺寸。
    block_size: f64,
    baseline: Option<f64>,
    /// 自身边框与解决后边框在块起点的差。
    lift: f64,
    painted: std::ops::Range<usize>,
}

impl LayoutContext<'_> {
    pub(super) fn table_vertical_intrinsic(&mut self, id: NodeId) -> (f64, f64) {
        self.table_intrinsic(id)
    }

    /// 竖排表格。参数与 `layout_vertical_block` 相同：盒放在 `origin_x` 起的块轴位置，
    /// 返回边框盒的物理宽度（块尺寸），调用方再整体平移。
    pub(super) fn layout_vertical_table(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        containing_height: f64,
        is_bfc_root: bool,
        content_height_override: Option<f64>,
    ) -> VerticalBlockResult {
        let style = self.style(id).clone();
        let wm = style.writing_mode;
        let lr = wm == WritingMode::VerticalLr;
        // 本表格的竖排基线在排完行后重写，先清掉上一次排版留下的值。
        self.vertical_baselines.remove(&id);
        let plan = self.table_plan(id);
        let caption_min = self.caption_min(&plan);
        let margins = style.margin[0] + style.margin[2];
        let available = match content_height_override {
            Some(h) => {
                h + style.padding[0]
                    + style.padding[2]
                    + style.border_width[0]
                    + style.border_width[2]
                    + margins
            }
            None => containing_height,
        };
        let assigned = self.table_inline_size(&plan, &style, available, None, caption_min);
        let widths = plan.column_widths(assigned);
        // 求行高用折叠前的列位置；有折叠列时单元格最终按折叠后的列位置排版（table_collapse.rs）。
        let measure_offsets = plan.column_offsets(&widths);
        let columns_collapsed = plan.has_collapsed_columns();
        let offsets = if columns_collapsed {
            plan.collapsed_column_offsets(&widths)
        } else {
            measure_offsets.clone()
        };
        let height = if columns_collapsed && content_height_override.is_none() {
            plan.collapsed_inline_size(&offsets, caption_min)
        } else {
            assigned
        };
        let box_y = if is_bfc_root {
            avail_y
        } else {
            avail_y + style.margin[0]
        };
        let rtl = style.direction == Direction::Rtl;
        let physical_y = |offset: f64, size: f64| {
            if rtl {
                box_y + height - offset - size
            } else {
                box_y + offset
            }
        };

        // 标题先按表格行内尺寸排版，块轴位置等总块尺寸确定后再平移。
        let mut placed_captions = Vec::new();
        let mut block = 0.;
        let mut bottom_captions = Vec::new();
        for &c in &plan.grid.captions.clone() {
            if self.style(c).table.caption_bottom {
                bottom_captions.push(c);
                continue;
            }
            let size = self.layout_vertical_caption(c, box_y, height, wm);
            placed_captions.push((c, block, size));
            block += size;
        }
        let [_, gb] = plan.spacing;
        let first_row = block
            + plan.content_edge(BLOCK_START)
            + if plan.grid.rows.is_empty() { 0. } else { gb };

        let side_bs = plan.side(BLOCK_START);
        let side_be = plan.side(BLOCK_END);
        let mut measured = Vec::with_capacity(plan.grid.cells.len());
        let mut laid = Vec::with_capacity(plan.grid.cells.len());
        for cell in plan.grid.cells.clone() {
            let cs = self.style(cell.id).clone();
            let (start, w) = plan.cell_extent(&measure_offsets, &cell);
            let logical = plan.cell_border(&cell, &cs);
            let y = physical_y(start, w);
            let laid_cell = self.layout_vertical_table_cell(&plan, &cell, &cs, y, w, wm);
            let block_bp = logical[BLOCK_START]
                + logical[BLOCK_END]
                + cs.padding[side_bs]
                + cs.padding[side_be];
            let (css_block, percent) =
                cell_block_size(cs.width, block_bp, cs.box_sizing, self.mode.in_quirks());
            measured.push(MeasuredCell {
                cell,
                inline_start: start,
                inline_size: w,
                block_size: laid_cell.block_size,
                baseline: laid_cell.baseline,
                align: cs.table.align,
                constrained: matches!(cs.width, LengthOrAuto::Px(_)),
                css_block,
                percent,
            });
            laid.push((laid_cell.border_width, laid_cell.lift, y, laid_cell.painted));
        }
        let mut rows = self.table_rows(&plan, &measured, true);
        let block_edges = plan.edges[BLOCK_START] + plan.edges[BLOCK_END];
        let mut target = self
            .resolve_length_raw(style.width, None)
            .map(|w| Self::to_content_size(w, block_edges, style.box_sizing));
        // 完整 quirks 模式下没有行组的空表格忽略指定的块尺寸。
        if self.mode.in_quirks() && table_sections(&plan).is_empty() {
            target = None;
        }
        if let Some(size) = target {
            self.distribute_table_block(&plan, &mut rows, size);
        }
        rows.collapse_rows(&mut target, block_edges, gb);
        self.hide_collapsed(&plan, &rows, columns_collapsed);
        let row_offsets = rows.offsets(&plan, gb);
        // 有折叠列时按折叠后的列位置重排单元格，行高沿用折叠前测得的值。
        if columns_collapsed {
            for (m, entry) in measured.iter_mut().zip(laid.iter_mut()) {
                let (start, w) = plan.cell_extent(&offsets, &m.cell);
                let cs = self.style(m.cell.id).clone();
                self.display_items.discard(entry.3.clone());
                let y = physical_y(start, w);
                let laid_cell = self.layout_vertical_table_cell(&plan, &m.cell, &cs, y, w, wm);
                m.inline_start = start;
                m.inline_size = w;
                m.block_size = laid_cell.block_size;
                m.baseline = laid_cell.baseline;
                *entry = (laid_cell.border_width, laid_cell.lift, y, laid_cell.painted);
            }
        }
        let grid_block = if plan.grid.rows.is_empty() {
            target.unwrap_or(0.)
        } else {
            (row_offsets[rows.sizes.len()] + gb).max(target.unwrap_or(0.))
        };
        let after_grid =
            block + plan.content_edge(BLOCK_START) + grid_block + plan.content_edge(BLOCK_END);
        let mut total = after_grid;
        let mut bottom_placed = Vec::new();
        for c in bottom_captions {
            let size = self.layout_vertical_caption(c, box_y, height, wm);
            bottom_placed.push((c, total, size));
            total += size;
        }
        // 逻辑块偏移换成物理横坐标。
        let physical_x = |offset: f64, size: f64| {
            if lr {
                origin_x + offset
            } else {
                origin_x + total - offset - size
            }
        };

        for (m, &(border_width, lift, y, _)) in measured.iter().zip(&laid) {
            let cell_block = rows.cell_block(&m.cell, gb);
            let shift = rows.align_shift(m, cell_block);
            let cell_start = first_row + row_offsets[m.cell.row];
            // 单元格以 x=0 排版，内容的块起点在自身边框之内；把它挪到解决后的边框之内并加上对齐偏移。
            let content_start = cell_start + shift + lift;
            let current = self.box_rects.get(&m.cell.id).map_or(0., |r| r.x);
            let desired = physical_x(content_start, border_width);
            let dx = desired - current;
            if dx != 0. {
                self.shift_subtree_x(m.cell.id, dx);
            }
            self.box_rects.insert(
                m.cell.id,
                Rect {
                    x: physical_x(cell_start, cell_block),
                    y,
                    width: cell_block,
                    height: m.inline_size,
                },
            );
        }
        let [gi, _] = plan.spacing;
        // 同横排：行组与行按 `BorderScrollbarPadding` 放置。
        let track_start = plan.content_edge(INLINE_START) + gi;
        let track =
            (height - plan.content_edge(INLINE_START) - plan.content_edge(INLINE_END) - 2. * gi)
                .max(0.);
        let row_y = physical_y(track_start, track);
        for (i, row) in plan.grid.rows.iter().enumerate() {
            let start = first_row + row_offsets[i];
            self.box_rects.insert(
                row.id,
                Rect {
                    x: physical_x(start, rows.sizes[i]),
                    y: row_y,
                    width: rows.sizes[i],
                    height: track,
                },
            );
        }
        for group in &plan.grid.groups {
            if group.start == group.end {
                continue;
            }
            let start = first_row + row_offsets[group.start];
            let size = rows.span_size(&row_offsets, group.start, group.end);
            self.box_rects.insert(
                group.id,
                Rect {
                    x: physical_x(start, size),
                    y: row_y,
                    width: size,
                    height: track,
                },
            );
        }
        // 列与列组的矩形（table_columns.rs）：行内取列位置，块轴取全部行组的并集。
        let (sections_start, sections_size) = if plan.grid.rows.is_empty() {
            (0., 0.)
        } else {
            (first_row, row_offsets[rows.sizes.len()] - gb)
        };
        self.place_table_columns(&plan, &offsets, (origin_x, box_y), &|start, size| Rect {
            x: physical_x(sections_start, sections_size),
            y: physical_y(start, size),
            width: sections_size,
            height: size,
        });
        // 表格自身的首末基线：首个 / 最后一个有基线的行（相对表格边框盒块起点）。
        let row_baselines: Vec<f64> = rows
            .baselines
            .iter()
            .enumerate()
            .filter_map(|(i, b)| b.map(|b| first_row + row_offsets[i] + b))
            .collect();
        if let (Some(&first), Some(&last)) = (row_baselines.first(), row_baselines.last()) {
            self.vertical_baselines.insert(id, (first, last));
        }
        for (c, offset, size) in placed_captions.into_iter().chain(bottom_placed) {
            let current = self.box_rects.get(&c).map_or(0., |r| r.x);
            let dx = physical_x(offset, size) - current;
            if dx != 0. {
                self.shift_subtree_x(c, dx);
            }
        }
        self.box_rects.insert(
            id,
            Rect {
                x: origin_x,
                y: box_y,
                width: total,
                height,
            },
        );
        VerticalBlockResult {
            border_width: total,
            margin_right: style.margin[1],
            margin_left: style.margin[3],
        }
    }

    /// 竖排单元格按物理上缘 `y`、行内尺寸 `w` 排版（块轴先放在 x=0，之后整体平移）。
    fn layout_vertical_table_cell(
        &mut self,
        plan: &Plan,
        cell: &GridCell,
        cs: &ComputedStyle,
        y: f64,
        w: f64,
        wm: WritingMode,
    ) -> VerticalCell {
        let paint_start = self.display_items.len();
        let side_bs = plan.side(BLOCK_START);
        let side_be = plan.side(BLOCK_END);
        let logical = plan.cell_border(cell, cs);
        let res = plan.to_physical(logical);
        let content = (w - cs.padding[0] - cs.padding[2] - res[0] - res[2]).max(0.);
        // 完整 quirks 模式下 content-box 单元格的指定块尺寸（竖排时是 width）按 border-box 处理，
        // 与 cell_block_size 一致（见 table_layout.rs 的 layout_table_cell）。
        let quirk_width = match cs.width {
            LengthOrAuto::Px(v)
                if self.mode.in_quirks() && cs.box_sizing != BoxSizing::BorderBox =>
            {
                let hp = cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3];
                Some((v - hp).max(0.))
            }
            _ => None,
        };
        let saved_width = quirk_width.and_then(|v| self.width_override.insert(cell.id, v));
        let border_width = self
            .layout_vertical_block(
                cell.id,
                0.,
                y + res[0] - cs.border_width[0],
                w,
                true,
                false,
                Some(content),
                wm,
            )
            .border_width;
        if quirk_width.is_some() {
            match saved_width {
                Some(v) => self.width_override.insert(cell.id, v),
                None => self.width_override.remove(&cell.id),
            };
        }
        let block_size = border_width - cs.border_width[side_bs] - cs.border_width[side_be]
            + logical[BLOCK_START]
            + logical[BLOCK_END];
        // 单元格以自身边框排版；换到解决后的边框盒块起点要加上两者之差。
        let lift = logical[BLOCK_START] - cs.border_width[side_bs];
        let baseline = if has_content(self, cell.id) {
            Some(
                self.vertical_first_baseline(cell.id, wm)
                    .map_or(block_size - logical[BLOCK_END] - cs.padding[side_be], |b| {
                        b + lift
                    }),
            )
        } else {
            None
        };
        VerticalCell {
            border_width,
            block_size,
            baseline,
            lift,
            painted: paint_start..self.display_items.len(),
        }
    }

    /// 竖排标题：行内尺寸等于表格的行内尺寸，返回块尺寸。
    fn layout_vertical_caption(
        &mut self,
        caption: NodeId,
        y: f64,
        height: f64,
        wm: WritingMode,
    ) -> f64 {
        let cs = self.style(caption).clone();
        let vp = cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2];
        let content = (height - vp - cs.margin[0] - cs.margin[2]).max(0.);
        self.layout_vertical_block(
            caption,
            0.,
            y + cs.margin[0],
            height,
            true,
            false,
            Some(content),
            wm,
        )
        .border_width
    }
}
