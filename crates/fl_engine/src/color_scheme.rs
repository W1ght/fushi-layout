//! `color-scheme` 属性与 `<meta name="color-scheme">`（CSS Color Adjust 1 §2、HTML §4.2.5.4）。
//!
//! Blink 的做法（Chrome 158）：
//! - `HTMLMetaElement` 的 name 或 content 变化时调用 `Document::ColorSchemeMetaChanged`：按树序遍历
//!   根元素的全部后代 `<meta>`，取第一个 name 为 `color-scheme`（不区分大小写）且 content 去掉首尾
//!   空白后能按 `color-scheme` 属性语法解析的值，交给 `StyleEngine::SetPageColorSchemes`；
//!   解析结果不是列表（`normal`、CSS 全局关键字）或没有这样的 meta 时，页面配色为 `normal`。
//! - 页面配色只经由「`color-scheme: normal`」起作用：初始样式
//!   （`StyleResolver::InitialStyleBuilderForElement`）与 `normal` / `initial` 的计算
//!   （`ApplyColorSchemeValue` 的 `GetPageColorSchemes()` 分支）都取页面配色，再按
//!   `ComputedStyleBuilder::SetUsedColorScheme` 求使用配色。所以根元素未写 `color-scheme` 时
//!   继承初始样式的页面配色，根元素的 color 初值、`light-dark()`、系统颜色与画布底色
//!   （`StyleEngine::UpdateColorSchemeBackground` 取根元素的 `UsedColorScheme()`）都随之变化。
//! - 参考端不模拟偏好：`prefers-color-scheme` 为 light，也不强制深色（`force_dark` 为假），
//!   因此使用配色为深色当且仅当列表含 `dark` 而不含 `light`。
use super::DomTree;
use crate::dom::NodeKind;

/// `ColorSchemeFlags`：列表里出现过的已知配色。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Flags {
    pub light: bool,
    pub dark: bool,
    pub only: bool,
}

impl Flags {
    /// `SetUsedColorScheme`：首选浅色、不强制深色时，只认「有 dark 且没有 light」。
    pub(super) fn used_dark(self) -> bool {
        self.dark && !self.light
    }
}

/// `color-scheme` 的值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Value {
    /// `normal`：取页面配色。
    Normal,
    /// `[light | dark | <custom-ident>]+ && only?`。
    List(Flags),
    /// CSS 全局关键字。
    Wide(Wide),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wide {
    /// `initial`：初值 `normal`。
    Initial,
    /// `inherit` / `unset`（继承属性）/ `revert` / `revert-layer`：取父元素的使用配色。
    /// 级联只在作者样式里遇到 `revert`，回退到 UA 样式后同样是继承。
    Inherit,
}

fn css_wide(token: &str) -> Option<Wide> {
    match token {
        "initial" => Some(Wide::Initial),
        "inherit" | "unset" | "revert" | "revert-layer" => Some(Wide::Inherit),
        _ => None,
    }
}

/// `<custom-ident>`：标识符语法，排除 CSS 全局关键字与 `default`（CSS Values 4 §6.2），
/// 本属性还排除 `normal`、`only`（Blink `ConsumeColorScheme`）。
fn is_custom_ident(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let rest_ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii();
    let start_ok = if first == '-' {
        // `-` 后面必须是名字起始字符或另一个 `-`。
        matches!(token[1..].chars().next(), Some(c) if c == '-' || c == '_' || c.is_ascii_alphabetic() || !c.is_ascii())
    } else {
        first == '_' || first.is_ascii_alphabetic() || !first.is_ascii()
    };
    start_ok
        && chars.all(rest_ok)
        && css_wide(token).is_none()
        && !matches!(token, "default" | "normal" | "only")
}

/// 解析 `color-scheme` 的声明值（已代入变量）。语法无效返回 `None`。
pub(super) fn parse(raw: &str) -> Option<Value> {
    let tokens: Vec<String> = raw
        .split_ascii_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    match tokens.as_slice() {
        [] => return None,
        [one] if one == "normal" => return Some(Value::Normal),
        [one] => {
            if let Some(w) = css_wide(one) {
                return Some(Value::Wide(w));
            }
        }
        _ => {}
    }
    let mut flags = Flags::default();
    let mut schemes = 0usize;
    let last = tokens.len() - 1;
    for (i, t) in tokens.iter().enumerate() {
        match t.as_str() {
            // `only` 只能出现一次，且在列表首或尾（`&&` 两侧）。
            "only" if !flags.only && (i == 0 || i == last) => flags.only = true,
            "light" => {
                flags.light = true;
                schemes += 1;
            }
            "dark" => {
                flags.dark = true;
                schemes += 1;
            }
            other if is_custom_ident(other) => schemes += 1,
            _ => return None,
        }
    }
    (schemes > 0).then_some(Value::List(flags))
}

