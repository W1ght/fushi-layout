//! 文档模式（HTML §13.2.6.4.1「initial」插入模式的 DOCTYPE 判定，Blink `Document::CompatibilityMode`）。
//!
//! 判定本身由 html5ever 按 HTML 规范完成：没有 DOCTYPE、DOCTYPE 名不是 `html`、公共标识符命中
//! 怪异清单等进入 quirks；`-//W3C//DTD XHTML 1.0 Transitional//` 等进入 limited-quirks；
//! 其余（含 `<!DOCTYPE html>`）为 no-quirks。这里只把结果带进样式与排版。
//!
//! Blink 的两个查询：
//! - [`DocumentMode::in_quirks`]：`Document::InQuirksMode()`，只认完整 quirks。表格的 quirk、
//!   quirks.css、百分比高度与视口填充都用它。
//! - [`DocumentMode::in_line_height_quirks`]：`Document::InLineHeightQuirksMode()`，即
//!   `!InNoQuirksMode()`，quirks 与 limited-quirks 都生效。只有行高 quirk 用它。

use html5ever::interface::QuirksMode;

/// 文档的兼容模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DocumentMode {
    #[default]
    NoQuirks,
    LimitedQuirks,
    Quirks,
}

impl DocumentMode {
    /// `Document::InQuirksMode()`。
    pub fn in_quirks(self) -> bool {
        self == Self::Quirks
    }

    /// `Document::InLineHeightQuirksMode()`：quirks 与 limited-quirks。
    pub fn in_line_height_quirks(self) -> bool {
        self != Self::NoQuirks
    }
}

impl From<QuirksMode> for DocumentMode {
    fn from(mode: QuirksMode) -> Self {
        match mode {
            QuirksMode::Quirks => Self::Quirks,
            QuirksMode::LimitedQuirks => Self::LimitedQuirks,
            QuirksMode::NoQuirks => Self::NoQuirks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::DomTree;

    fn mode(html: &str) -> DocumentMode {
        DocumentMode::from(DomTree::parse_document(html).mode)
    }

    /// HTML §13.2.6.4.1 的 DOCTYPE 判定：词典 HTML 常见的「没有 DOCTYPE」进入 quirks。
    #[test]
    fn doctype_selects_mode() {
        assert_eq!(mode("<p>無</p>"), DocumentMode::Quirks);
        assert_eq!(mode("<!DOCTYPE html><p>有</p>"), DocumentMode::NoQuirks);
        assert_eq!(mode("<!doctype HTML><p>有</p>"), DocumentMode::NoQuirks);
        assert_eq!(
            mode(r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><p>旧</p>"#),
            DocumentMode::Quirks
        );
        assert_eq!(
            mode(
                r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" "http://www.w3.org/TR/html4/loose.dtd"><p>旧</p>"#
            ),
            DocumentMode::LimitedQuirks
        );
        assert_eq!(
            mode(
                r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"><p>旧</p>"#
            ),
            DocumentMode::LimitedQuirks
        );
        assert_eq!(mode("<!DOCTYPE foo><p>怪</p>"), DocumentMode::Quirks);
        assert!(DocumentMode::LimitedQuirks.in_line_height_quirks());
        assert!(!DocumentMode::LimitedQuirks.in_quirks());
    }
}
