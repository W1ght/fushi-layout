//! 弹性布局专用计算值（CSS Flexbox 1、CSS Box Alignment 3），以及弹性与网格共用的项目自身对齐
//! （`align-items / align-self` 写入 [`ComputedStyle`]，`justify-*` 由 grid_style 写入网格字段，
//! 两者用同一个 [`parse_self_alignment`]）。
//!
//! 基础字段（`flex_direction`、`flex_grow` 等）仍在 [`ComputedStyle`] 上；这里补齐 Blink
//! `FlexLayoutAlgorithm` 读取、而旧字段表达不了的部分：
//! - `flex-wrap: wrap-reverse`（交叉轴起止互换，行序反转）；
//! - `align-content` 全部取值与 `safe` 溢出对齐；
//! - `justify-content` 的 `start / end / left / right` 与 `safe`；
//! - `align-items / align-self` 的 `last baseline`、`start / end / self-start / self-end` 与 `safe`；
//! - `flex-basis: content`；
//! - `row-gap` 的百分比（相对容器内容盒块尺寸，不确定时为 0）；
//! - `place-content / place-items / place-self` 简写。
use super::{
    parse_length_or_auto, parse_length_percentage, split_top_level_ws, AlignItems, ComputedStyle,
    FlexDirection, JustifyContent, LengthContext, LengthOrAuto, LengthPercentage,
};

/// CSS Box Alignment 3 `align-content`（弹性容器子集）。`normal` 在弹性容器中按 `stretch` 处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlignContent {
    #[default]
    Normal,
    Stretch,
    FlexStart,
    FlexEnd,
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// 弹性容器 / 项目的扩展计算值，均不继承。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct FlexExt {
    /// `flex-wrap: wrap-reverse`（此时 `ComputedStyle::flex_wrap` 也为 true）。
    pub(crate) wrap_reverse: bool,
    /// `flex-basis: content`（此时 `ComputedStyle::flex_basis` 为 `Auto`）。
    pub(crate) basis_content: bool,
    pub(crate) align_content: AlignContent,
    pub(crate) align_content_safe: bool,
    pub(crate) justify_safe: bool,
    pub(crate) align_items_safe: bool,
    pub(crate) align_self_safe: bool,
    /// `row-gap` 的声明值（`normal` 为 `None`）；百分比要到布局时按容器块尺寸求值。
    pub(crate) row_gap: Option<LengthPercentage>,
}

/// 去掉 `safe` / `unsafe` 溢出对齐前缀，返回 (是否 safe, 其余部分)。
fn strip_overflow(val: &str) -> (bool, String) {
    let lower = val.trim().to_ascii_lowercase();
    let toks = split_top_level_ws(&lower);
    match toks.first().copied() {
        Some("safe") => (true, toks[1..].join(" ")),
        Some("unsafe") => (false, toks[1..].join(" ")),
        _ => (false, toks.join(" ")),
    }
}

fn parse_justify(val: &str) -> Option<(JustifyContent, bool)> {
    let (safe, rest) = strip_overflow(val);
    let j = match rest.as_str() {
        // `normal` 与 `stretch` 在弹性容器中都退化为 flex-start（Blink 的 kStretch 分布回退）。
        "flex-start" | "normal" | "stretch" => JustifyContent::FlexStart,
        "flex-end" => JustifyContent::FlexEnd,
        "start" => JustifyContent::Start,
        "end" => JustifyContent::End,
        "left" => JustifyContent::Left,
        "right" => JustifyContent::Right,
        "center" => JustifyContent::Center,
        "space-between" => JustifyContent::SpaceBetween,
        "space-around" => JustifyContent::SpaceAround,
        "space-evenly" => JustifyContent::SpaceEvenly,
        _ => return None,
    };
    Some((j, safe))
}

fn parse_align_content(val: &str) -> Option<(AlignContent, bool)> {
    let (safe, rest) = strip_overflow(val);
    let a = match rest.as_str() {
        "normal" => AlignContent::Normal,
        "stretch" => AlignContent::Stretch,
        "flex-start" => AlignContent::FlexStart,
        "flex-end" => AlignContent::FlexEnd,
        // `baseline` 内容对齐在弹性容器中回退为 start。
        "start" | "baseline" | "first baseline" => AlignContent::Start,
        "end" | "last baseline" => AlignContent::End,
        "center" => AlignContent::Center,
        "space-between" => AlignContent::SpaceBetween,
        "space-around" => AlignContent::SpaceAround,
        "space-evenly" => AlignContent::SpaceEvenly,
        _ => return None,
    };
    Some((a, safe))
}

