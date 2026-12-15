//! 表格行高的分配，按 Blink LayoutNG `table_layout_utils.cc`（refs/branch-heads/8127）：
//!
//! - [`distribute_excess`]：`DistributeExcessBlockSizeToRows`。跨行单元格、行组的固定高度与
//!   表格的多余高度都经它分到行上：百分比行先长到百分比尺寸；跨行分配时优先给区间内
//!   （首行以外）起始了其它跨行单元格的行平分；再按高度比例给不受约束的非空行；
//!   全为空行（或非空行都受约束）时平分给空行；最后按高度比例给全部非空行。
//! - [`sort_rowspans`]：`RowspanCell::operator<` 的分配顺序（被包含的先分、同区间大者先分）。
//! - [`distribute_sections`]：`DistributeTableBlockSizeToSections`，表格指定高度先分给行组
//!   （百分比行组、再优先 tbody 的 auto / 固定 / 百分比行组），行组再分给各自的行。
//!
//! 百分比是 float，`LayoutUnit(float * LayoutUnit / 100)` 在 float 中运算后截断。

use super::table_algo::{lu_f32, mul_div, to_f32, Lu};

/// 一行的块轴约束（Blink `TableTypes::Row` 中参与分配的字段）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct RowSize {
    pub size: Lu,
    /// 行或其（不跨行的）单元格指定了确定高度或百分比高度。
    pub constrained: bool,
    /// 行或其单元格的百分比高度（同一行组内总和不超过 100）。
    pub percent: Option<f32>,
    /// 有跨行单元格从这一行开始。
    pub rowspan_start: bool,
}

/// `LayoutUnit(percent * base / 100)`，float 运算。
fn percent_of(percent: f32, base: Lu) -> Lu {
    lu_f32(percent * to_f32(base) / 100.)
}

/// 把 `rows` 撑到总高 `desired`（含行间距）。`percent_base` 为 None 时百分比行不按百分比增长，
/// 也不算受约束（`kIndefiniteSize`）。
pub(super) fn distribute_excess(
    rows: &mut [RowSize],
    desired: Lu,
    rowspan: bool,
    spacing: Lu,
    percent_base: Option<Lu>,
) {
    let count = rows.len();
    if count == 0 {
        return;
    }
    let deficit_of = |row: &RowSize, base: Lu| -> Lu {
        (percent_of(row.percent.unwrap_or(0.), base) - row.size).max(0)
    };
    let mut with_rowspan = Vec::new();
    let mut percent_rows = Vec::new();
    let mut unconstrained_non_empty = Vec::new();
    let mut empty = Vec::new();
    let mut non_empty = Vec::new();
    let mut unconstrained_empty = Vec::new();
    let mut constrained_non_empty = 0usize;
    let mut total: Lu = 0;
    let mut percent_deficit: Lu = 0;
    let mut unconstrained_non_empty_size: Lu = 0;
    for (i, row) in rows.iter().enumerate() {
        total += row.size;
        if rowspan && i != 0 && row.rowspan_start {
            with_rowspan.push(i);
        }
        let mut is_empty = row.size == 0;
        if let (Some(p), Some(base)) = (row.percent, percent_base) {
            if p != 0. {
                let d = deficit_of(row, base);
                if d != 0 {
                    percent_rows.push(i);
                    percent_deficit += d;
                    is_empty = false;
                }
            }
        }
        // 百分比行只在百分比可解析时算受约束。
        let constrained = row.constrained && (row.percent.is_none() || percent_base.is_some());
        if is_empty {
            empty.push(i);
            if !constrained {
                unconstrained_empty.push(i);
            }
        } else {
            non_empty.push(i);
            if constrained {
                constrained_non_empty += 1;
            } else {
                unconstrained_non_empty.push(i);
                unconstrained_non_empty_size += row.size;
            }
        }
    }
    let mut distributable = desired - spacing * (count as Lu - 1) - total;
    if distributable <= 0 {
        return;
    }

    // 1. 百分比行长到不超过百分比尺寸。
    if let (false, Some(base)) = (percent_rows.is_empty(), percent_base) {
        let share = percent_deficit.min(distributable);
        let mut left = share;
        for &i in &percent_rows {
            let delta = mul_div(share, deficit_of(&rows[i], base), percent_deficit);
            rows[i].size += delta;
            total += delta;
            distributable -= delta;
            left -= delta;
        }
        if let Some(&i) = percent_rows.last() {
            rows[i].size += left;
        }
        distributable -= left;
        if distributable <= 0 {
            return;
        }
    }

    // 2. 跨行分配：区间内起始了其它跨行单元格的行平分。
    if !with_rowspan.is_empty() {
        let mut left = distributable;
        for &i in &with_rowspan {
            let delta = distributable / with_rowspan.len() as Lu;
            rows[i].size += delta;
            left -= delta;
        }
        if let Some(&i) = with_rowspan.last() {
            rows[i].size = (rows[i].size + left).max(0);
        }
        return;
    }

    // 3. 不受约束的非空行按当前高度比例增长。
    if !unconstrained_non_empty.is_empty() {
        let mut left = distributable;
        for &i in &unconstrained_non_empty {
            let delta = mul_div(distributable, rows[i].size, unconstrained_non_empty_size);
            rows[i].size += delta;
            left -= delta;
        }
        if let Some(&i) = unconstrained_non_empty.last() {
            rows[i].size += left;
        }
        return;
    }

    // 4. 空行：此时所有行都是空行或受约束的行。
    if !empty.is_empty() {
        let only_empty = empty.len() == count;
        if rowspan {
            // 跨行分配且全为空行：全部给最后一个空行。
            if only_empty {
                if let Some(&i) = empty.last() {
                    rows[i].size += distributable;
                }
                return;
            }
        } else if only_empty || empty.len() + constrained_non_empty == count {
            let grow = if unconstrained_empty.is_empty() {
                &empty
            } else {
                &unconstrained_empty
            };
            let mut left = distributable;
            for &i in grow {
                let delta = distributable / grow.len() as Lu;
                rows[i].size = delta;
                left -= delta;
            }
            if let Some(&i) = grow.last() {
                rows[i].size += left;
            }
            return;
        }
    }

    // 5. 全部非空行（受约束与否）按当前高度比例增长。
    if !non_empty.is_empty() {
        let mut left = distributable;
        for &i in &non_empty {
            let delta = mul_div(distributable, rows[i].size, total);
            rows[i].size += delta;
            left -= delta;
        }
        if let Some(&i) = non_empty.last() {
            rows[i].size += left;
        }
    }
}

