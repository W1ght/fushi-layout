//! 着重号的简写、长属性与继承。位置不属于简写，不能被简写重置。
use super::{parse_color, split_top_level_ws, unquote, ComputedStyle, WritingMode};

pub(super) fn apply(style: &mut ComputedStyle, parent: &ComputedStyle, key: &str, val: &str) {
    let inherit = matches!(val.to_ascii_lowercase().as_str(), "inherit" | "unset");
    match key {
        "text-emphasis-position" => {
            if inherit {
                style.emphasis_under = parent.emphasis_under;
                style.emphasis_left = parent.emphasis_left;
                return;
            }
            let lower = val.trim().to_ascii_lowercase();
            if lower == "initial" {
                style.emphasis_left = false;
                style.emphasis_under = false;
                return;
            }
            // 语法 `[ over | under ] && [ right | left ]?`：横排侧必填，缺省或重复时整条作废。
            let mut under = None;
            let mut left = None;
            for token in lower.split_ascii_whitespace() {
                match token {
                    "over" | "under" if under.is_none() => under = Some(token == "under"),
                    "left" | "right" if left.is_none() => left = Some(token == "left"),
                    _ => return,
                }
            }
            let Some(under) = under else {
                return;
            };
            style.emphasis_left = left.unwrap_or(false);
            style.emphasis_under = under;
        }
        "text-emphasis-color" => {
            if inherit {
                style.emphasis_color = parent.emphasis_color
            } else if matches!(
                val.to_ascii_lowercase().as_str(),
                "currentcolor" | "initial"
            ) {
                style.emphasis_color = None
            } else if let Some(color) = parse_color(val) {
                style.emphasis_color = Some(color)
            }
        }
        _ => {
            let shorthand = key == "text-emphasis";
            if inherit {
                style.text_emphasis = parent.text_emphasis.clone();
                if shorthand {
                    style.emphasis_color = parent.emphasis_color
                }
                return;
            }
            let mut color = None;
            let mut shape = None;
            let mut open = None;
            let mut custom = None;
            let mut none = false;
            for token in split_top_level_ws(val) {
                let lower = token.to_ascii_lowercase();
                match lower.as_str() {
                    "none" | "initial" => none = true,
                    "filled" | "open" if open.is_none() => open = Some(lower == "open"),
                    "dot" | "circle" | "double-circle" | "triangle" | "sesame"
                        if shape.is_none() =>
                    {
                        shape = Some(lower)
                    }
                    "currentcolor" if shorthand => color = None,
                    _ if token.starts_with(['\'', '"'])
                        && token.len() >= 2
                        && token.ends_with(&token[..1]) =>
                    {
                        custom = crate::text::segment_graphemes(unquote(token))
                            .into_iter()
                            .next()
                            .map(|c| c.text);
                    }
                    _ if shorthand => {
                        let Some(c) = parse_color(token) else { return };
                        color = Some(c)
                    }
                    _ => return,
                }
            }
            if (none || custom.is_some()) && (open.is_some() || shape.is_some()) {
                return;
            }
            style.text_emphasis = if shape.is_some() || open.is_some() {
                let default = if style.writing_mode == WritingMode::HorizontalTb {
                    "circle"
                } else {
                    "sesame"
                };
                let (filled, hollow) = match shape.as_deref().unwrap_or(default) {
                    "dot" => ('•', '◦'),
                    "circle" => ('●', '○'),
                    "double-circle" => ('◉', '◎'),
                    "triangle" => ('▲', '△'),
                    _ => ('﹅', '﹆'),
                };
                Some(
                    if open.unwrap_or(false) {
                        hollow
                    } else {
                        filled
                    }
                    .to_string(),
                )
            } else {
                custom
            };
            if shorthand {
                style.emphasis_color = color
            }
        }
    }
}
