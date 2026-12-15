//! 只为 CSSOM（`getComputedStyle`）序列化的计算值关键字：边框线型与 `font-style`。
//!
//! 引擎不另存这些关键字：边框线型由绘制用的同一份状态（`ComputedStyle::border_style_visible` /
//! `border_hidden` / `border_line`）派生，`font-style` 由字体匹配用的同一份状态（`font_match` 的
//! 斜度与 `italic` 关键字）派生（`ComputedStyle::border_style_keyword` / `font_style_keyword`），
//! 声明的解析只有一处，两者总是一致。脚本的同步布局（`script_layout.rs`）由此给出
//! `border-*-style` 与 `font-style`，不再依赖 `fl_script` 的简化级联。

use crate::frame::BorderLine;

/// CSS Backgrounds 3 `<line-style>`（Blink `EBorderStyle`）。初始值 `none`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderLineStyle {
    #[default]
    None,
    Hidden,
    Dotted,
    Dashed,
    Solid,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

impl From<BorderLine> for BorderLineStyle {
    /// 可见边的线型。
    fn from(line: BorderLine) -> Self {
        match line {
            BorderLine::Solid => Self::Solid,
            BorderLine::Dotted => Self::Dotted,
            BorderLine::Dashed => Self::Dashed,
            BorderLine::Double => Self::Double,
            BorderLine::Groove => Self::Groove,
            BorderLine::Ridge => Self::Ridge,
            BorderLine::Inset => Self::Inset,
            BorderLine::Outset => Self::Outset,
        }
    }
}

impl BorderLineStyle {
    /// 计算值的序列化（关键字原样）。
    pub fn keyword(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Hidden => "hidden",
            Self::Dotted => "dotted",
            Self::Dashed => "dashed",
            Self::Solid => "solid",
            Self::Double => "double",
            Self::Groove => "groove",
            Self::Ridge => "ridge",
            Self::Inset => "inset",
            Self::Outset => "outset",
        }
    }
}

/// Blink `kDefaultObliqueAngle`：不带角度的 `oblique` 即 `oblique 14deg`。
const DEFAULT_OBLIQUE_DEG: f64 = 14.0;

/// `font-style` 的计算值（CSS Fonts 4 §2.4）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum FontStyleKeyword {
    #[default]
    Normal,
    Italic,
    /// 倾斜角（度，已换算单位，`[-90, 90]`）。
    Oblique(f64),
}

impl FontStyleKeyword {
    /// Blink `ComputedStyleUtils::ValueForFontStyle`：0 度倾斜就是 `normal`，默认角度只写
    /// `oblique`，其余写 `oblique <角度>deg`。
    pub fn serialize(self, number: impl Fn(f64) -> String) -> String {
        match self {
            Self::Normal => "normal".to_owned(),
            Self::Italic => "italic".to_owned(),
            Self::Oblique(0.0) => "normal".to_owned(),
            Self::Oblique(deg) if deg == DEFAULT_OBLIQUE_DEG => "oblique".to_owned(),
            Self::Oblique(deg) => format!("oblique {}deg", number(deg)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(v: f64) -> String {
        format!("{v}")
    }

    #[test]
    fn visible_lines_map_to_keywords() {
        for (line, kw) in [
            (BorderLine::Solid, "solid"),
            (BorderLine::Dotted, "dotted"),
            (BorderLine::Dashed, "dashed"),
            (BorderLine::Double, "double"),
            (BorderLine::Groove, "groove"),
            (BorderLine::Ridge, "ridge"),
            (BorderLine::Inset, "inset"),
            (BorderLine::Outset, "outset"),
        ] {
            assert_eq!(BorderLineStyle::from(line).keyword(), kw);
        }
        assert_eq!(BorderLineStyle::default().keyword(), "none");
    }

    #[test]
    fn font_style_serializes_like_blink() {
        assert_eq!(FontStyleKeyword::Italic.serialize(num), "italic");
        assert_eq!(FontStyleKeyword::Oblique(14.0).serialize(num), "oblique");
        assert_eq!(
            FontStyleKeyword::Oblique(20.0).serialize(num),
            "oblique 20deg"
        );
        assert_eq!(FontStyleKeyword::Oblique(0.0).serialize(num), "normal");
        assert_eq!(FontStyleKeyword::Normal.serialize(num), "normal");
    }
}