/// 项目自身对齐 `align-* / justify-*` 的取值（CSS Box Alignment 3 §6.1），返回 (对齐, 是否 safe)。
/// `left / right` 只对 `justify-*` 合法，由调用方按轴过滤；`legacy` 由 `justify-items` 自行处理。
pub(crate) fn parse_self_alignment(val: &str) -> Option<(AlignItems, bool)> {
    let (safe, rest) = strip_overflow(val);
    let a = match rest.as_str() {
        "auto" => AlignItems::Auto,
        "normal" => AlignItems::Normal,
        "stretch" => AlignItems::Stretch,
        "flex-start" => AlignItems::FlexStart,
        "flex-end" => AlignItems::FlexEnd,
        // 项目与容器书写模式相同时 self-start / self-end 等同 start / end。
        "start" | "self-start" => AlignItems::Start,
        "end" | "self-end" => AlignItems::End,
        "center" => AlignItems::Center,
        "baseline" | "first baseline" => AlignItems::Baseline,
        "last baseline" => AlignItems::LastBaseline,
        "left" => AlignItems::Left,
        "right" => AlignItems::Right,
        _ => return None,
    };
    Some((a, safe))
}

/// `align-*` 轴的取值：不接受 `left / right`。
fn parse_align_item(val: &str) -> Option<(AlignItems, bool)> {
    parse_self_alignment(val).filter(|(a, _)| !matches!(a, AlignItems::Left | AlignItems::Right))
}

fn set_wrap(style: &mut ComputedStyle, tok: &str) -> bool {
    match tok {
        "nowrap" => (style.flex_wrap, style.flex_ext.wrap_reverse) = (false, false),
        "wrap" => (style.flex_wrap, style.flex_ext.wrap_reverse) = (true, false),
        "wrap-reverse" => (style.flex_wrap, style.flex_ext.wrap_reverse) = (true, true),
        _ => return false,
    }
    true
}

fn set_basis(style: &mut ComputedStyle, tok: &str, ctx: LengthContext) -> bool {
    if tok.eq_ignore_ascii_case("content") {
        style.flex_basis = LengthOrAuto::Auto;
        style.flex_ext.basis_content = true;
        return true;
    }
    match parse_length_or_auto(tok, ctx) {
        Some(l) => {
            style.flex_basis = l;
            style.flex_ext.basis_content = false;
            true
        }
        None => false,
    }
}

/// 解析 `row-gap` 声明值；`normal` 为 `Some(None)`，非法为 `None`。
pub(super) fn parse_row_gap(val: &str, ctx: LengthContext) -> Option<Option<LengthPercentage>> {
    if val.trim().eq_ignore_ascii_case("normal") {
        return Some(None);
    }
    match parse_length_percentage(val, ctx)? {
        LengthPercentage::Px(v) | LengthPercentage::Percent(v) if v < 0. => None,
        g => Some(Some(g)),
    }
}

