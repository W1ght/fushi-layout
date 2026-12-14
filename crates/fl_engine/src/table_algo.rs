//! 表格的列宽分配，按 Blink LayoutNG `table_layout_utils.cc` /
//! `table_layout_algorithm_types.cc`（refs/branch-heads/8127）的算法以 LayoutUnit
//! （1/64 CSS px 的整数）计算，保证除法截断与 Blink 一致，且全平台逐字节相同。
//!
//! 百分比在 Blink 中是 `float`（`std::optional<float>`），`LayoutUnit * float`、
//! `LayoutUnit / float` 的结果也是 `float`（先 `ToFloat()` 再运算），最后经
//! `LayoutUnit(float)` 向零截断。这里用 `f32` 逐步复现这些运算，不用 `f64`。
//!
//! - [`Constraint::encompass`]：同列单元格之间合并（`CellInlineConstraint::Encompass`）。
//! - [`Constraint::absorb_cell`]：单元格约束并入列（`Column::Encompass`）。
//! - [`distribute_auto`]：CSS Tables 3 §3.9.3 的宽度分配，按「最小、百分比、指定、最大、超出」
//!   五档猜测（`DistributeInlineSizeToComputedInlineSizeAuto`）。跨列单元格的分配复用它。
//! - [`synchronize_fixed`]：`table-layout: fixed` 的分配
//!   （`SynchronizeAssignableTableInlineSizeAndColumnsFixed`）。
//! - [`distribute_colspan_auto`] / [`distribute_colspan_fixed`]：跨列单元格。
//! - [`grid_min_max`]：`ComputeGridInlineMinMax`。
//!
//! 行高分配见 table_rows.rs。

/// LayoutUnit 原始值（1/64 px）。
pub(super) type Lu = i64;

/// `LayoutUnit(double)`：向零截断。
pub(super) fn lu(px: f64) -> Lu {
    (px * 64.).trunc() as Lu
}

/// `LayoutUnit::FromFloatCeil`。
pub(super) fn lu_ceil(px: f64) -> Lu {
    (px * 64.).ceil() as Lu
}

pub(super) fn px(v: Lu) -> f64 {
    v as f64 / 64.
}

/// `LayoutUnit::ToFloat()`。
pub(super) fn to_f32(v: Lu) -> f32 {
    v as f32 / 64.
}

/// `LayoutUnit(float)`：`value * 64` 在 float 中求得后向零截断（饱和）。
pub(super) fn lu_f32(px: f32) -> Lu {
    (px * 64.) as Lu
}

/// `LayoutUnit::MulDiv`：64 位中间值，向零截断。
pub(super) fn mul_div(v: Lu, m: Lu, d: Lu) -> Lu {
    if d == 0 {
        return 0;
    }
    (v as i128 * m as i128 / d as i128) as Lu
}

/// Blink `TableTypes::kTableMaxInlineSize`（1,000,000 px）。
pub(super) const TABLE_MAX: Lu = 1_000_000 * 64;

/// 一列（或一个单元格）的行内约束，尺寸含单元格的内边距与边框。
///
/// 作为列时 `has_min` / `has_max` 对应 Blink `Column` 的 `std::optional`：没有任何单元格
/// 或列元素给出尺寸的列两者皆假；分配结束后统一补成 0。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Constraint {
    pub min: Lu,
    pub max: Lu,
    /// 百分比宽度（0–100），Blink 中为 float。
    pub percent: Option<f32>,
    /// 固定布局中 content-box 百分比单元格的行内边框加内边距（`percent_border_padding`），
    /// 求百分比尺寸时加回。
    pub percent_bp: Lu,
    /// 有非百分比、非 auto 的指定宽度。
    pub constrained: bool,
    pub has_min: bool,
    pub has_max: bool,
}

impl Constraint {
    /// 单元格约束：min / max 总有值。
    pub fn cell(min: Lu, max: Lu, percent: Option<f32>, percent_bp: Lu, constrained: bool) -> Self {
        Self {
            min,
            max,
            percent,
            percent_bp,
            constrained,
            has_min: true,
            has_max: true,
        }
    }

