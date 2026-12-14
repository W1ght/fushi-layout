//! 表格的列宽与行高分配，按 Blink LayoutNG `table_layout_utils.cc` 的算法以 LayoutUnit
//! （1/64 CSS px 的整数）计算，保证除法截断与 Blink 一致，且全平台逐字节相同。
//!
//! - [`Constraint::encompass`]：单列单元格合并为列约束（`CellInlineConstraint::Encompass`）。
//! - [`distribute_auto`]：CSS Tables 3 §3.9.3 的宽度分配，按「最小、百分比、指定、最大、超出」
//!   五档猜测（`DistributeInlineSizeToComputedInlineSizeAuto`）。跨列单元格的分配复用它。
//! - [`distribute_fixed`]：`table-layout: fixed` 的分配（`...Fixed`）。
//! - [`distribute_rows`]：跨行单元格与表格高度多余量的行分配（`DistributeExcessBlockSizeToRows`）。

/// LayoutUnit 原始值（1/64 px）。
pub(super) type Lu = i64;

/// `LayoutUnit(float)`：向零截断。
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

/// `LayoutUnit::MulDiv`：64 位中间值，向零截断。
fn mul_div(v: Lu, m: Lu, d: Lu) -> Lu {
    if d == 0 {
        return 0;
    }
    (v as i128 * m as i128 / d as i128) as Lu
}

/// 一列（或一个单元格）的行内约束，尺寸含单元格的内边距与边框。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Constraint {
    pub min: Lu,
    pub max: Lu,
    /// 百分比宽度（0–100）。
    pub percent: Option<f64>,
    /// 有非百分比、非 auto 的指定宽度。
    pub constrained: bool,
}

impl Constraint {
    /// CSS Tables 3：「只跨这一列的单元格中有任何一个指定了非 auto、非百分比的宽度，该列受约束」。
    pub fn encompass(&mut self, other: Constraint) {
        if self.constrained == other.constrained {
            self.max = self.max.max(other.max);
        } else if self.constrained {
            self.max = self.max.max(other.min);
        } else {
            self.max = self.min.max(other.max);
        }
        self.min = self.min.max(other.min);
        self.max = self.max.max(self.min);
        self.constrained |= other.constrained;
        self.percent = match (self.percent, other.percent) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }

    /// `Column::ResolvePercentInlineSize`：百分比尺寸不小于列的最小宽度。
    fn percent_size(&self, target: Lu) -> Lu {
        let p = self.percent.unwrap_or(0.);
        self.min.max((p * target as f64 / 100.).trunc() as Lu)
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
/// `as_constrained` 为真时（跨列分配），没有 auto 列也允许增长受约束列。
pub(super) fn distribute_auto(
    target: Lu,
    columns: &[Constraint],
    skip: &[bool],
    as_constrained: bool,
) -> Vec<Lu> {
    let mut out = vec![0; columns.len()];
    let live: Vec<usize> = (0..columns.len()).filter(|&i| !skip[i]).collect();
    if live.is_empty() {
        return out;
    }
    let mut guess: [Lu; 4] = [0; 4];
    let mut increase: [Lu; 4] = [0; 4];
    let (mut percent_count, mut fixed_count, mut auto_count) = (0usize, 0usize, 0usize);
    let mut total_percent = 0f64;
    let mut total_auto_max: Lu = 0;
    let mut total_fixed_max: Lu = 0;
    // 先用未夹紧的目标求百分比猜测，再按最小猜测抬高目标（Blink 同序）。
    let target_for_percent = target;
    for &i in &live {
        let c = columns[i];
        if c.percent.is_some() {
            percent_count += 1;
            total_percent += c.percent.unwrap_or(0.);
            let p = c.percent_size(target_for_percent);
            guess[0] += c.min;
            guess[1] += p;
            guess[2] += p;
            guess[3] += p;
            increase[1] += p - c.min;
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
            deficit = distributable;
            let grow_fixed =
                auto_count == 0 && fixed_count > 0 && (as_constrained || percent_count == 0);
            for &i in &live {
                let c = columns[i];
                if auto_count > 0 {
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
                } else if grow_fixed {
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
                } else if percent_count > 0 {
                    // 余下的都是百分比列（以及不能增长的受约束列）：按百分比比例增长。
                    if let Some(p) = c.percent {
                        let delta = if total_percent > 0. {
                            (distributable as f64 * p / total_percent).trunc() as Lu
                        } else {
                            distributable / percent_count as Lu
                        };
                        deficit -= delta;
                        out[i] = c.percent_size(target) + delta;
                        last = Some(i);
                    } else {
                        out[i] = c.max;
                    }
                } else {
                    out[i] = c.max;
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

/// `table-layout: fixed` 的列宽：受约束列与百分比列先取各自宽度，auto 列平分余量；
/// 没有 auto 列时，余量按受约束列的宽度比例增长，再没有时按百分比比例增长，否则平分。
pub(super) fn distribute_fixed(target: Lu, columns: &[Constraint], skip: &[bool]) -> Vec<Lu> {
    let mut out = vec![0; columns.len()];
    let live: Vec<usize> = (0..columns.len()).filter(|&i| !skip[i]).collect();
    if live.is_empty() {
        return out;
    }
    let mut used: Lu = 0;
    let mut auto = Vec::new();
    let mut fixed = Vec::new();
    let mut percent = Vec::new();
    let mut total_percent = 0f64;
    for &i in &live {
        let c = columns[i];
        if let Some(p) = c.percent {
            out[i] = (p * target as f64 / 100.).trunc() as Lu;
            total_percent += p;
            percent.push(i);
        } else if c.constrained {
            out[i] = c.max;
            fixed.push(i);
        } else {
            auto.push(i);
        }
        used += out[i];
    }
    let mut extra = target - used;
    if extra < 0 && !percent.is_empty() {
        // 百分比列先收缩，受约束列保持原宽（表格随之变宽）。
        let percent_sum: Lu = percent.iter().map(|&i| out[i]).sum();
        let shrink = (-extra).min(percent_sum);
        let mut left = shrink;
        for (k, &i) in percent.iter().enumerate() {
            let delta = if k + 1 == percent.len() {
                left
            } else {
                mul_div(shrink, out[i], percent_sum)
            };
            out[i] -= delta;
            left -= delta;
        }
        extra += shrink;
    }
    if extra <= 0 {
        return out;
    }
    let spread = |out: &mut Vec<Lu>, set: &[usize], weight: &dyn Fn(usize) -> f64| {
        let total: f64 = set.iter().map(|&i| weight(i)).sum();
        let mut left = extra;
        for (k, &i) in set.iter().enumerate() {
            let delta = if k + 1 == set.len() {
                left
            } else if total > 0. {
                (extra as f64 * weight(i) / total).trunc() as Lu
            } else {
                extra / set.len() as Lu
            };
            out[i] += delta;
            left -= delta;
        }
    };
    if !auto.is_empty() {
        spread(&mut out, &auto, &|_| 1.);
    } else if !fixed.is_empty() {
        let widths = out.clone();
        spread(&mut out, &fixed, &|i| widths[i] as f64);
    } else if total_percent > 0. {
        spread(&mut out, &percent, &|i| columns[i].percent.unwrap_or(0.));
    } else {
        spread(&mut out, &live, &|_| 1.);
    }
    out
}

/// 跨列单元格（`DistributeColspanCellToColumnsAuto`）：依次分配百分比、最小宽度与最大宽度。
/// `spacing` 是列间距；可合并列不占间距。
pub(super) fn distribute_colspan(
    columns: &mut [Constraint],
    skip: &[bool],
    cell: Constraint,
    spacing: Lu,
) {
    let live = skip.iter().filter(|s| !**s).count();
    if live == 0 {
        return;
    }
    let gaps = spacing * (live as Lu - 1);
    if let Some(cell_percent) = cell.percent {
        let mut columns_percent = 0.;
        let mut others = 0usize;
        let mut others_max: Lu = 0;
        for (c, &s) in columns.iter().zip(skip) {
            if s {
                continue;
            }
            match c.percent {
                Some(p) => columns_percent += p,
                None => {
                    others += 1;
                    others_max += c.max;
                }
            }
        }
        let surplus = cell_percent - columns_percent;
        if surplus > 0. && others > 0 {
            for (c, &s) in columns.iter_mut().zip(skip) {
                if s || c.percent.is_some() {
                    continue;
                }
                c.percent = Some(if others_max > 0 {
                    surplus * c.max as f64 / others_max as f64
                } else {
                    surplus / others as f64
                });
            }
        }
    }
    let min_sizes = distribute_auto((cell.min - gaps).max(0), columns, skip, true);
    for (c, &m) in columns.iter_mut().zip(&min_sizes) {
        c.min = c.min.max(m);
        c.max = c.max.max(c.min);
    }
    let max_sizes = distribute_auto((cell.max - gaps).max(0), columns, skip, true);
    for ((c, &m), &s) in columns.iter_mut().zip(&max_sizes).zip(skip) {
        if !s {
            c.max = c.max.max(m);
        }
    }
}

/// 网格的 (min, max) 行内尺寸，不含间距与表格边框（`ComputeGridInlineMinMax`）。
/// auto 表格的最大宽度还要能容纳百分比列：按各百分比列的 max/percent 与非百分比列
/// 占剩余百分比的比例推算。
pub(super) fn grid_min_max(columns: &[Constraint], skip: &[bool], fixed: bool) -> (Lu, Lu) {
    /// Blink `kTableMaxInlineSize`。
    const TABLE_MAX: Lu = 1_000_000 * 64;
    let mut min: Lu = 0;
    let mut max: Lu = 0;
    let mut percent_max: Lu = 0;
    let mut remaining_max: Lu = 0;
    let mut remaining_percent = 100f64;
    for (c, &s) in columns.iter().zip(skip) {
        if s {
            continue;
        }
        min += c.min;
        max += c.max;
        match c.percent {
            Some(p) if p > 0. => {
                if c.max > 0 {
                    percent_max = percent_max.max((c.max as f64 * 100. / p).trunc() as Lu);
                }
                remaining_percent -= p;
            }
            Some(_) => remaining_max += c.max,
            None => remaining_max += c.max,
        }
    }
    if !fixed {
        max = max.max(percent_max);
        let remaining_percent = remaining_percent.clamp(0., 100.);
        if remaining_max > 0 && remaining_percent < 100. {
            let estimate = if remaining_percent > 0. {
                ((remaining_max as f64) * 100. / remaining_percent).trunc() as Lu
            } else {
                TABLE_MAX
            };
            max = max.max(estimate.min(TABLE_MAX));
        }
    }
    (min, max.max(min))
}

/// 行的块轴约束。
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RowSize {
    pub size: Lu,
    /// 行（或其单元格）指定了确定高度。
    pub constrained: bool,
}

/// 把 `desired` 减去行高与行间距后的多余量分给 `rows`（`DistributeExcessBlockSizeToRows`）。
/// 顺序：不受约束的非空行按高度比例；全为空时平分给不受约束的空行；
/// 否则按高度比例分给全部非空行；仍没有时平分给全部行。余量补给最后一个接收行。
pub(super) fn distribute_rows(rows: &mut [RowSize], desired: Lu, spacing: Lu) {
    if rows.is_empty() {
        return;
    }
    let used: Lu = rows.iter().map(|r| r.size).sum::<Lu>() + spacing * (rows.len() as Lu - 1);
    let extra = desired - used;
    if extra <= 0 {
        return;
    }
    let unconstrained: Vec<usize> = (0..rows.len())
        .filter(|&i| !rows[i].constrained && rows[i].size > 0)
        .collect();
    let empty_free: Vec<usize> = (0..rows.len())
        .filter(|&i| !rows[i].constrained && rows[i].size == 0)
        .collect();
    let non_empty: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].size > 0).collect();
    let (set, proportional): (Vec<usize>, bool) = if !unconstrained.is_empty() {
        (unconstrained, true)
    } else if !empty_free.is_empty() && non_empty.is_empty() {
        (empty_free, false)
    } else if !non_empty.is_empty() {
        (non_empty, true)
    } else {
        ((0..rows.len()).collect(), false)
    };
    let total: Lu = set.iter().map(|&i| rows[i].size).sum();
    let mut left = extra;
    for (k, &i) in set.iter().enumerate() {
        let delta = if k + 1 == set.len() {
            left
        } else if proportional && total > 0 {
            mul_div(extra, rows[i].size, total)
        } else {
            extra / set.len() as Lu
        };
        rows[i].size += delta;
        left -= delta;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto(min: f64, max: f64) -> Constraint {
        Constraint {
            min: lu(min),
            max: lu(max),
            percent: None,
            constrained: false,
        }
    }

    #[test]
    fn exact_max_guess_uses_max_sizes() {
        let cols = [auto(10., 30.), auto(5., 20.)];
        let out = distribute_auto(lu(50.), &cols, &[false; 2], false);
        assert_eq!(out, vec![lu(30.), lu(20.)]);
    }

    #[test]
    fn between_min_and_max_grows_by_headroom() {
        let cols = [auto(10., 30.), auto(10., 10.)];
        let out = distribute_auto(lu(30.), &cols, &[false; 2], false);
        assert_eq!(out, vec![lu(20.), lu(10.)]);
    }

    #[test]
    fn above_max_grows_auto_columns_by_max() {
        let cols = [auto(0., 10.), auto(0., 30.)];
        let out = distribute_auto(lu(80.), &cols, &[false; 2], false);
        assert_eq!(out, vec![lu(20.), lu(60.)]);
    }

    #[test]
    fn percent_columns_take_their_share() {
        let mut p = auto(0., 10.);
        p.percent = Some(50.);
        let cols = [p, auto(0., 10.)];
        let out = distribute_auto(lu(100.), &cols, &[false; 2], false);
        assert_eq!(out[0], lu(50.));
        assert_eq!(out[1], lu(50.));
    }

    #[test]
    fn mergeable_columns_get_nothing() {
        let cols = [auto(10., 10.), auto(0., 0.)];
        let out = distribute_auto(lu(40.), &cols, &[false, true], false);
        assert_eq!(out, vec![lu(40.), 0]);
    }

    #[test]
    fn colspan_spreads_min_over_columns() {
        let mut cols = [auto(10., 10.), auto(10., 10.)];
        distribute_colspan(&mut cols, &[false; 2], auto(40., 40.), lu(2.));
        assert_eq!(cols[0].min + cols[1].min, lu(38.));
    }

    #[test]
    fn rows_grow_in_proportion() {
        let mut rows = [
            RowSize {
                size: lu(10.),
                constrained: false,
            },
            RowSize {
                size: lu(30.),
                constrained: false,
            },
        ];
        distribute_rows(&mut rows, lu(80.), 0);
        assert_eq!((rows[0].size, rows[1].size), (lu(20.), lu(60.)));
    }

    #[test]
    fn fixed_layout_auto_columns_split_rest() {
        let fixed = Constraint {
            min: 0,
            max: lu(30.),
            percent: None,
            constrained: true,
        };
        let out = distribute_fixed(lu(100.), &[fixed, auto(0., 0.), auto(0., 0.)], &[false; 3]);
        assert_eq!(out, vec![lu(30.), lu(35.), lu(35.)]);
    }
}