/// 处理本模块接管的声明，返回 `key` 是否属于本类。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    let lower = val.trim().to_ascii_lowercase();
    // 非继承属性的 CSS 全局关键字：inherit 取父值，其余取初始值（items 为 normal，self 为 auto）。
    let inherit = lower == "inherit";
    let initial = matches!(lower.as_str(), "initial" | "unset" | "revert");
    match key {
        "flex-wrap" => {
            set_wrap(style, &lower);
        }
        "flex-flow" => {
            for tok in split_top_level_ws(&lower) {
                match tok {
                    "row" => style.flex_direction = FlexDirection::Row,
                    "row-reverse" => style.flex_direction = FlexDirection::RowReverse,
                    "column" => style.flex_direction = FlexDirection::Column,
                    "column-reverse" => style.flex_direction = FlexDirection::ColumnReverse,
                    other => {
                        set_wrap(style, other);
                    }
                }
            }
        }
        "justify-content" => {
            if let Some((j, safe)) = parse_justify(&lower) {
                style.justify_content = j;
                style.flex_ext.justify_safe = safe;
            }
        }
        "align-content" => {
            if let Some((a, safe)) = parse_align_content(&lower) {
                style.flex_ext.align_content = a;
                style.flex_ext.align_content_safe = safe;
            }
        }
        "place-content" => {
            // `place-content: <align-content> <justify-content>?`；单值时两者相同
            // （`baseline` 单值时 justify 取 start）。
            let toks = split_top_level_ws(&lower);
            let split = match toks.first().copied() {
                Some("safe" | "unsafe" | "first" | "last") => 2,
                _ => 1,
            };
            let (a_part, j_part) = toks.split_at(split.min(toks.len()));
            let a_str = a_part.join(" ");
            let j_str = if j_part.is_empty() {
                a_str
                    .replace("first baseline", "start")
                    .replace("baseline", "start")
            } else {
                j_part.join(" ")
            };
            if let (Some((a, a_safe)), Some((j, j_safe))) =
                (parse_align_content(&a_str), parse_justify(&j_str))
            {
                style.flex_ext.align_content = a;
                style.flex_ext.align_content_safe = a_safe;
                style.justify_content = j;
                style.flex_ext.justify_safe = j_safe;
            }
        }
        "align-items" => {
            if inherit || initial {
                style.align_items = if inherit {
                    parent.align_items
                } else {
                    AlignItems::Normal
                };
                style.flex_ext.align_items_safe = inherit && parent.flex_ext.align_items_safe;
            } else if let Some((a, safe)) = parse_align_item(&lower) {
                if a != AlignItems::Auto {
                    style.align_items = a;
                    style.flex_ext.align_items_safe = safe;
                }
            }
        }
        "align-self" => {
            if inherit || initial {
                style.align_self = if inherit {
                    parent.align_self
                } else {
                    AlignItems::Auto
                };
                style.flex_ext.align_self_safe = inherit && parent.flex_ext.align_self_safe;
            } else if let Some((a, safe)) = parse_align_item(&lower) {
                style.align_self = a;
                style.flex_ext.align_self_safe = safe;
            }
        }
        "place-items" | "place-self" => {
            // 只取第一个分量（交叉轴）；`justify-items / justify-self` 对弹性项目无效。
            let toks = split_top_level_ws(&lower);
            let take = match toks.first().copied() {
                Some("safe" | "unsafe" | "first" | "last") => 2,
                _ => 1,
            };
            let first = toks[..take.min(toks.len())].join(" ");
            if let Some((a, safe)) = parse_align_item(&first) {
                if key == "place-items" {
                    if a != AlignItems::Auto {
                        style.align_items = a;
                        style.flex_ext.align_items_safe = safe;
                    }
                } else {
                    style.align_self = a;
                    style.flex_ext.align_self_safe = safe;
                }
            }
        }
        "flex-basis" => {
            set_basis(style, &lower, ctx);
        }
        "flex" => {
            // CSS Flexbox §7.1.1：`none` = 0 0 auto，`auto` = 1 1 auto，
            // 单个数字 = <n> 1 0%，其余按 <grow> <shrink>? <basis>? 解析；basis 可为 `content`。
            match lower.as_str() {
                "none" => {
                    (style.flex_grow, style.flex_shrink) = (0.0, 0.0);
                    set_basis(style, "auto", ctx);
                }
                "auto" => {
                    (style.flex_grow, style.flex_shrink) = (1.0, 1.0);
                    set_basis(style, "auto", ctx);
                }
                "initial" => {
                    (style.flex_grow, style.flex_shrink) = (0.0, 1.0);
                    set_basis(style, "auto", ctx);
                }
                _ => {
                    let mut nums: Vec<f64> = Vec::new();
                    let mut basis: Option<&str> = None;
                    let mut valid = true;
                    for tok in split_top_level_ws(&lower) {
                        match tok.parse::<f64>() {
                            Ok(n) if nums.len() < 2 && n.is_finite() && n >= 0.0 => nums.push(n),
                            _ if basis.is_none()
                                && (tok == "content"
                                    || parse_length_or_auto(tok, ctx).is_some()) =>
                            {
                                basis = Some(tok)
                            }
                            _ => valid = false,
                        }
                    }
                    if !valid {
                        return true;
                    }
                    if let Some(&g) = nums.first() {
                        style.flex_grow = g;
                        style.flex_shrink = nums.get(1).copied().unwrap_or(1.0);
                        set_basis(style, basis.unwrap_or("0%"), ctx);
                    } else if let Some(b) = basis {
                        (style.flex_grow, style.flex_shrink) = (1.0, 1.0);
                        set_basis(style, b, ctx);
                    }
                }
            }
        }
        _ => return false,
    }
    true
}