    /// `CellInlineConstraint::Encompass`：同一列中只跨这一列的单元格互相合并。
    /// CSS Tables 3：「只跨这一列的单元格中有任何一个指定了非 auto、非百分比的宽度，该列受约束」。
    pub fn encompass(&mut self, other: Constraint) {
        if other.min > self.min {
            self.min = other.min;
        }
        if self.constrained == other.constrained {
            self.max = self.max.max(other.max);
        } else if self.constrained {
            self.max = self.max.max(other.min);
        } else {
            self.max = self.min.max(other.max);
        }
        self.constrained = self.constrained || other.constrained;
        if gt(other.percent, self.percent) {
            self.percent = other.percent;
            self.percent_bp = other.percent_bp;
        }
    }

    /// `Column::Encompass`：把（已合并的）单元格约束并入列。返回列是否因此不可合并。
    /// 固定布局中由列元素指定了宽度的列优先，忽略单元格。
    pub fn absorb_cell(&mut self, cell: &Constraint, fixed: bool) -> bool {
        if self.constrained && fixed {
            return false;
        }
        if self.has_min {
            if self.min < cell.min {
                self.min = cell.min;
            }
            if self.constrained {
                let other = if cell.constrained { cell.max } else { cell.min };
                self.max = self.max.max(other);
            } else {
                let base = if self.has_max { self.max } else { 0 };
                self.max = base.max(cell.max);
            }
        } else {
            self.min = cell.min;
            self.max = cell.max;
        }
        self.has_min = true;
        self.has_max = true;
        self.max = self.min.max(self.max);
        if gt(cell.percent, self.percent) {
            self.percent = cell.percent;
            self.percent_bp = cell.percent_bp;
        }
        self.constrained |= cell.constrained;
        !fixed
    }

    /// `Column::ResolvePercentInlineSize`：
    /// `max(min, LayoutUnit(percent * target / 100) + percent_border_padding)`，float 运算。
    pub fn percent_size(&self, target: Lu) -> Lu {
        let p = self.percent.unwrap_or(0.);
        self.min
            .max(lu_f32(p * to_f32(target) / 100.) + self.percent_bp)
    }

    /// `Column::IsFixed`：受约束、无百分比且有最大宽度。
    pub fn is_fixed(&self) -> bool {
        self.constrained && self.percent.is_none() && self.has_max
    }

    /// 补齐空的 min / max（`ApplyCellConstraintsToColumnConstraints` 末尾）。
    pub fn settle(&mut self) {
        if !self.has_min {
            self.min = 0;
            self.has_min = true;
        }
        if !self.has_max {
            self.max = 0;
            self.has_max = true;
        }
    }
}

/// `std::optional<float>` 的 `>`：空值小于任何值。
fn gt(a: Option<f32>, b: Option<f32>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x > y,
        (Some(_), None) => true,
        _ => false,
    }
}

