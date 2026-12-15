//! CSS 表格格式化所需的显示角色和表格自身的属性（CSS 2.2 §17、CSS Tables 3）。
//!
//! 表格角色仍以 `Display::Block`（`inline-table` 为 `Display::InlineBlock`）参与外层排版，
//! 表格内部的盒由 `layout/table_*.rs` 按角色处理。

use super::{parse_length_or_auto, ComputedStyle, Display, LengthContext, LengthOrAuto};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Other,
    Table,
    Group,
    Header,
    Footer,
    Row,
    Cell,
    Caption,
    /// `display: table-column`（`<col>`）。
    Column,
    /// `display: table-column-group`（`<colgroup>`）。
    ColumnGroup,
}

impl Role {
    /// CSS 2.2 §17.2.1 的「内部表格盒」与标题：合法出现在表格盒内的子盒。
    pub fn proper_table_child(self) -> bool {
        matches!(
            self,
            Role::Group
                | Role::Header
                | Role::Footer
                | Role::Row
                | Role::Caption
                | Role::Column
                | Role::ColumnGroup
        )
    }

    /// 行组（`thead` / `tbody` / `tfoot` 及对应的 `display` 值）。
    pub fn row_group(self) -> bool {
        matches!(self, Role::Group | Role::Header | Role::Footer)
    }
}

/// 单元格的块轴对齐（CSS 2.2 §17.5.3 的 `vertical-align` 在单元格上的含义）。
/// `sub`、`super`、长度等其余取值在单元格上都按 `baseline` 处理。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellAlign {
    #[default]
    Baseline,
    Top,
    Middle,
    Bottom,
}

/// 合并边框模型的冲突优先级只看线型（CSS 2.2 §17.6.2.1）。
/// 数值越大越优先；`Hidden` 单独处理，压过一切。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum BorderKind {
    #[default]
    None,
    Inset,
    Groove,
    Outset,
    Ridge,
    Dotted,
    Dashed,
    Solid,
    Double,
    Hidden,
}