/// 跨行单元格：起始行、跨越行数（已夹紧到行组内）与最小块尺寸。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RowspanCell {
    pub start: usize,
    pub rows: usize,
    pub min: Lu,
}

impl RowspanCell {
    /// `RowspanCell::operator<`（沿用旧版 `CompareRowspanCellsInHeightDistributionOrder`）的
    /// 逐字转写，供单测核对 [`RowspanCell::order_key`]。
    #[cfg(test)]
    fn before(&self, other: &Self) -> bool {
        let enclosed =
            |a: &Self, b: &Self| a.start >= b.start && a.start + a.rows <= b.start + b.rows;
        if self.start == other.start && self.rows == other.rows {
            return self.min > other.min;
        }
        if enclosed(self, other) {
            return true;
        }
        if enclosed(other, self) {
            return false;
        }
        self.start < other.start
    }

    /// 与 `operator<` 等价的排序键：区间末端升序、起点降序、最小尺寸降序。
    ///
    /// `operator<` 是严格弱序：被包含的区间末端不更大，末端相同时起点更大；互不包含的两个
    /// 区间起点小者末端也小；同区间按最小尺寸降序。所以 `a < b` 当且仅当键 `a` 小于键 `b`，
    /// 键相等的元素三个字段全同，排序结果与 `std::stable_sort` 逐位相同。
    fn order_key(&self) -> (usize, std::cmp::Reverse<usize>, std::cmp::Reverse<Lu>) {
        (
            self.start + self.rows,
            std::cmp::Reverse(self.start),
            std::cmp::Reverse(self.min),
        )
    }
}

/// `std::stable_sort(rowspan_cells.begin(), rowspan_cells.end())`
/// （`ComputeSectionMinimumRowBlockSizes`）：按 [`RowspanCell::order_key`] 稳定排序。
pub(super) fn sort_rowspans(cells: &mut [RowspanCell]) {
    cells.sort_by_key(RowspanCell::order_key);
}

/// 一个行组（Blink `TableTypes::Section`）。
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SectionSize {
    pub start: usize,
    pub count: usize,
    /// 行高与组内行间距之和。
    pub size: Lu,
    pub percent: Option<f32>,
    /// 指定了固定或百分比高度。
    pub constrained: bool,
    /// 按 tbody 对待（除第一个 thead、第一个 tfoot 以外的行组，含匿名行组）。
    pub tbody: bool,
    pub redistribute: bool,
}

