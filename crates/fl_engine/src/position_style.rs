//! 定位方式与逻辑、物理偏移量。百分比直到包含块完成排版后才解析。
use super::{
    parse_length_percentage, split_top_level_ws, ComputedStyle, Direction, LengthContext,
    WritingMode,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

impl Position {
    pub fn out_of_flow(self) -> bool {
        matches!(self, Self::Absolute | Self::Fixed)
    }
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if key == "z-index" {
        match val.to_ascii_lowercase().as_str() {
            "auto" | "initial" | "unset" => style.z_index = None,
            "inherit" => style.z_index = parent.z_index,
            _ => {
                if let Ok(index) = val.parse::<i32>() {
                    style.z_index = Some(index);
                }
            }
        }
        return true;
    }
    if key == "position" {
        style.position = match val.to_ascii_lowercase().as_str() {
            "static" | "initial" | "unset" => Position::Static,
            "relative" => Position::Relative,
            "absolute" => Position::Absolute,
            "fixed" => Position::Fixed,
            "sticky" => Position::Sticky,
            "inherit" => parent.position,
            _ => style.position,
        };
        return true;
    }
    let mut inline = match style.writing_mode {
        WritingMode::HorizontalTb => [3, 1],
        _ => [0, 2],
    };
    if style.direction == Direction::Rtl {
        inline.reverse();
    }
    let block = match style.writing_mode {
        WritingMode::HorizontalTb => [0, 2],
        WritingMode::VerticalRl => [1, 3],
        WritingMode::VerticalLr => [3, 1],
    };
    let sides: &[usize] = match key {
        "inset" => &[0, 1, 2, 3],
        "top" => &[0],
        "right" => &[1],
        "bottom" => &[2],
        "left" => &[3],
        "inset-inline" => &inline,
        "inset-block" => &block,
        "inset-inline-start" => &inline[..1],
        "inset-inline-end" => &inline[1..],
        "inset-block-start" => &block[..1],
        "inset-block-end" => &block[1..],
        _ => return false,
    };
    if val.eq_ignore_ascii_case("inherit") {
        for &side in sides {
            style.inset[side] = parent.inset[side].clone();
        }
        return true;
    }
    if val.eq_ignore_ascii_case("initial") || val.eq_ignore_ascii_case("unset") {
        for &side in sides {
            style.inset[side] = None;
        }
        return true;
    }
    // 先整条验证再展开，错误的简写不能覆盖此前有效的单边声明。
    let tokens = split_top_level_ws(val);
    if tokens.is_empty() || tokens.len() > sides.len() {
        return true;
    }
    let mut values = Vec::with_capacity(tokens.len());
    for token in tokens {
        if token.eq_ignore_ascii_case("auto") {
            values.push(None);
        } else if let Some(v) = parse_length_percentage(token, ctx) {
            values.push(Some(v));
        } else {
            return true;
        }
    }
    for (i, &side) in sides.iter().enumerate() {
        let source = match (values.len(), i) {
            (1, _) => 0,
            (2, _) => i % 2,
            (3, 3) => 1,
            _ => i,
        };
        style.inset[side] = values[source].clone();
    }
    true
}
