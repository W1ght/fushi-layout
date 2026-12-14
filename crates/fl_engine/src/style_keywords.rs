//! 只为 CSSOM（`getComputedStyle`）保留的计算值关键字：边框线型与 `font-style`。
//!
//! 绘制只需要从这些关键字派生的量：边框「是否可见」与 inset / outset 的明暗方向
//! （`ComputedStyle::border_style_visible` / `border_bevel`），字形只需要合成倾斜量
//! （`font_skew`）。Blink 的 `ComputedStyle` 存的是关键字本身（`EBorderStyle`、
//! `FontSelectionValue` 形式的斜度），`ComputedStyleUtils` 序列化时直接取它。这里存同一份
//! 关键字，并且与派生量由同一条声明同时写入，所以两者总是一致。脚本的同步布局
//! （`script_layout.rs`）由此给出 `border-*-style` 与 `font-style`，不再依赖 `fl_script` 的简化级联。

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

impl BorderLineStyle {
    /// 解析一个线型记号（大小写不敏感）；不是线型时为 `None`。
    pub(crate) fn parse(tok: &str) -> Option<Self> {
        Some(match tok.to_ascii_lowercase().as_str() {
            "none" => Self::None,
            "hidden" => Self::Hidden,
            "dotted" => Self::Dotted,
            "dashed" => Self::Dashed,
            "solid" => Self::Solid,
            "double" => Self::Double,
            "groove" => Self::Groove,
            "ridge" => Self::Ridge,
            "inset" => Self::Inset,
            "outset" => Self::Outset,
            _ => return None,
        })
    }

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

/// `font-style` 的计算值（CSS Fonts 4 §2.4）。继承属性，初始值 `normal`。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum FontStyleKeyword {
    #[default]
    Normal,
    Italic,
    /// 倾斜角（度，已换算单位，`[-90, 90]`）。
    Oblique(f64),
}

impl FontStyleKeyword {
    /// 解析声明值；`inherit` / `unset` 取父值，`initial` 为 `normal`。与 `style.rs` 的
    /// `parse_font_skew` 接受同一组语法（两者由同一条声明写入），非法值为 `None`（声明无效）。
    pub(crate) fn parse(value: &str, inherited: Self) -> Option<Self> {
        let lower = value.trim().to_ascii_lowercase();
        let mut words = lower.split_ascii_whitespace();
        let first = words.next()?;
        let second = words.next();
        if words.next().is_some() {
            return None;
        }
        Some(match (first, second) {
            ("normal" | "initial", None) => Self::Normal,
            ("inherit" | "unset", None) => inherited,
            ("italic", None) => Self::Italic,
            ("oblique", None) => Self::Oblique(DEFAULT_OBLIQUE_DEG),
            ("oblique", Some(raw)) => Self::Oblique(parse_angle_deg(raw)?),
            _ => return None,
        })
    }

    /// Blink `ComputedStyleUtils::ValueForFontStyle`：0 度倾斜就是 `normal`，默认角度只写
    /// `oblique`，其余写 `oblique <角度>deg`。
    pub fn serialize(self, number: impl Fn(f64) -> String) -> String {
        match self {
            Self::Normal => "normal".to_owned(),
            Self::Italic => "italic".to_owned(),
            Self::Oblique(deg) if deg == 0.0 => "normal".to_owned(),
            Self::Oblique(deg) if deg == DEFAULT_OBLIQUE_DEG => "oblique".to_owned(),
            Self::Oblique(deg) => format!("oblique {}deg", number(deg)),
        }
    }
}

/// `<angle>` 换算成度（`0` 可省单位）；超出 `[-90deg, 90deg]` 时无效（CSS Fonts 4）。
fn parse_angle_deg(raw: &str) -> Option<f64> {
    if raw == "0" {
        return Some(0.0);
    }
    let (number, factor) = [
        ("deg", 1.0),
        ("grad", 0.9),
        ("rad", 180.0 / std::f64::consts::PI),
        ("turn", 360.0),
    ]
    .into_iter()
    .find_map(|(unit, k)| raw.strip_suffix(unit).map(|v| (v, k)))?;
    let deg = number.parse::<f64>().ok()? * factor;
    (deg.is_finite() && (-90.0..=90.0).contains(&deg)).then_some(deg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(v: f64) -> String {
        format!("{v}")
    }

    #[test]
    fn line_styles_round_trip() {
        for kw in [
            "none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset",
            "outset",
        ] {
            assert_eq!(
                BorderLineStyle::parse(kw).map(BorderLineStyle::keyword),
                Some(kw)
            );
        }
        assert_eq!(
            BorderLineStyle::parse("DASHED"),
            Some(BorderLineStyle::Dashed)
        );
        assert_eq!(BorderLineStyle::parse("wavy"), None);
    }

    #[test]
    fn font_style_serializes_like_blink() {
        let p = |v: &str| FontStyleKeyword::parse(v, FontStyleKeyword::Normal);
        assert_eq!(
            p("italic").map(|s| s.serialize(num)),
            Some("italic".to_owned())
        );
        assert_eq!(
            p("oblique").map(|s| s.serialize(num)),
            Some("oblique".to_owned())
        );
        assert_eq!(
            p("oblique 14deg").map(|s| s.serialize(num)),
            Some("oblique".to_owned())
        );
        assert_eq!(
            p("oblique 20deg").map(|s| s.serialize(num)),
            Some("oblique 20deg".to_owned())
        );
        assert_eq!(
            p("oblique 0deg").map(|s| s.serialize(num)),
            Some("normal".to_owned())
        );
        assert_eq!(
            p("oblique 0.125turn").map(|s| s.serialize(num)),
            Some("oblique 45deg".to_owned())
        );
        assert_eq!(p("oblique 91deg"), None);
        assert_eq!(p("slanted"), None);
        assert_eq!(
            FontStyleKeyword::parse("inherit", FontStyleKeyword::Italic),
            Some(FontStyleKeyword::Italic)
        );
    }
}
