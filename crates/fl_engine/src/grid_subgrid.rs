//! subgrid 的轴对应与轨道换算（CSS Grid 2 §9；Blink `GridLayoutSubtree` /
//! `GridLayoutTrackCollection::CreateSubgridTrackCollection`）：
//! - 子网格的每个「被沿用的轴」对应父网格里物理方向相同的轴；书写模式正交时，
//!   子网格的列轴对应父网格的行轴，反之亦然；
//! - 两轴的推进方向相反（如 `direction` 不同、`vertical-rl` 的行轴对父网格自左向右的列轴）时，
//!   线与轨道顺序整体倒转；
//! - 子网格自身的间距与父网格不同时，每个内侧间隙的差额一半记到两侧轨道上，
//!   线的位置相对父网格保持居中，首尾轨道外侧不受影响。
//!
//! 纯函数，不依赖排版上下文。
use super::{Direction, WritingMode};

/// 网格某一轴的物理方向：`(是否沿物理水平, 是否从右 / 下往左 / 上推进)`。
pub(super) fn axis_physical(wm: WritingMode, dir: Direction, columns: bool) -> (bool, bool) {
    let rtl = dir == Direction::Rtl;
    match (wm, columns) {
        (WritingMode::HorizontalTb, true) => (true, rtl),
        (WritingMode::HorizontalTb, false) => (false, false),
        (_, true) => (false, rtl),
        (WritingMode::VerticalRl, false) => (true, true),
        (_, false) => (true, false),
    }
}

/// 一个网格项目作为 subgrid 时与父网格的轴对应。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SubgridMap {
    /// 子网格的书写模式与父网格正交（列轴对应父网格的行轴）。
    pub orthogonal: bool,
    /// 父网格的列轴 / 行轴是否被沿用；`Some(倒转)`。
    pub columns: Option<bool>,
    pub rows: Option<bool>,
}

impl SubgridMap {
    pub(super) fn any(&self) -> bool {
        self.columns.is_some() || self.rows.is_some()
    }

    /// 父网格的某一轴在子网格里对应的轴是不是子网格的列轴。
    pub(super) fn own_columns(&self, parent_columns: bool) -> bool {
        parent_columns != self.orthogonal
    }

    /// 父网格该轴是否被沿用，以及是否倒转。
    pub(super) fn axis(&self, parent_columns: bool) -> Option<bool> {
        if parent_columns {
            self.columns
        } else {
            self.rows
        }
    }
}

/// 按父、子两个网格的书写模式与方向求轴对应。`sub_columns / sub_rows` 为子网格自身
/// 两轴的 `grid-template-*` 是否为 `subgrid`。
pub(super) fn map(
    parent_wm: WritingMode,
    parent_dir: Direction,
    sub_wm: WritingMode,
    sub_dir: Direction,
    sub_columns: bool,
    sub_rows: bool,
) -> SubgridMap {
    let orthogonal = parent_wm.is_vertical() != sub_wm.is_vertical();
    let mut m = SubgridMap {
        orthogonal,
        columns: None,
        rows: None,
    };
    for parent_columns in [true, false] {
        let own_columns = parent_columns != orthogonal;
        let subgridded = if own_columns { sub_columns } else { sub_rows };
        if !subgridded {
            continue;
        }
        let (_, parent_rev) = axis_physical(parent_wm, parent_dir, parent_columns);
        let (_, own_rev) = axis_physical(sub_wm, sub_dir, own_columns);
        let reversed = Some(parent_rev != own_rev);
        if parent_columns {
            m.columns = reversed;
        } else {
            m.rows = reversed;
        }
    }
    m
}

/// 子网格间距与父网格间距之差的一半（每个内侧间隙两侧各承担一半）。
pub(super) fn gap_delta(own_gap: f64, parent_gap: f64) -> f64 {
    (own_gap - parent_gap) / 2.
}

/// 把父网格交下来的轨道换成子网格自己的轨道：每条轨道在与内侧间隙相邻的每一侧
/// 减去 `delta`（子网格间距更小时 `delta` 为负，轨道变宽），不小于 0。
pub(super) fn adjust_for_gap(sizes: &[f64], delta: f64) -> Vec<f64> {
    let n = sizes.len();
    sizes
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let inner = usize::from(i > 0) + usize::from(i + 1 < n);
            (s - delta * inner as f64).max(0.)
        })
        .collect()
}

/// 子网格内项目贡献到父网格时，跨越区间每个与内侧间隙相邻的端点要补上的 `delta`
/// （与 [`adjust_for_gap`] 对应：项目区域比父轨道之和少了这两段）。
pub(super) fn inner_edges(start: usize, end: usize, count: usize) -> usize {
    usize::from(start > 0) + usize::from(end < count)
}

/// 倒转轴上的区间：`[a, b)` 换成 `[n - b, n - a)`。
pub(super) fn flip(span: (usize, usize), n: usize, reversed: bool) -> (usize, usize) {
    if reversed {
        (n.saturating_sub(span.1), n.saturating_sub(span.0))
    } else {
        span
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orthogonal_subgrid_swaps_axes() {
        // 横排父网格里的 vertical-rl 子网格：子网格的行轴（物理水平、自右向左）对应父网格的列轴。
        let m = map(
            WritingMode::HorizontalTb,
            Direction::Ltr,
            WritingMode::VerticalRl,
            Direction::Ltr,
            false,
            true,
        );
        assert!(m.orthogonal);
        assert_eq!(m.columns, Some(true));
        assert_eq!(m.rows, None);
        // vertical-lr 的行轴自左向右，与父网格列轴同向。
        let m = map(
            WritingMode::HorizontalTb,
            Direction::Ltr,
            WritingMode::VerticalLr,
            Direction::Ltr,
            true,
            true,
        );
        assert_eq!((m.columns, m.rows), (Some(false), Some(false)));
        // 同书写模式、方向相反：列轴倒转。
        let m = map(
            WritingMode::HorizontalTb,
            Direction::Ltr,
            WritingMode::HorizontalTb,
            Direction::Rtl,
            true,
            false,
        );
        assert_eq!(m.columns, Some(true));
    }

    #[test]
    fn own_gap_moves_half_the_difference_into_each_side() {
        // 父网格 10px 间距，子网格 20px：内侧轨道两侧各让出 5px，首尾轨道只让一侧。
        let d = gap_delta(20., 10.);
        assert_eq!(adjust_for_gap(&[50., 50., 50.], d), vec![45., 40., 45.]);
        // 线位置：45 + 20 = 65 = 父网格 50 + 10 + 5，间隙相对父网格居中。
        assert_eq!(inner_edges(0, 3, 3), 0);
        assert_eq!(inner_edges(1, 2, 3), 2);
        assert_eq!(flip((0, 1), 3, true), (2, 3));
    }
}
