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
    let value = value.trim().to_ascii_lowercase();
    let value = value.as_str();
    Some(match name.as_str() {
        // Rustybuzz 默认按字体提供的 kerning 数据整形；尚未实现关闭 kerning。
        "font-kerning" => matches!(value, "auto" | "normal"),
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
        "color-scheme" => super::button::scheme(value, false).is_some(),
        "forced-color-adjust" => matches!(value, "auto" | "none" | "preserve-parent-color"),
        "text-align" => parse_text_align(value).is_some(),
        "word-break" => matches!(value, "normal" | "keep-all" | "break-all" | "break-word"),
        "overflow-wrap" | "word-wrap" => matches!(value, "normal" | "break-word" | "anywhere"),
        "writing-mode" => matches!(value, "horizontal-tb" | "vertical-rl"),
        "box-sizing" => matches!(value, "content-box" | "border-box"),
        "direction" => matches!(value, "rtl" | "ltr"),
        _ => false,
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
        assert!(!enabled("(font-kerning: none)"));
        assert!(!enabled("(bogus: bogus)"));
        assert!(enabled("(color: color-mix(in oklch, currentColor, red))"));
        assert!(enabled(
            "(color: oklch(70% 0.1 200)) and (accent-color: auto)"
        ));
        assert!(enabled("(color-scheme: light dark)"));
        assert!(!enabled("(color: oklch(70% 0.1 200%))"));
    }
}
