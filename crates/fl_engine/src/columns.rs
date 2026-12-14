//! CSS Multi-column Layout 1 §3。列数和列宽在得到容器的内容尺寸后才能确定。
//! 顺序分栏见 column_layout.rs；尚未进行列平衡。
use super::{
    eval_length_px, parse_length_percentage, split_top_level_ws, ComputedStyle, LengthContext,
    LengthPercentage,
};
use crate::text::floor_layout_unit;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Columns {
    count: Option<u32>,
    fill_auto: bool,
    pub(crate) avoid: bool,
    width: Option<f64>,
    // normal 在多栏中为 1em，在 flex 中为 0。
    gap: Option<LengthPercentage>,
}

impl Columns {
    pub(crate) fn active(&self) -> bool {
        self.count.is_some() || self.width.is_some()
    }

    pub(crate) fn sequential(&self) -> bool {
        self.active() && self.fill_auto
    }
    /// 声明的 `column-gap`（`normal` 为 `None`），供弹性布局按容器内容盒行内尺寸求百分比。
    pub(crate) fn gap_value(&self) -> Option<&LengthPercentage> {
        self.gap.as_ref()
    }
    pub(crate) fn gap_size(&self, available: f64, em: f64) -> f64 {
        floor_layout_unit(
            self.gap
                .as_ref()
                .map_or(em, |g| g.resolve(Some(available)))
                .max(0.),
        )
    }
    /// 返回一个列盒的可用行内尺寸。容器本身和绝对定位子盒的包含块不受影响。
    pub(crate) fn inline_size(&self, available: f64, em: f64) -> f64 {
        let gap = self.gap_size(available, em);
        let count = self.count.map(f64::from);
        let n = if let Some(width) = self.width {
            let fit = ((available + gap) / (floor_layout_unit(width).max(1.) + gap))
                .floor()
                .max(1.);
            count.map_or(fit, |n| n.min(fit))
        } else {
            count.unwrap_or(1.)
        };
        floor_layout_unit(((available + gap) / n - gap).max(0.))
    }
}

fn width(value: &str, ctx: LengthContext) -> Option<f64> {
    // 非零的无单位数不能当成长度，简写里它只能表示列数。
    if value.parse::<f64>().is_ok_and(|v| v != 0.) {
        return None;
    }
    eval_length_px(value, ctx).filter(|v| v.is_finite() && *v >= 0.)
}

fn count(value: &str) -> Option<u32> {
    value.parse().ok().filter(|&v| v > 0)
}

fn shorthand(value: &str, ctx: LengthContext) -> Option<(Option<u32>, Option<f64>)> {
    let parts = split_top_level_ws(value);
    if !(1..=2).contains(&parts.len()) {
        return None;
    }
    let (mut n, mut w) = (None, None);
    for part in parts {
        if part.eq_ignore_ascii_case("auto") {
            continue;
        }
        if let Some(k) = count(part) {
            n.replace(k).is_none().then_some(())?;
        } else {
            w.replace(width(part, ctx)?).is_none().then_some(())?;
        }
    }
    Some((n, w))
}

fn parse_gap(value: &str, ctx: LengthContext) -> Option<Option<LengthPercentage>> {
    if value.eq_ignore_ascii_case("normal") {
        return Some(None);
    }
    let gap = parse_length_percentage(value, ctx)?;
    match gap {
        LengthPercentage::Px(v) | LengthPercentage::Percent(v) if v < 0. => None,
        _ => Some(Some(gap)),
    }
}

/// 多栏与 flex 共用间距属性。简写有非法分量时整条忽略。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
    ctx: LengthContext,
) -> bool {
    let cols = &mut style.columns;
    let initial = matches!(value.to_ascii_lowercase().as_str(), "initial" | "unset");
    let inherit = value.eq_ignore_ascii_case("inherit");
    let auto = initial || value.eq_ignore_ascii_case("auto");
    match key.strip_prefix("-webkit-").unwrap_or(key) {
        "column-fill" => match value.to_ascii_lowercase().as_str() {
            "auto" => cols.fill_auto = true,
            "balance" | "balance-all" | "initial" | "unset" => cols.fill_auto = false,
            "inherit" => cols.fill_auto = parent.columns.fill_auto,
            _ => {}
        },
        "column-break-inside" | "break-inside" => match value.to_ascii_lowercase().as_str() {
            "avoid" | "avoid-column" => cols.avoid = true,
            "auto" | "avoid-page" | "initial" | "unset" => cols.avoid = false,
            "inherit" => cols.avoid = parent.columns.avoid,
            _ => {}
        },
        "orphans" | "widows" => {
            let old = if key == "orphans" {
                parent.orphans
            } else {
                parent.widows
            };
            let v = if initial && !value.eq_ignore_ascii_case("unset") {
                Some(2)
            } else if inherit || initial {
                Some(old)
            } else {
                count(value)
            };
            if let Some(n) = v {
                if key == "orphans" {
                    style.orphans = n;
                } else {
                    style.widows = n;
                }
            }
        }
        "columns" => {
            if inherit {
                cols.count = parent.columns.count;
                cols.width = parent.columns.width;
            } else if initial {
                cols.count = None;
                cols.width = None;
            } else if let Some((count, width)) = shorthand(value, ctx) {
                cols.count = count;
                cols.width = width;
            }
        }
        "column-count" => {
            if inherit {
                cols.count = parent.columns.count;
            } else if auto {
                cols.count = None;
            } else if let Some(n) = count(value) {
                cols.count = Some(n);
            }
        }
        "column-width" => {
            if inherit {
                cols.width = parent.columns.width;
            } else if auto {
                cols.width = None;
            } else if let Some(w) = width(value, ctx) {
                cols.width = Some(w);
            }
        }
        k @ ("gap" | "column-gap") => {
            if inherit {
                cols.gap.clone_from(&parent.columns.gap);
                style.gap = parent.gap;
                if k == "gap" {
                    style.row_gap = parent.row_gap;
                    style.flex_ext.row_gap.clone_from(&parent.flex_ext.row_gap);
                }
                return true;
            }
            let parts = split_top_level_ws(if initial { "normal" } else { value });
            let (row, col) = match parts.as_slice() {
                [one] => (*one, *one),
                [row, col] if k == "gap" => (*row, *col),
                _ => return true,
            };
            if let (Some(r), Some(c)) = (parse_gap(row, ctx), parse_gap(col, ctx)) {
                if k == "gap" {
                    style.row_gap = r.as_ref().map_or(0., |g| g.resolve(None).max(0.));
                    style.flex_ext.row_gap = r;
                }
                style.gap = c.as_ref().map_or(0., |g| g.resolve(None).max(0.));
                cols.gap = c;
            }
        }
        _ => return false,
    }
    true
}
