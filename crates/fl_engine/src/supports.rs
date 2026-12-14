//! CSS Conditional Rules：只承认确有对应解析和排版行为的声明。
//! 限制递归深度；无效的条件和不支持的语法不会激活规则块。

use super::{find_matching_paren, parse_text_align, split_top_level_ws};

pub(super) fn enabled(input: &str) -> bool {
    condition(input, 0).unwrap_or(false)
}

fn condition(input: &str, depth: usize) -> Option<bool> {
    if depth >= 32 {
        return None;
    }
    let tokens = split_top_level_ws(input);
    if let [not, group] = tokens.as_slice() {
        if !not.eq_ignore_ascii_case("not") {
            return None;
        }
        return Some(!term(group, depth)?);
    }
    let mut result = term(tokens.first()?, depth)?;
    let mut op = None;
    for pair in tokens[1..].chunks(2) {
        let [key, group] = pair else { return None };
        let and = match key.to_ascii_lowercase().as_str() {
            "and" => true,
            "or" => false,
            _ => return None,
        };
        if op.replace(and).is_some_and(|old| old != and) {
            return None;
        }
        let next = term(group, depth)?;
        result = if and { result && next } else { result || next };
    }
    Some(result)
}

fn term(group: &str, depth: usize) -> Option<bool> {
    let tail = group.strip_prefix('(')?;
    if find_matching_paren(tail)? != tail.len() - 1 {
        return None;
    }
    let inner = tail.strip_suffix(')')?.trim();
    if inner.starts_with('(')
        || inner
            .split_ascii_whitespace()
            .next()?
            .eq_ignore_ascii_case("not")
    {
        return condition(inner, depth + 1);
    }
    let (name, value) = inner.split_once(':')?;
    let name = name.trim().to_ascii_lowercase();
    let raw_value = value;
    let value = value.trim().to_ascii_lowercase();
    let value = value.as_str();
    Some(match name.as_str() {
        "font-size-adjust" => {
            value == "none" || value.parse::<f64>().is_ok_and(|x| x.is_finite() && x >= 0.)
        }
        "display" => matches!(
            value,
            "block"
                | "inline"
                | "inline-block"
                | "flex"
                | "inline-flex"
                | "grid"
                | "inline-grid"
                | "block grid"
                | "inline grid"
                | "none"
                | "contents"
        ),
        "color" | "background-color" | "border-color" => super::css_colors::is_color(value),
        "accent-color" => value == "auto" || super::css_colors::is_color(value),
        "color-scheme" => super::color_scheme::parse(value).is_some(),
        "forced-color-adjust" => matches!(value, "auto" | "none" | "preserve-parent-color"),
        "text-align" => parse_text_align(value).is_some(),
        "word-break" => matches!(value, "normal" | "keep-all" | "break-all" | "break-word"),
        "overflow-wrap" | "word-wrap" => matches!(value, "normal" | "break-word" | "anywhere"),
        "writing-mode" => matches!(
            value,
            "horizontal-tb" | "vertical-rl" | "sideways-rl" | "sideways-lr"
        ),
        "text-orientation" | "unicode-bidi" => {
            crate::writing_modes::supports(name.as_str(), value).unwrap_or(false)
        }
        "box-sizing" => matches!(value, "content-box" | "border-box"),
        "direction" => matches!(value, "rtl" | "ltr"),
        // Chrome 158 已发布的 CJK 间距属性。`hanging-punctuation` 与 `text-spacing` 简写
        // 在 Blink 仍是 test 状态的运行时开关，Chrome 不认，这里同样不认。
        "text-spacing-trim" => {
            matches!(value, "normal" | "space-all" | "space-first" | "trim-start")
        }
        "text-autospace" => matches!(value, "normal" | "no-autospace"),
        "text-justify" => matches!(
            value,
            "auto" | "none" | "inter-word" | "inter-character" | "distribute"
        ),
        // font-kerning、font-variant-*、font-feature-settings 等由 font_features 模块解析。
        // 名称已小写；值保留原大小写，避免改动字符串里的特性标签。
        // 其余字体匹配负责的属性（font-weight / font-stretch / font-style / 可变轴 / 光学尺寸）
        // 交给 font_match；两个模块认领的属性名互不相交。
        other => crate::font_features::supports(other, raw_value.trim())
            .or_else(|| crate::fonts::font_match::supports(other, value))
            .unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::enabled;
    #[test]
    fn conditions() {
        assert!(enabled("(display: flex) and (not (color: not-a-color))"));
        assert!(enabled("(display: grid) and (display: inline-grid)"));
        assert!(enabled("(display: grid) or (font-kerning: auto)"));
        assert!(!enabled(
            "(display: flex) or (display: flex) and (display: flex)"
        ));
        assert!(!enabled("(display: flex) and"));
        assert!(!enabled("not nonsense"));
        assert!(enabled("(font-kerning: none)"));
        assert!(enabled("(font-variant-caps: all-small-caps)"));
        assert!(enabled("(font-feature-settings: \"liga\" 0)"));
        assert!(!enabled("(font-feature-settings: \"lig\")"));
        assert!(!enabled("(font-kerning: bogus)"));
        assert!(!enabled("(bogus: bogus)"));
        assert!(enabled("(color: color-mix(in oklch, currentColor, red))"));
        assert!(enabled(
            "(color: oklch(70% 0.1 200)) and (accent-color: auto)"
        ));
        assert!(enabled("(color-scheme: light dark)"));
        assert!(!enabled("(color: oklch(70% 0.1 200%))"));
    }
}