/// 表格的指定块尺寸（不含表格边框、内边距）分给行组，再分给行。
pub(super) fn distribute_sections(
    spacing: Lu,
    table_block: Lu,
    sections: &mut [SectionSize],
    rows: &mut [RowSize],
) {
    if sections.is_empty() {
        return;
    }
    let undistributable = (sections.len() as Lu + 1) * spacing;
    let distributable_table = (table_block - undistributable).max(0);
    let percent_size = |s: &SectionSize| -> Lu {
        s.size
            .max(percent_of(s.percent.unwrap_or(0.), distributable_table))
    };
    let mut minimum_guess: Lu = 0;
    let mut percent_guess: Lu = 0;
    let mut has_tbody = false;
    let (mut auto, mut fixed, mut percent) = (Vec::new(), Vec::new(), Vec::new());
    let (mut tb_auto, mut tb_fixed, mut tb_percent) = (Vec::new(), Vec::new(), Vec::new());
    let (mut auto_size, mut fixed_size, mut percent_total) = (0, 0, 0);
    let (mut tb_auto_size, mut tb_fixed_size, mut tb_percent_size) = (0, 0, 0);
    for (i, s) in sections.iter().enumerate() {
        minimum_guess += s.size;
        percent_guess += if s.percent.is_some() {
            percent_size(s)
        } else {
            s.size
        };
        has_tbody |= s.tbody;
        if s.percent.is_some() {
            percent.push(i);
            if s.tbody {
                tb_percent.push(i);
            }
        } else if s.constrained {
            fixed.push(i);
            fixed_size += s.size;
            if s.tbody {
                tb_fixed.push(i);
                tb_fixed_size += s.size;
            }
        } else {
            auto.push(i);
            auto_size += s.size;
            if s.tbody {
                tb_auto.push(i);
                tb_auto_size += s.size;
            }
        }
    }
    if distributable_table <= minimum_guess {
        return;
    }
    // 百分比行组按「百分比尺寸 − 最小尺寸」的比例长到百分比尺寸。
    if !percent.is_empty() && percent_guess > minimum_guess {
        let share = percent_guess.min(distributable_table) - minimum_guess;
        let difference = percent_guess - minimum_guess;
        let mut left = share;
        for &i in &percent {
            let delta = mul_div(
                share,
                percent_size(&sections[i]) - sections[i].size,
                difference,
            );
            let s = &mut sections[i];
            s.size += delta;
            s.redistribute = true;
            left -= delta;
            minimum_guess += delta;
            percent_total += s.size;
            if s.tbody {
                tb_percent_size += s.size;
            }
        }
        if let Some(&i) = percent.last() {
            let s = &mut sections[i];
            s.size += left;
            percent_total += left;
            minimum_guess += left;
            if s.tbody {
                tb_percent_size += left;
            }
        }
    }
    // 优先 tbody，再依次 auto、固定、百分比行组。
    let (grow, grow_size) = if has_tbody {
        if !tb_auto.is_empty() {
            (tb_auto, tb_auto_size)
        } else if !tb_fixed.is_empty() {
            (tb_fixed, tb_fixed_size)
        } else {
            (tb_percent, tb_percent_size)
        }
    } else if !auto.is_empty() {
        (auto, auto_size)
    } else if !fixed.is_empty() {
        (fixed, fixed_size)
    } else {
        (percent, percent_total)
    };
    let share = distributable_table - minimum_guess;
    if share > 0 && !grow.is_empty() {
        let mut left = share;
        for &i in &grow {
            let delta = if grow_size > 0 {
                mul_div(share, sections[i].size, grow_size)
            } else {
                share / grow.len() as Lu
            };
            sections[i].size += delta;
            sections[i].redistribute = true;
            left -= delta;
        }
        if let Some(&i) = grow.last() {
            sections[i].size += left;
        }
    }
    for s in sections.iter() {
        if !s.redistribute {
            continue;
        }
        distribute_excess(
            &mut rows[s.start..s.start + s.count],
            s.size,
            false,
            spacing,
            Some(s.size),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::table_algo::lu;
    use super::*;

    fn row(size: f64) -> RowSize {
        RowSize {
            size: lu(size),
            ..RowSize::default()
        }
    }

    #[test]
    fn rows_grow_in_proportion() {
        let mut rows = [row(10.), row(30.)];
        distribute_excess(&mut rows, lu(80.), false, 0, None);
        assert_eq!((rows[0].size, rows[1].size), (lu(20.), lu(60.)));
    }

    /// 跨行分配优先给区间内起始了其它跨行单元格的行（首行除外），平分。
    #[test]
    fn rowspan_prefers_rows_with_rowspan_start() {
        let mut rows = [row(10.), row(10.), row(10.)];
        rows[0].rowspan_start = true;
        rows[2].rowspan_start = true;
        distribute_excess(&mut rows, lu(60.), true, 0, None);
        assert_eq!(rows.map(|r| r.size), [lu(10.), lu(10.), lu(40.)]);
    }

    /// 跨行分配遇到全为空行时全部给最后一行；表格分配则平分。
    #[test]
    fn empty_rows_differ_between_rowspan_and_table() {
        let mut rows = [row(0.), row(0.)];
        distribute_excess(&mut rows, lu(40.), true, 0, None);
        assert_eq!(rows.map(|r| r.size), [0, lu(40.)]);
        let mut rows = [row(0.), row(0.)];
        distribute_excess(&mut rows, lu(40.), false, 0, None);
        assert_eq!(rows.map(|r| r.size), [lu(20.), lu(20.)]);
    }

    /// 受约束的非空行只在没有不受约束的非空行、也不满足空行条件时增长。
    #[test]
    fn constrained_rows_grow_last() {
        let mut rows = [row(20.), row(10.)];
        rows[0].constrained = true;
        distribute_excess(&mut rows, lu(50.), false, 0, None);
        assert_eq!(rows.map(|r| r.size), [lu(20.), lu(30.)]);
    }

    /// 百分比行先长到百分比尺寸。
    #[test]
    fn percent_rows_reach_their_share_first() {
        let mut rows = [row(10.), row(10.)];
        rows[0].percent = Some(50.);
        rows[0].constrained = true;
        distribute_excess(&mut rows, lu(100.), false, 0, Some(lu(100.)));
        assert_eq!(rows.map(|r| r.size), [lu(50.), lu(50.)]);
    }

    /// 被包含的跨行单元格先分；同区间时最小尺寸大的先分。
    #[test]
    fn rowspan_order_follows_blink() {
        let outer = RowspanCell {
            start: 0,
            rows: 3,
            min: 10,
        };
        let inner = RowspanCell {
            start: 1,
            rows: 2,
            min: 10,
        };
        let big = RowspanCell {
            start: 1,
            rows: 2,
            min: 50,
        };
        let mut cells = [outer, inner, big];
        sort_rowspans(&mut cells);
        assert_eq!(cells, [big, inner, outer]);
    }

    /// 排序键与 `operator<` 在小范围的全部组合上逐对一致（因而 `operator<` 是严格弱序）。
    #[test]
    fn rowspan_order_key_matches_blink_comparator() {
        let cells: Vec<RowspanCell> = (0..5)
            .flat_map(|start| {
                (1..5).flat_map(move |rows| {
                    (0..3).map(move |m| RowspanCell {
                        start,
                        rows,
                        min: m * 10,
                    })
                })
            })
            .collect();
        for a in &cells {
            for b in &cells {
                assert_eq!(a.before(b), a.order_key() < b.order_key(), "{a:?} 对 {b:?}");
            }
        }
        // 大量单元格也按同一顺序：结果相邻两两满足 !(next < prev)。
        let mut many: Vec<RowspanCell> = (0..2000)
            .map(|i| RowspanCell {
                start: (i * 7919) % 97,
                rows: 1 + (i * 104_729) % 13,
                min: ((i * 31) % 50) as Lu,
            })
            .collect();
        sort_rowspans(&mut many);
        assert!(many.windows(2).all(|w| !w[1].before(&w[0])));
    }

    /// 表格高度优先分给 tbody，不分给 thead。
    #[test]
    fn table_height_prefers_tbody() {
        let mut rows = [row(10.), row(10.)];
        let mut sections = [
            SectionSize {
                start: 0,
                count: 1,
                size: lu(10.),
                ..SectionSize::default()
            },
            SectionSize {
                start: 1,
                count: 1,
                size: lu(10.),
                tbody: true,
                ..SectionSize::default()
            },
        ];
        distribute_sections(0, lu(100.), &mut sections, &mut rows);
        assert_eq!(rows.map(|r| r.size), [lu(10.), lu(90.)]);
    }
}
