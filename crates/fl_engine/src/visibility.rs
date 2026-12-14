//! CSS Display 3 §4 `visibility`（继承，初始值 `visible`）。
//!
//! - `hidden`：盒照常排版，但自身的背景、边框、文字等不绘制；后代可以用 `visible` 重新显示。
//! - `collapse`：对表格的行、行组、列、列组按 CSS 2.2 §17.5.5 / CSS Tables 3 §5 折叠，
//!   排版见 table_collapse.rs；对其它盒与 `hidden` 相同。
//!
//! 对照 Blink：`ComputedStyle::Visibility()`；绘制端 `ComputedStyle::VisibleToHitTesting` 与
//! `BoxFragmentPainter` 在 `Visibility() != kVisible` 时跳过自身绘制，但仍绘制子树。

use super::ComputedStyle;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Visibility {
    #[default]
    Visible,
    Hidden,
    Collapse,
}

impl Visibility {
    fn parse(val: &str) -> Option<Self> {
        Some(match val.to_ascii_lowercase().as_str() {
            "visible" => Self::Visible,
            "hidden" => Self::Hidden,
            "collapse" => Self::Collapse,
            _ => return None,
        })
    }

    /// 自身内容是否绘制。
    pub fn paints(self) -> bool {
        self == Self::Visible
    }
}

/// 应用 `visibility` 声明。返回 `key` 是否属于本类。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    if key != "visibility" {
        return false;
    }
    match val.trim().to_ascii_lowercase().as_str() {
        "inherit" | "unset" => style.visibility = parent.visibility,
        "initial" => style.visibility = Visibility::Visible,
        other => {
            if let Some(v) = Visibility::parse(other) {
                style.visibility = v;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keywords() {
        assert_eq!(Visibility::parse("COLLAPSE"), Some(Visibility::Collapse));
        assert_eq!(Visibility::parse("hidden"), Some(Visibility::Hidden));
        assert_eq!(Visibility::parse("none"), None);
        assert!(!Visibility::Collapse.paints());
    }
}
