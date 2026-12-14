//! 着重号的简写、长属性与继承。位置不属于简写，不能被简写重置。
use super::{parse_color, split_top_level_ws, unquote, ComputedStyle, WritingMode};
use std::borrow::Cow;

/// `text-emphasis-style` 的计算值。只写 `filled` / `open` 时形状保持 `auto`，
/// 到使用时才按元素自己的书写模式决定（Blink `ComputedStyle::GetTextEmphasisMark`），
/// 继承给不同书写模式的后代时各自解析。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EmphasisMark {
    /// 形状为 auto；字段为是否空心。
    Auto { open: bool },
    /// 关键字形状已确定的符号字符。
    Shape(char),
    /// `<string>` 的首个字素簇。
    Custom(String),
}

impl EmphasisMark {
    /// 着重号的使用值。Blink 158 在横排排版模式把 auto 解析为 dot（U+2022 / U+25E6），
    /// 竖排为 sesame（U+FE45 / U+FE46）。
    pub(crate) fn text(&self, writing_mode: WritingMode) -> Cow<'_, str> {
        match self {
            Self::Auto { open } => {
                let (filled, hollow) = if writing_mode == WritingMode::HorizontalTb {
                    ('\u{2022}', '\u{25E6}')
                } else {
                    ('\u{FE45}', '\u{FE46}')
                };
                Cow::Owned(if *open { hollow } else { filled }.to_string())
            }
            Self::Shape(ch) => Cow::Owned(ch.to_string()),
            Self::Custom(text) => Cow::Borrowed(text.as_str()),
        }
    }
}

impl ComputedStyle {
    /// 当前元素的着重号字符串；`none` 或空字符串返回 `None`。
    pub(crate) fn emphasis_mark(&self) -> Option<Cow<'_, str>> {
        let text = self.text_emphasis.as_ref()?.text(self.writing_mode);
        (!text.is_empty()).then_some(text)
    }
}

/// Blink `Character::CanReceiveTextEmphasis`：空白、分隔符、控制与格式字符、
/// 未分配码位，以及 CSS Text 列出的几个词分隔符不加着重号。标点仍然加。
pub(crate) fn can_receive_emphasis(ch: char) -> bool {
    use icu_properties::{maps, GeneralCategory};
    let gc = maps::general_category().get(ch);
    if matches!(
        gc,
        GeneralCategory::SpaceSeparator
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
            | GeneralCategory::Unassigned
            | GeneralCategory::Control
            | GeneralCategory::Format
    ) {
        return false;
    }
    !matches!(
        ch,
        '\u{1361}' | '\u{10100}' | '\u{10101}' | '\u{1039F}' | '\u{0F0B}' | '\u{0F0C}'
    )
}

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
            let open_shape = open.unwrap_or(false);
            style.text_emphasis = match shape.as_deref() {
                // 只给出填充方式时形状为 auto，留到使用时按书写模式解析。
                None if open.is_some() => Some(EmphasisMark::Auto { open: open_shape }),
                None => custom.map(EmphasisMark::Custom),
                Some(name) => {
                    let (filled, hollow) = match name {
                        "dot" => ('\u{2022}', '\u{25E6}'),
                        "circle" => ('\u{25CF}', '\u{25CB}'),
                        "double-circle" => ('\u{25C9}', '\u{25CE}'),
                        "triangle" => ('\u{25B2}', '\u{25B3}'),
                        _ => ('\u{FE45}', '\u{FE46}'),
                    };
                    Some(EmphasisMark::Shape(if open_shape {
                        hollow
                    } else {
                        filled
                    }))
                }
            };
            if shorthand {
                style.emphasis_color = color
            }
        }
    }
}