impl BorderKind {
    fn parse(token: &str) -> Option<Self> {
        Some(match token.to_ascii_lowercase().as_str() {
            "none" => Self::None,
            "hidden" => Self::Hidden,
            "inset" => Self::Inset,
            "groove" => Self::Groove,
            "outset" => Self::Outset,
            "ridge" => Self::Ridge,
            "dotted" => Self::Dotted,
            "dashed" => Self::Dashed,
            "solid" => Self::Solid,
            "double" => Self::Double,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TableStyle {
    pub role: Role,
    /// `border-collapse: collapse`（继承）。
    pub collapse: bool,
    /// `border-spacing` 的水平、竖直分量（继承）。
    pub spacing: [f64; 2],
    /// `caption-side: bottom`（继承）。
    pub caption_bottom: bool,
    /// `empty-cells: hide`（继承）。
    pub hide_empty: bool,
    /// `table-layout: fixed`（不继承）。
    pub fixed: bool,
    /// `display: inline-table`。
    pub inline: bool,
    /// 单元格的 `vertical-align`（不继承，`inherit` 显式取父值）。
    pub align: CellAlign,
    /// 各物理边（上、右、下、左）的 `border-style`，供合并边框解决冲突（不继承）。
    pub border_kind: [BorderKind; 4],
    /// 内部表格盒（行组、行、列、单元格、标题等）被块化：浮动、绝对 / 固定定位、弹性或网格
    /// 项目、根元素（Blink `StyleAdjuster` 把它们的 display 换成 block，表格与行内表格块化后
    /// 仍是表格）。表格布局仍按 `role` 处理，此标记只决定是否还算表格类盒（立体边框的
    /// currentColor 基色，见 `ComputedStyle::bevel_base`）。不继承。
    pub(crate) blockified: bool,
}

impl TableStyle {
    pub(super) fn inherited(self) -> Self {
        Self {
            role: Role::Other,
            fixed: false,
            inline: false,
            align: CellAlign::Baseline,
            border_kind: [BorderKind::None; 4],
            blockified: false,
            ..self
        }
    }
}

/// 匿名表格盒（CSS 2.2 §17.2.1）的计算样式：只继承可继承属性，其余取初始值。
pub(crate) fn anonymous_box(parent: &ComputedStyle, role: Role, inline: bool) -> ComputedStyle {
    let mut style = ComputedStyle::inherit_from(parent);
    style.display = if inline {
        Display::InlineBlock
    } else {
        Display::Block
    };
    style.table.role = role;
    style.table.inline = inline;
    style
}

/// 记录 `border*` 声明里的线型。返回值恒为 false，宽度与颜色仍交给通用边框代码处理。
fn record_border_kind(style: &mut ComputedStyle, parent: &ComputedStyle, key: &str, val: &str) {
    let sides: &[usize] = match key {
        "border" | "border-style" => &[0, 1, 2, 3],
        "border-top" | "border-top-style" => &[0],
        "border-right" | "border-right-style" => &[1],
        "border-bottom" | "border-bottom-style" => &[2],
        "border-left" | "border-left-style" => &[3],
        _ => return,
    };
    let lower = val.trim().to_ascii_lowercase();
    if lower == "inherit" {
        for &s in sides {
            style.table.border_kind[s] = parent.table.border_kind[s];
        }
        return;
    }
    if matches!(lower.as_str(), "initial" | "unset") {
        for &s in sides {
            style.table.border_kind[s] = BorderKind::None;
        }
        return;
    }
    let tokens: Vec<&str> = lower.split_ascii_whitespace().collect();
    if key.ends_with("-style") {
        let kinds: Option<Vec<BorderKind>> = tokens.iter().map(|t| BorderKind::parse(t)).collect();
        let Some(kinds) = kinds else { return };
        if sides.len() == 1 {
            if let [kind] = kinds[..] {
                style.table.border_kind[sides[0]] = kind;
            }
            return;
        }
        let order = match kinds.len() {
            1 => [0, 0, 0, 0],
            2 => [0, 1, 0, 1],
            3 => [0, 1, 2, 1],
            4 => [0, 1, 2, 3],
            _ => return,
        };
        for (side, idx) in order.into_iter().enumerate() {
            style.table.border_kind[side] = kinds[idx];
        }
        return;
    }
    // 简写：未写线型时重置为 none（与通用代码的简写重置规则一致）。
    let kind = tokens
        .iter()
        .find_map(|t| BorderKind::parse(t))
        .unwrap_or(BorderKind::None);
    for &s in sides {
        style.table.border_kind[s] = kind;
    }
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if key.starts_with("border") && key != "border-collapse" && key != "border-spacing" {
        record_border_kind(style, parent, key, val);
        return false;
    }
    if !matches!(
        key,
        "display"
            | "border-collapse"
            | "caption-side"
            | "border-spacing"
            | "vertical-align"
            | "empty-cells"
            | "table-layout"
    ) {
        return false;
    }
    let value = val.to_ascii_lowercase();
    match key {
        "vertical-align" => {
            style.table.align = match value.as_str() {
                "top" => CellAlign::Top,
                "middle" => CellAlign::Middle,
                "bottom" => CellAlign::Bottom,
                "inherit" => parent.table.align,
                _ => CellAlign::Baseline,
            };
            // 行内对齐仍由通用代码处理。
            return false;
        }
        "display" => {
            let (role, inline) = match value.as_str() {
                "table" | "block table" => (Role::Table, false),
                "inline-table" | "inline table" => (Role::Table, true),
                "table-header-group" => (Role::Header, false),
                "table-row-group" => (Role::Group, false),
                "table-footer-group" => (Role::Footer, false),
                "table-row" => (Role::Row, false),
                "table-cell" => (Role::Cell, false),
                "table-caption" => (Role::Caption, false),
                "table-column" => (Role::Column, false),
                "table-column-group" => (Role::ColumnGroup, false),
                "inherit" => (parent.table.role, parent.table.inline),
                "none" | "contents" | "block" | "flow-root" | "inline" | "inline-block"
                | "flex" | "grid" | "inline-flex" | "inline-grid" | "initial" | "unset"
                | "list-item" => (Role::Other, false),
                _ => return false,
            };
            style.table.role = role;
            style.table.inline = inline;
            if role == Role::Other {
                return false;
            }
            style.display = if inline {
                Display::InlineBlock
            } else {
                Display::Block
            };
        }
        "border-collapse" => {
            style.table.collapse = match value.as_str() {
                "collapse" => true,
                "separate" | "initial" => false,
                "inherit" | "unset" => parent.table.collapse,
                _ => return true,
            }
        }
        "caption-side" => {
            style.table.caption_bottom = match value.as_str() {
                "bottom" => true,
                "top" | "initial" => false,
                "inherit" | "unset" => parent.table.caption_bottom,
                _ => return true,
            }
        }
        "empty-cells" => {
            style.table.hide_empty = match value.as_str() {
                "hide" => true,
                "show" | "initial" => false,
                "inherit" | "unset" => parent.table.hide_empty,
                _ => return true,
            }
        }
        "table-layout" => {
            style.table.fixed = match value.as_str() {
                "fixed" => true,
                "auto" | "initial" | "unset" => false,
                "inherit" => parent.table.fixed,
                _ => return true,
            }
        }
        "border-spacing" => {
            let size = |s: &str| match parse_length_or_auto(s, ctx) {
                Some(LengthOrAuto::Px(v)) if v >= 0. => Some(v),
                _ => None,
            };
            if value == "inherit" || value == "unset" {
                style.table.spacing = parent.table.spacing;
                return true;
            }
            if value == "initial" {
                style.table.spacing = [0.; 2];
                return true;
            }
            let mut fields = value.split_ascii_whitespace();
            let Some(x) = fields.next().and_then(size) else {
                return true;
            };
            let y = match fields.next() {
                None => x,
                Some(s) => {
                    if let Some(v) = size(s) {
                        v
                    } else {
                        return true;
                    }
                }
            };
            if fields.next().is_none() {
                style.table.spacing = [x, y];
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_kind_order_matches_css2_precedence() {
        // CSS 2.2 §17.6.2.1：double > solid > dashed > dotted > ridge > outset > groove > inset。
        let order = [
            BorderKind::Inset,
            BorderKind::Groove,
            BorderKind::Outset,
            BorderKind::Ridge,
            BorderKind::Dotted,
            BorderKind::Dashed,
            BorderKind::Solid,
            BorderKind::Double,
        ];
        assert!(order.windows(2).all(|w| w[0] < w[1]));
    }
}