/// 声明值对应的使用配色（`true` 为深色）。`parent` 是父元素的使用配色，
/// `page` 是页面配色（`<meta name="color-scheme">`）。语法无效返回 `None`。
pub(super) fn used_dark(raw: &str, parent: bool, page: Flags) -> Option<bool> {
    Some(match parse(raw)? {
        Value::Normal | Value::Wide(Wide::Initial) => page.used_dark(),
        Value::Wide(Wide::Inherit) => parent,
        Value::List(flags) => flags.used_dark(),
    })
}

/// `Document::ColorSchemeMetaChanged`：页面配色。没有有效的 meta 时为 `normal`（全假）。
pub(super) fn page_flags(dom: &DomTree) -> Flags {
    let Some(root) = dom.document_element() else {
        return Flags::default();
    };
    let mut found = None;
    visit(dom, root, &mut |id| {
        if dom.tag_name(id) != Some("meta") {
            return false;
        }
        let is_scheme = dom
            .attr(id, "name")
            .is_some_and(|n| n.eq_ignore_ascii_case("color-scheme"));
        if !is_scheme {
            return false;
        }
        // `content` 缺省按空串处理，空串不是有效值，继续找下一个。
        let content = dom.attr(id, "content").unwrap_or("");
        match parse(content.trim_matches(|c: char| c.is_ascii_whitespace())) {
            Some(Value::List(flags)) => {
                found = Some(flags);
                true
            }
            // `normal` 与全局关键字也是有效值：停止查找，页面配色为 normal。
            Some(_) => {
                found = Some(Flags::default());
                true
            }
            None => false,
        }
    });
    found.unwrap_or_default()
}

/// 按树序访问 `id` 的全部后代元素（不含自身），回调返回真时停止。
fn visit(dom: &DomTree, id: usize, f: &mut impl FnMut(usize) -> bool) -> bool {
    for &child in &dom.node(id).children {
        if matches!(dom.node(child).kind, NodeKind::Element { .. }) && f(child) {
            return true;
        }
        if visit(dom, child, f) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark(raw: &str) -> Option<bool> {
        used_dark(raw, false, Flags::default())
    }

    #[test]
    fn property_grammar() {
        assert_eq!(dark("dark"), Some(true));
        assert_eq!(dark("light dark"), Some(false));
        assert_eq!(dark("dark only"), Some(true));
        assert_eq!(dark("only dark"), Some(true));
        assert_eq!(dark("my-theme dark"), Some(true));
        assert_eq!(dark("my-theme"), Some(false));
        assert_eq!(dark("normal"), Some(false));
        assert_eq!(dark("dark only only"), None);
        assert_eq!(dark("dark only light"), None);
        assert_eq!(dark("only"), None);
        assert_eq!(dark("normal dark"), None);
        assert_eq!(dark("dark default"), None);
        assert_eq!(dark("dark 3"), None);
        assert_eq!(used_dark("inherit", true, Flags::default()), Some(true));
    }

    #[test]
    fn normal_takes_the_page_scheme() {
        let page = Flags {
            dark: true,
            ..Flags::default()
        };
        assert_eq!(used_dark("normal", false, page), Some(true));
        assert_eq!(used_dark("initial", false, page), Some(true));
        assert_eq!(used_dark("light", true, page), Some(false));
    }

    #[test]
    fn first_valid_meta_in_tree_order_wins() {
        let dom = DomTree::parse(
            "<!doctype html><html><head>\
             <meta name=color-scheme content='only only'>\
             <meta name=COLOR-SCHEME content='  dark  '>\
             <meta name=color-scheme content='light'>\
             </head><body></body></html>",
        );
        assert!(page_flags(&dom).used_dark());
        let dom = DomTree::parse(
            "<!doctype html><html><head><meta name=color-scheme content='normal'>\
             <meta name=color-scheme content='dark'></head></html>",
        );
        assert!(!page_flags(&dom).used_dark());
        // body 里的 meta 同样有效（遍历根元素的全部后代）。
        let dom = DomTree::parse(
            "<!doctype html><body><p>x</p><meta name=color-scheme content='dark light'><meta name=color-scheme content=dark>",
        );
        assert!(!page_flags(&dom).used_dark());
        assert!(page_flags(&dom).light);
    }
}
