//! CSS 表格格式化所需的显示角色和表格自身的继承属性。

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
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TableStyle {
    pub role: Role,
    pub collapse: bool,
    pub spacing: [f64; 2],
    pub caption_bottom: bool,
    pub align_bottom: bool,
}

impl TableStyle {
    pub(super) fn inherited(self) -> Self {
        Self {
            role: Role::Other,
            align_bottom: false,
            ..self
        }
    }
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !matches!(
        key,
        "display" | "border-collapse" | "caption-side" | "border-spacing" | "vertical-align"
    ) {
        return false;
    }
    let value = val.to_ascii_lowercase();
    match key {
        "vertical-align" => {
            style.table.align_bottom = match value.as_str() {
                "bottom" => true,
                "inherit" => parent.table.align_bottom,
                "middle" | "top" | "baseline" | "initial" | "unset" => false,
                _ => return false,
            };
            return false;
        }
        "display" => {
            style.table.role = match value.as_str() {
                "table" | "block table" => Role::Table,
                "table-header-group" => Role::Header,
                "table-row-group" => Role::Group,
                "table-footer-group" => Role::Footer,
                "table-row" => Role::Row,
                "table-cell" => Role::Cell,
                "table-caption" => Role::Caption,
                "inherit" => parent.table.role,
                "none" | "contents" | "block" | "flow-root" | "inline" | "inline-block"
                | "flex" | "grid" | "inline-flex" | "inline-grid" | "initial" | "unset"
                | "list-item" => Role::Other,
                _ => return false,
            };
            if style.table.role == Role::Other {
                return false;
            }
            style.display = Display::Block;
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
        "border-spacing" => {
            let size = |s: &str| match parse_length_or_auto(s, ctx) {
                Some(LengthOrAuto::Px(v)) if v >= 0. => Some(v),
                _ => None,
            };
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