/// 列百分比总和的夹紧：auto 表格每列取 `min(percent, 100 - 之前各列之和)`；
/// 固定表格总和超过 100% 时按比例缩放。
pub(super) fn clamp_percentages(columns: &mut [Constraint], fixed: bool) {
    let mut total: f32 = 0.;
    for c in columns.iter_mut() {
        if let Some(p) = c.percent {
            let p = if !fixed && p + total > 100. {
                100. - total
            } else {
                p
            };
            c.percent = Some(p);
            total += p;
        }
        c.settle();
    }
    if fixed && total > 100. {
        for c in columns.iter_mut() {
            if let Some(p) = c.percent {
                c.percent = Some(p * 100. / total);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Guess {
    Min = 0,
    Percent = 1,
    Specified = 2,
    Max = 3,
    AboveMax = 4,
}

/// 把 `target` 分给 `columns`（跳过 `skip` 为真的可合并列，它们得 0）。
/// `treat_as_constrained` 为真时（表格本身、受约束的跨列单元格），没有 auto 列也允许增长
/// 受约束列；为假时受约束列不超过指定宽度。
pub(super) fn distribute_auto(
    target: Lu,
    columns: &[Constraint],
    skip: &[bool],
    treat_as_constrained: bool,
) -> Vec<Lu> {
    let mut out = vec![0; columns.len()];
    let live: Vec<usize> = (0..columns.len()).filter(|&i| !skip[i]).collect();
    let mut guess: [Lu; 4] = [0; 4];
    let mut increase: [Lu; 4] = [0; 4];
    let (mut percent_count, mut fixed_count, mut auto_count) = (0usize, 0usize, 0usize);
    let mut total_percent: f32 = 0.;
    let mut total_auto_max: Lu = 0;
    let mut total_fixed_max: Lu = 0;
    // 百分比猜测用未夹紧的目标求（Blink 同序），之后才按最小猜测抬高目标。
    for &i in &live {
        let c = columns[i];
        if let Some(p) = c.percent {
            percent_count += 1;
            total_percent += p;
            let size = c.percent_size(target);
            guess[0] += c.min;
            guess[1] += size;
            guess[2] += size;
            guess[3] += size;
            increase[1] += size - c.min;
        } else if c.constrained {
            fixed_count += 1;
            total_fixed_max += c.max;
            guess[0] += c.min;
            guess[1] += c.min;
            guess[2] += c.max;
            guess[3] += c.max;
            increase[2] += c.max - c.min;
        } else {
            auto_count += 1;
            total_auto_max += c.max;
            guess[0] += c.min;
            guess[1] += c.min;
            guess[2] += c.min;
            guess[3] += c.max;
            increase[3] += c.max - c.min;
        }
    }
    if live.is_empty() {
        return out;
    }
    let target = target.max(guess[0]);
    let start = [Guess::Min, Guess::Percent, Guess::Specified, Guess::Max]
        .into_iter()
        .find(|&g| guess[g as usize] >= target)
        .unwrap_or(Guess::AboveMax);

    // 每档都把截断后的余量补给最后一个参与增长的列。
    let mut last: Option<usize> = None;
    let mut deficit: Lu = 0;
    match start {
        Guess::Min => {
            for &i in &live {
                out[i] = columns[i].min;
            }
        }
        Guess::Percent => {
            let distributable = target - guess[0];
            deficit = distributable;
            for &i in &live {
                let c = columns[i];
                if c.percent.is_some() {
                    let grow = c.percent_size(target) - c.min;
                    let delta = if increase[1] > 0 {
                        mul_div(distributable, grow, increase[1])
                    } else {
                        distributable / percent_count as Lu
                    };
                    deficit -= delta;
                    out[i] = c.min + delta;
                    last = Some(i);
                } else {
                    out[i] = c.min;
                }
            }
        }
        Guess::Specified => {
            let distributable = target - guess[1];
            deficit = distributable;
            for &i in &live {
                let c = columns[i];
                if c.percent.is_some() {
                    out[i] = c.percent_size(target);
                } else if c.constrained {
                    let delta = if increase[2] > 0 {
                        mul_div(distributable, c.max - c.min, increase[2])
                    } else {
                        distributable / fixed_count as Lu
                    };
                    deficit -= delta;
                    out[i] = c.min + delta;
                    last = Some(i);
                } else {
                    out[i] = c.min;
                }
            }
        }
        Guess::Max => {
            let distributable = target - guess[2];
            // 恰好等于最大猜测时（通常是 auto 宽度表格），直接取最大宽度，避免截断误差导致换行。
            let exact = target == guess[3];
            deficit = if exact { 0 } else { distributable };
            for &i in &live {
                let c = columns[i];
                if c.percent.is_some() {
                    out[i] = c.percent_size(target);
                } else if c.constrained || exact {
                    out[i] = c.max;
                } else {
                    let delta = if increase[3] > 0 {
                        mul_div(distributable, c.max - c.min, increase[3])
                    } else {
                        distributable / auto_count as Lu
                    };
                    deficit -= delta;
                    out[i] = c.min + delta;
                    last = Some(i);
                }
            }
        }
        Guess::AboveMax => {
            let distributable = target - guess[3];
            if auto_count > 0 {
                // 有 auto 列：auto 列按最大宽度比例增长。
                deficit = distributable;
                for &i in &live {
                    let c = columns[i];
                    if c.percent.is_some() {
                        out[i] = c.percent_size(target);
                    } else if c.constrained {
                        out[i] = c.max;
                    } else {
                        let delta = if total_auto_max > 0 {
                            mul_div(distributable, c.max, total_auto_max)
                        } else {
                            distributable / auto_count as Lu
                        };
                        deficit -= delta;
                        out[i] = c.max + delta;
                        last = Some(i);
                    }
                }
            } else if fixed_count > 0 && treat_as_constrained {
                // 只有受约束的目标才能把受约束列撑过指定宽度。
                deficit = distributable;
                for &i in &live {
                    let c = columns[i];
                    if c.percent.is_some() {
                        out[i] = c.percent_size(target);
                    } else {
                        let delta = if total_fixed_max > 0 {
                            mul_div(distributable, c.max, total_fixed_max)
                        } else {
                            distributable / fixed_count as Lu
                        };
                        deficit -= delta;
                        out[i] = c.max + delta;
                        last = Some(i);
                    }
                }
            } else if percent_count > 0 {
                // 余下的都是百分比列：按百分比比例增长，非百分比列在 Blink 中保持 0。
                // `LayoutUnit(distributable * percent / total_percent)` 是 float 运算。
                let mut left = distributable;
                let mut last_percent = None;
                for &i in &live {
                    let c = columns[i];
                    let Some(p) = c.percent else {
                        continue;
                    };
                    let delta = if total_percent != 0. {
                        lu_f32(to_f32(distributable) * p / total_percent)
                    } else {
                        distributable / percent_count as Lu
                    };
                    left -= delta;
                    out[i] = c.percent_size(target) + delta;
                    last_percent = Some(i);
                }
                // Blink 的判断写作 `if (remaining_deficit != 0 && last_computed_size)`：
                // 最后一个百分比列是第 0 列时余量不补（下标 0 为假）。照搬。
                if let Some(i) = last_percent {
                    if left != 0 && i != 0 {
                        out[i] += left;
                    }
                }
            }
        }
    }
    if deficit != 0 {
        if let Some(i) = last {
            out[i] += deficit;
        }
    }
    out
}

/// `table-layout: fixed` 的列宽（`SynchronizeAssignableTableInlineSizeAndColumnsFixed`）：
/// 1. 宽度非 0 的固定列取指定宽度；没有 auto 列且有余量时按比例放大到「目标减百分比列」，
///    总和超过目标时按比例缩小；
/// 2. 百分比列取百分比尺寸，没有 auto 列时放大、超出余量时缩小；
/// 3. auto 列平分剩余；全部列都是宽度 0 的受约束列时它们平分；
/// 4. 截断余量补给最后一个分到宽度的列。缩放系数都是 float。
pub(super) fn synchronize_fixed(target: Lu, columns: &[Constraint]) -> Vec<Lu> {
    let n = columns.len();
    let mut sizes = vec![0; n];
    if n == 0 {
        return sizes;
    }
    // 宽度为 0 的列被所有浏览器当作 auto。
    let treat_as_fixed = |c: &Constraint| c.is_fixed() && c.max != 0;
    let zero_constrained = |c: &Constraint| c.constrained && c.max == 0;
    let (mut percent_count, mut auto_count, mut fixed_count, mut zero_count) =
        (0usize, 0usize, 0usize, 0usize);
    let mut total_percent: Lu = 0;
    let mut total_fixed: Lu = 0;
    for c in columns {
        if c.percent.is_some() {
            percent_count += 1;
            total_percent += c.percent_size(target);
        } else if treat_as_fixed(c) {
            fixed_count += 1;
            total_fixed += c.max;
        } else if zero_constrained(c) {
            zero_count += 1;
        } else {
            auto_count += 1;
        }
    }
    let mut last: Option<usize> = None;
    let mut assigned: Lu = 0;
    if fixed_count > 0 {
        let mut scale: f32 = 1.;
        let mut scale_available = true;
        let target_fixed = (target - total_percent).max(0);
        let scale_up = total_fixed < target_fixed && auto_count == 0;
        let scale_down = total_fixed > target;
        if scale_up || scale_down {
            if total_fixed != 0 {
                scale = to_f32(target_fixed) / to_f32(total_fixed);
            } else {
                scale_available = false;
            }
        }
        for (i, c) in columns.iter().enumerate() {
            if !treat_as_fixed(c) {
                continue;
            }
            last = Some(i);
            sizes[i] = if scale_available {
                lu_f32(scale * to_f32(c.max))
            } else {
                lu_f32(to_f32(target) / fixed_count as f32)
            };
            assigned += sizes[i];
        }
    }
    if assigned >= target {
        return sizes;
    }
    if percent_count > 0 {
        let mut scale: f32 = 1.;
        let mut scale_available = true;
        let room = target - assigned;
        let scale_up = total_percent < room && auto_count == 0;
        let scale_down = total_percent > room;
        if scale_up || scale_down {
            if total_percent != 0 {
                scale = to_f32(room) / to_f32(total_percent);
            } else {
                scale_available = false;
            }
        }
        for (i, c) in columns.iter().enumerate() {
            if c.percent.is_none() {
                continue;
            }
            last = Some(i);
            sizes[i] = if scale_available {
                lu_f32(scale * to_f32(c.percent_size(target)))
            } else {
                lu_f32(to_f32(room) / percent_count as f32)
            };
            assigned += sizes[i];
        }
    }
    let distributing = target - assigned;
    let all_zero = zero_count == n;
    for (i, c) in columns.iter().enumerate() {
        if c.percent.is_some() || treat_as_fixed(c) {
            continue;
        }
        // 宽度为 0 的受约束列只在全部列都如此时增长。
        if zero_constrained(c) && !all_zero {
            continue;
        }
        last = Some(i);
        let count = if all_zero { zero_count } else { auto_count };
        sizes[i] = lu_f32(to_f32(distributing) / count as f32);
        assigned += sizes[i];
    }
    if let Some(i) = last {
        sizes[i] += target - assigned;
    }
    sizes
}

/// 跨列单元格可分配的列间距：第一个不可合并列之后，每个不可合并列一份。
fn inner_spacing(skip: &[bool], spacing: Lu) -> Lu {
    let live = skip.iter().filter(|s| !**s).count() as Lu;
    spacing * (live - 1).max(0)
}

/// 自动布局的跨列单元格（`DistributeColspanCellToColumnsAuto`）：先把百分比余量按最大宽度
/// 比例分给非百分比列，再用宽度分配算法分配最小宽度（目标视为受约束）与最大宽度
/// （目标是否受约束取决于单元格是否指定了宽度）。
pub(super) fn distribute_colspan_auto(
    columns: &mut [Constraint],
    skip: &[bool],
    cell: Constraint,
    spacing: Lu,
) {
    if columns.is_empty() {
        return;
    }
    let gaps = inner_spacing(skip, spacing);
    let cell_min = (cell.min - gaps).max(0);
    let cell_max = (cell.max - gaps).max(0);
    if let Some(cell_percent) = cell.percent {
        let mut columns_percent: f32 = 0.;
        let (mut all, mut percent_count, mut others) = (0usize, 0usize, 0usize);
        let mut others_max: Lu = 0;
        for (c, &s) in columns.iter_mut().zip(skip) {
            if !c.has_max {
                c.max = 0;
                c.has_max = true;
            }
            if !c.has_min {
                c.min = 0;
                c.has_min = true;
            }
            if s {
                continue;
            }
            all += 1;
            match c.percent {
                Some(p) => {
                    percent_count += 1;
                    columns_percent += p;
                }
                None => {
                    others += 1;
                    others_max += c.max;
                }
            }
        }
        let surplus = cell_percent - columns_percent;
        if surplus > 0. && all > percent_count {
            for (c, &s) in columns.iter_mut().zip(skip) {
                if s || c.percent.is_some() {
                    continue;
                }
                c.percent = Some(if others_max != 0 {
                    // float * LayoutUnit → float，再 / LayoutUnit → float。
                    surplus * to_f32(c.max) / to_f32(others_max)
                } else {
                    surplus / others as f32
                });
            }
        }
    }
    for c in columns.iter_mut() {
        c.settle();
    }
    let min_sizes = distribute_auto(cell_min, columns, skip, true);
    for (c, &m) in columns.iter_mut().zip(&min_sizes) {
        c.min = c.min.max(m);
    }
    let max_sizes = distribute_auto(cell_max, columns, skip, cell.constrained);
    for (c, &m) in columns.iter_mut().zip(&max_sizes) {
        c.max = c.min.max(c.max).max(m);
    }
}

/// 固定布局的跨列单元格（`DistributeColspanCellToColumnsFixed`）：单元格（减去内部间距）的
/// 宽度平分给尚无尺寸的列（float 除法后截断，余量补给最后一列）；最小宽度只在单元格
/// 指定了宽度时分配；百分比平分给既无百分比又不受约束的列。
pub(super) fn distribute_colspan_fixed(
    columns: &mut [Constraint],
    skip: &[bool],
    cell: Constraint,
    spacing: Lu,
) {
    let span = skip.iter().filter(|s| !**s).count();
    if span == 0 {
        return;
    }
    let gaps = inner_spacing(skip, spacing);
    let cell_min = if cell.constrained {
        (cell.min - gaps).max(0)
    } else {
        0
    };
    let cell_max = (cell.max - gaps).max(0);
    let new_min = lu_f32(to_f32(cell_min) / span as f32);
    let new_max = lu_f32(to_f32(cell_max) / span as f32);
    let new_percent = cell.percent.map(|p| p / span as f32);
    let mut left_min = cell_min;
    let mut left_max = cell_max;
    let mut last = None;
    for (i, (c, &s)) in columns.iter_mut().zip(skip).enumerate() {
        if s {
            continue;
        }
        last = Some(i);
        left_min -= new_min;
        left_max -= new_max;
        if !c.has_min {
            c.constrained |= cell.constrained;
            c.min = new_min;
            c.has_min = true;
        }
        if !c.has_max {
            c.constrained |= cell.constrained;
            c.max = new_max;
            c.has_max = true;
        }
        if c.percent.is_none() && !c.constrained {
            if let Some(p) = new_percent {
                c.percent = Some(p);
            }
        }
    }
    if let Some(i) = last {
        columns[i].min += left_min;
        columns[i].max += left_max;
    }
}

/// 网格的 (min, max) 行内尺寸，不含间距与表格边框（`ComputeGridInlineMinMax`）。
/// 固定布局中固定列的最小宽度取其最大宽度。`allow_percent`（`AllowColumnPercentages`）为真时，
/// 最大宽度还要能容纳百分比列：按各百分比列的 max/percent 与非百分比列占剩余百分比的比例推算
/// （float 运算）。
pub(super) fn grid_min_max(columns: &[Constraint], fixed: bool, allow_percent: bool) -> (Lu, Lu) {
    let mut min: Lu = 0;
    let mut max: Lu = 0;
    let mut percent_estimate: Lu = 0;
    let mut non_percent_max: Lu = 0;
    let mut percent_sum: f32 = 0.;
    for c in columns {
        if c.has_min {
            min += if fixed && c.is_fixed() { c.max } else { c.min };
            match c.percent {
                Some(p) if p > 0. => {
                    if c.max > 0 {
                        let estimate = lu_f32(100. / p * to_f32(c.max - c.percent_bp));
                        percent_estimate = percent_estimate.max(estimate);
                    }
                }
                _ => non_percent_max += c.max,
            }
        }
        if c.has_max {
            max += c.max;
        }
        if let Some(p) = c.percent {
            percent_sum += p;
        }
    }
    let percent_sum = percent_sum.min(100.);
    if percent_sum > 0. && allow_percent {
        let mut from_percent: Lu = 0;
        if non_percent_max != 0 {
            from_percent = if percent_sum == 100. {
                TABLE_MAX
            } else {
                lu_f32((100. / (100. - percent_sum)) * to_f32(non_percent_max))
            };
        }
        max = max.max(from_percent).max(percent_estimate);
    }
    (min, max.max(min))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto(min: f64, max: f64) -> Constraint {
        Constraint::cell(lu(min), lu(max), None, 0, false)
    }

    fn fixed(width: f64) -> Constraint {
        Constraint::cell(0, lu(width), None, 0, true)
    }

    #[test]
    fn exact_max_guess_uses_max_sizes() {
        let cols = [auto(10., 30.), auto(5., 20.)];
        let out = distribute_auto(lu(50.), &cols, &[false; 2], true);
        assert_eq!(out, vec![lu(30.), lu(20.)]);
    }

    #[test]
    fn between_min_and_max_grows_by_headroom() {
        let cols = [auto(10., 30.), auto(10., 10.)];
        let out = distribute_auto(lu(30.), &cols, &[false; 2], true);
        assert_eq!(out, vec![lu(20.), lu(10.)]);
    }

    #[test]
    fn above_max_grows_auto_columns_by_max() {
        let cols = [auto(0., 10.), auto(0., 30.)];
        let out = distribute_auto(lu(80.), &cols, &[false; 2], true);
        assert_eq!(out, vec![lu(20.), lu(60.)]);
    }

    #[test]
    fn percent_columns_take_their_share() {
        let mut p = auto(0., 10.);
        p.percent = Some(50.);
        let cols = [p, auto(0., 10.)];
        let out = distribute_auto(lu(100.), &cols, &[false; 2], true);
        assert_eq!(out[0], lu(50.));
        assert_eq!(out[1], lu(50.));
    }

    #[test]
    fn mergeable_columns_get_nothing() {
        let cols = [auto(10., 10.), auto(0., 0.)];
        let out = distribute_auto(lu(40.), &cols, &[false, true], true);
        assert_eq!(out, vec![lu(40.), 0]);
    }

    #[test]
    fn colspan_spreads_min_over_columns() {
        let mut cols = [auto(10., 10.), auto(10., 10.)];
        distribute_colspan_auto(&mut cols, &[false; 2], auto(40., 40.), lu(2.));
        assert_eq!(cols[0].min + cols[1].min, lu(38.));
    }

    /// 未受约束的跨列单元格不能把受约束列撑过指定宽度（max 分配的 treat 参数为假）。
    #[test]
    fn unconstrained_colspan_keeps_fixed_columns() {
        let mut cols = [fixed(20.), fixed(20.)];
        distribute_colspan_auto(&mut cols, &[false; 2], auto(10., 100.), 0);
        assert_eq!((cols[0].max, cols[1].max), (lu(20.), lu(20.)));
        let mut cols = [fixed(20.), fixed(20.)];
        let mut wide = fixed(100.);
        wide.min = lu(10.);
        distribute_colspan_auto(&mut cols, &[false; 2], wide, 0);
        assert_eq!((cols[0].max, cols[1].max), (lu(50.), lu(50.)));
    }

    /// 只剩百分比列时最后一列若为第 0 列，Blink 不补截断余量。
    #[test]
    fn above_max_percent_only_skips_remainder_on_first_column() {
        let mut p = auto(0., 0.);
        p.percent = Some(30.);
        let out = distribute_auto(lu(100.) + 1, &[p], &[false], true);
        // percent_size = 30px；余量 70px + 1/64 全给第 0 列的 delta 计算，但余数不补。
        let delta = lu_f32(to_f32(lu(70.) + 1) * 30. / 30.);
        assert_eq!(out[0], lu(30.) + delta);
    }

    #[test]
    fn fixed_layout_auto_columns_split_rest() {
        let out = synchronize_fixed(lu(100.), &[fixed(30.), auto(0., 0.), auto(0., 0.)]);
        assert_eq!(out, vec![lu(30.), lu(35.), lu(35.)]);
    }

    /// 没有 auto 列时固定列按比例放大到目标宽度。
    #[test]
    fn fixed_layout_scales_fixed_columns_without_auto() {
        let out = synchronize_fixed(lu(120.), &[fixed(20.), fixed(40.)]);
        assert_eq!(out, vec![lu(40.), lu(80.)]);
    }

    /// 固定布局跨列单元格平分到尚无尺寸的列，余量补给最后一列。
    #[test]
    fn fixed_colspan_splits_evenly() {
        let mut cols = [Constraint::default(); 3];
        distribute_colspan_fixed(&mut cols, &[false; 3], fixed(100.), 0);
        let third = lu_f32(100. / 3.);
        assert_eq!(cols[0].max, third);
        assert_eq!(cols[2].max, lu(100.) - 2 * third);
        assert!(cols.iter().all(|c| c.constrained));
    }

    /// 百分比总和超过 100%：auto 表格逐列截到剩余百分比，固定表格按比例缩放。
    #[test]
    fn percentages_clamp_to_hundred() {
        let mut a = auto(0., 0.);
        a.percent = Some(70.);
        let mut cols = [a, a];
        clamp_percentages(&mut cols, false);
        assert_eq!((cols[0].percent, cols[1].percent), (Some(70.), Some(30.)));
        let mut cols = [a, a];
        clamp_percentages(&mut cols, true);
        assert_eq!(cols[0].percent, Some(50.));
    }

    /// 百分比估算用 float：`LayoutUnit(100 / 30.f * 10px)`。
    #[test]
    fn grid_max_from_percent_uses_float() {
        let mut p = auto(10., 10.);
        p.percent = Some(30.);
        let (_, max) = grid_min_max(&[p], false, true);
        assert_eq!(max, lu_f32(100f32 / 30f32 * 10f32));
    }
}
