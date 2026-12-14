//! `font` 简写展开（CSS Fonts 4 §2.8）。
//!
//! 语法：`[ <font-style> || <font-variant-css2> || <font-weight> || <font-width-css3> ]?
//! <font-size> [ / <line-height> ]? <font-family>`。简写把它包含的所有长属性复位：没写出的
//! 取初始值（`font-style` / `font-weight` / `line-height` 为 `normal`，`font-size-adjust` 为
//! `none` 等）。Blink 在解析期把简写展开成长属性声明（`CSSParserImpl` → `FontShorthand`），
//! 层叠只看长属性；这里同样在解析声明块时展开，展开出的长属性沿用简写的位置与 `!important`，
//! 之后与其它长属性声明照常层叠。
//!
//! 含 `var()` / `env()` 的简写要等代入后才能解析（pending-substitution），这里不展开、保持原
//! 声明（引擎不认识 `font` 这个键，相当于忽略）；系统字体关键字（`caption`、`menu` 等）没有
//! 确定的字体，同样不展开。

/// 展开 `font` 简写；语法不合法时为 `None`（整条声明无效）。
pub(crate) fn expand(value: &str) -> Option<Vec<(&'static str, String)>> {
    let lower = value.to_ascii_lowercase();
    if lower.contains("var(") || lower.contains("env(") {
        return None;
    }
    let tokens = tokens(value);
    let mut style: Option<String> = None;
    let mut caps: Option<String> = None;
    let mut weight: Option<String> = None;
    let mut stretch: Option<String> = None;
    let mut normals = 0usize;
    let mut i = 0usize;
    // 字号之前至多四个可选项，`normal` 可以占任意一个槽位。
    while i < tokens.len() && i < 5 {
        let t = tokens[i].to_ascii_lowercase();
        match t.as_str() {
            "normal" => normals += 1,
            "italic" if style.is_none() => style = Some(t),
            "oblique" if style.is_none() => {
                // `oblique <angle>`：紧随的角度属于 font-style。
                match tokens.get(i + 1).map(|a| a.to_ascii_lowercase()) {
                    Some(a) if is_angle(&a) => {
                        style = Some(format!("oblique {a}"));
                        i += 1;
                    }
                    _ => style = Some(t),
                }
            }
            "small-caps" if caps.is_none() => caps = Some(t),
            "bold" | "bolder" | "lighter" if weight.is_none() => weight = Some(t),
            w if weight.is_none() && is_weight_number(w) => weight = Some(t.clone()),
            s if stretch.is_none() && is_stretch_keyword(s) => stretch = Some(t.clone()),
            _ => break,
        }
        i += 1;
    }
    let specified = [&style, &caps, &weight, &stretch]
        .iter()
        .filter(|v| v.is_some())
        .count();
    if specified + normals > 4 {
        return None;
    }
    let size = tokens.get(i)?.clone();
    if !is_font_size(&size) {
        return None;
    }
    i += 1;
    let mut line_height: Option<String> = None;
    if tokens.get(i).map(String::as_str) == Some("/") {
        line_height = Some(tokens.get(i + 1)?.clone());
        i += 2;
    }
    let family = tokens.get(i..)?.join(" ");
    if family.trim().is_empty() || family.trim_start().starts_with(',') {
        return None;
    }
    Some(vec![
        ("font-style", style.unwrap_or_else(|| "normal".to_owned())),
        ("font-weight", weight.unwrap_or_else(|| "normal".to_owned())),
        ("font-size", size),
        (
            "line-height",
            line_height.unwrap_or_else(|| "normal".to_owned()),
        ),
        ("font-family", family),
        ("font-size-adjust", "none".to_owned()),
    ])
}

/// 按顶层空白切分，顶层的 `/` 单独成一个记号（引号、括号内不切）。
fn tokens(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    for c in value.chars() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            '/' if depth == 0 => {
                flush(&mut cur, &mut out);
                out.push("/".to_owned());
            }
            c if c.is_ascii_whitespace() && depth == 0 => flush(&mut cur, &mut out),
            _ => cur.push(c),
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn is_angle(s: &str) -> bool {
    s == "0"
        || ["deg", "grad", "rad", "turn"].iter().any(|u| {
            s.strip_suffix(u)
                .is_some_and(|n| !n.is_empty() && n.parse::<f64>().is_ok_and(f64::is_finite))
        })
}

/// `<font-weight-absolute>` 的数字形式：`[1, 1000]`。
fn is_weight_number(s: &str) -> bool {
    s.parse::<f64>()
        .is_ok_and(|n| n.is_finite() && (1.0..=1000.0).contains(&n))
}

/// `<font-width-css3>`：简写里只认关键字。
fn is_stretch_keyword(s: &str) -> bool {
    matches!(
        s,
        "ultra-condensed"
            | "extra-condensed"
            | "condensed"
            | "semi-condensed"
            | "semi-expanded"
            | "expanded"
            | "extra-expanded"
            | "ultra-expanded"
    )
}

/// `<font-size>`：绝对 / 相对关键字、长度、百分比或数学函数（具体求值交给 `font-size` 长属性）。
fn is_font_size(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    if matches!(
        l.as_str(),
        "xx-small"
            | "x-small"
            | "small"
            | "medium"
            | "large"
            | "x-large"
            | "xx-large"
            | "xxx-large"
            | "larger"
            | "smaller"
    ) {
        return true;
    }
    if l.contains('(') {
        return ["calc(", "min(", "max(", "clamp("]
            .iter()
            .any(|f| l.starts_with(f));
    }
    let split = l
        .find(|c: char| c.is_ascii_alphabetic() || c == '%')
        .unwrap_or(l.len());
    let (num, unit) = l.split_at(split);
    let Ok(v) = num.parse::<f64>() else {
        return false;
    };
    // 字号不能为负；无单位只接受 0。
    v.is_finite() && v >= 0.0 && (!unit.is_empty() || v == 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(v: &[(&'static str, String)], k: &str) -> String {
        v.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.clone())
            .unwrap()
    }

    #[test]
    fn expands_all_parts() {
        let v = expand("italic bold 14px/20px Georgia, serif").unwrap();
        assert_eq!(get(&v, "font-style"), "italic");
        assert_eq!(get(&v, "font-weight"), "bold");
        assert_eq!(get(&v, "font-size"), "14px");
        assert_eq!(get(&v, "line-height"), "20px");
        assert_eq!(get(&v, "font-family"), "Georgia, serif");
        let v = expand("oblique 10deg 600 condensed 1.5em / 1.2 \"A B\"").unwrap();
        assert_eq!(get(&v, "font-style"), "oblique 10deg");
        assert_eq!(get(&v, "font-weight"), "600");
        assert_eq!(get(&v, "line-height"), "1.2");
        assert_eq!(get(&v, "font-family"), "\"A B\"");
    }

    #[test]
    fn omitted_parts_reset_to_initial() {
        let v = expand("12px serif").unwrap();
        assert_eq!(get(&v, "font-style"), "normal");
        assert_eq!(get(&v, "font-weight"), "normal");
        assert_eq!(get(&v, "line-height"), "normal");
    }

    #[test]
    fn invalid_or_pending_values_do_not_expand() {
        assert!(expand("bold serif").is_none());
        assert!(expand("14px").is_none());
        assert!(expand("var(--f)").is_none());
        assert!(expand("caption").is_none());
        assert!(expand("normal normal normal normal normal 12px serif").is_none());
    }
}
