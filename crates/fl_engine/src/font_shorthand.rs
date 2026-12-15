//! `font` 简写展开（CSS Fonts 4 §2.8）。
//!
//! 语法解析与脚本的简化级联共用 [`fl_script::shorthand::parse_font_shorthand`]（全仓唯一的
//! `font` 简写解析）；这里只把解析结果映射成引擎的长属性声明。简写把它包含的所有长属性复位：
//! 没写出的取初始值（`font-style` / `font-weight` / `line-height` 为 `normal`，`font-size-adjust`
//! 为 `none`，各 `font-variant-*`、`font-stretch`、`font-feature-settings` 等同样复位）。Blink 在
//! 解析期把简写展开成长属性声明（`CSSParserImpl` → `FontShorthand`），层叠只看长属性；这里同样
//! 在解析声明块时展开，展开出的长属性沿用简写的位置与 `!important`，之后与其它长属性声明照常层叠。
//!
//! 含 `var()` / `env()` 的简写要等代入后才能解析（pending-substitution），解析期不展开、保持原
//! 声明，层叠时代入自定义属性后再展开（`style.rs`）；系统字体关键字（`caption`、`menu` 等）没有
//! 确定的字体，同样不展开。

/// 展开 `font` 简写；语法不合法时为 `None`（整条声明无效）。
pub(crate) fn expand(value: &str) -> Option<Vec<(&'static str, String)>> {
    let f = fl_script::shorthand::parse_font_shorthand(value)?;
    let or = |v: Option<String>, initial: &str| v.unwrap_or_else(|| initial.to_owned());
    Some(vec![
        ("font-style", or(f.style, "normal")),
        ("font-variant-caps", or(f.variant_caps, "normal")),
        ("font-variant-ligatures", "normal".to_owned()),
        ("font-variant-numeric", "normal".to_owned()),
        ("font-variant-east-asian", "normal".to_owned()),
        ("font-variant-alternates", "normal".to_owned()),
        ("font-variant-position", "normal".to_owned()),
        ("font-variant-emoji", "normal".to_owned()),
        ("font-weight", or(f.weight, "normal")),
        ("font-stretch", or(f.stretch, "normal")),
        ("font-size", f.size),
        ("line-height", or(f.line_height, "normal")),
        ("font-family", f.family),
        ("font-size-adjust", "none".to_owned()),
        ("font-kerning", "auto".to_owned()),
        ("font-feature-settings", "normal".to_owned()),
        ("font-variation-settings", "normal".to_owned()),
        ("font-language-override", "normal".to_owned()),
        ("font-optical-sizing", "auto".to_owned()),
    ])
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
        assert_eq!(get(&v, "font-variant-caps"), "normal");
        assert_eq!(get(&v, "font-stretch"), "normal");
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
