//! CSS Box Alignment 3 的声明值解析，弹性与网格共用一份取值表。
//!
//! 照 Blink（refs/branch-heads/8127）`css_parsing_utils.cc` 的
//! `ConsumeContentDistributionOverflowPosition` / `ConsumeSelfPositionOverflowPosition`、
//! `longhands_custom.cc` 的各 `ParseSingleValue` 与 `shorthands_custom.cc` 的 `place-*`：
//!
//! - 内容对齐（`align-content` / `justify-content`）：`normal`、`[first] baseline`（Blink 不接受
//!   `last baseline`；`justify-content` 拒绝全部基线值）、`<content-distribution>`，或
//!   `<overflow-position>? <content-position>`；`left / right` 只属于 `justify-content`。
//! - 自身对齐（`align-items / align-self / justify-items / justify-self`）：`auto`（`*-items`
//!   不接受）、`normal`、`stretch`、`[first | last]? baseline`，或
//!   `<overflow-position>? <self-position>`；`left / right` 只属于 `justify-*`；
//!   `justify-items` 另有 `legacy` 与 `legacy && [left | right | center]`。
//! - `place-content`：`<align-content> <justify-content>?`，省略时取同一值（首值为基线时
//!   justify 取 `start`）。`place-items / place-self` 同理，第二个省略时把第一个再按 justify
//!   属性解析一遍。
//! - CSS 全局关键字由 [`wide`] 识别；这些属性都不继承，`unset / revert` 按初始值。
//!
//! 这里只产出规范层面的值；各布局怎样回退（例如弹性容器里内容对齐的 `baseline` 按 start、
//! `normal / stretch` 的 `justify-content` 按 flex-start）由弹性与网格各自映射。
use super::AlignItems;

/// 声明值是 CSS 全局关键字时的处理方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wide {
    /// `inherit`：取父元素的计算值。
    Inherit,
    /// `initial / unset / revert / revert-layer`：对不继承的属性都是初始值。
    Initial,
}

/// 识别 CSS 全局关键字。
pub(crate) fn wide(value: &str) -> Option<Wide> {
    match value.trim().to_ascii_lowercase().as_str() {
        "inherit" => Some(Wide::Inherit),
        "initial" | "unset" | "revert" | "revert-layer" => Some(Wide::Initial),
        _ => None,
    }
}

/// `<content-position>` 与 `justify-content` 额外的 `left / right`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContentPosition {
    Start,
    End,
    FlexStart,
    FlexEnd,
    Center,
    Left,
    Right,
}

/// `<content-distribution>`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContentDistribution {
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Stretch,
}

/// 内容对齐的声明值（Blink `CSSContentDistributionValue`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContentValue {
    Normal,
    /// `baseline` / `first baseline`。
    Baseline,
    Distribution(ContentDistribution),
    Position {
        position: ContentPosition,
        /// `safe` 溢出对齐（`unsafe` 与省略相同）。
        safe: bool,
    },
}

/// 内容对齐的轴：`align-content` 或 `justify-content`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContentAxis {
    Align,
    Justify,
}

/// 自身对齐的属性。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelfProperty {
    AlignItems,
    AlignSelf,
    JustifyItems,
    JustifySelf,
}

impl SelfProperty {
    fn justify(self) -> bool {
        matches!(self, SelfProperty::JustifyItems | SelfProperty::JustifySelf)
    }

    fn items(self) -> bool {
        matches!(self, SelfProperty::AlignItems | SelfProperty::JustifyItems)
    }
}

/// 自身对齐的声明值。位置沿用 [`AlignItems`]（项目与容器书写模式相同时 `self-start /
/// self-end` 等同 `start / end`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelfValue {
    Item {
        align: AlignItems,
        /// `safe` 溢出对齐。
        safe: bool,
    },
    /// `justify-items: legacy`，可带 `left / right / center`。
    Legacy(Option<AlignItems>),
}

fn words(value: &str) -> Vec<String> {
    value
        .split_ascii_whitespace()
        .map(str::to_ascii_lowercase)
        .collect()
}

fn content_position(word: &str, axis: ContentAxis) -> Option<ContentPosition> {
    Some(match word {
        "start" => ContentPosition::Start,
        "end" => ContentPosition::End,
        "flex-start" => ContentPosition::FlexStart,
        "flex-end" => ContentPosition::FlexEnd,
        "center" => ContentPosition::Center,
        "left" if axis == ContentAxis::Justify => ContentPosition::Left,
        "right" if axis == ContentAxis::Justify => ContentPosition::Right,
        _ => return None,
    })
}

/// 从开头读一个内容对齐值，返回值与读掉的词数。
fn consume_content(t: &[String], axis: ContentAxis) -> Option<(ContentValue, usize)> {
    let first = t.first()?.as_str();
    let distribution = |d| Some((ContentValue::Distribution(d), 1));
    match first {
        "normal" => Some((ContentValue::Normal, 1)),
        // `justify-content` 不接受 <baseline-position>。
        "baseline" | "first" | "last" if axis == ContentAxis::Justify => None,
        "baseline" => Some((ContentValue::Baseline, 1)),
        "first" => (t.get(1).map(String::as_str) == Some("baseline"))
            .then_some((ContentValue::Baseline, 2)),
        "space-between" => distribution(ContentDistribution::SpaceBetween),
        "space-around" => distribution(ContentDistribution::SpaceAround),
        "space-evenly" => distribution(ContentDistribution::SpaceEvenly),
        "stretch" => distribution(ContentDistribution::Stretch),
        "safe" | "unsafe" => {
            let position = content_position(t.get(1)?, axis)?;
            Some((
                ContentValue::Position {
                    position,
                    safe: first == "safe",
                },
                2,
            ))
        }
        _ => Some((
            ContentValue::Position {
                position: content_position(first, axis)?,
                safe: false,
            },
            1,
        )),
    }
}

fn self_position(word: &str, property: SelfProperty) -> Option<AlignItems> {
    Some(match word {
        "start" | "self-start" => AlignItems::Start,
        "end" | "self-end" => AlignItems::End,
        "flex-start" => AlignItems::FlexStart,
        "flex-end" => AlignItems::FlexEnd,
        "center" => AlignItems::Center,
        "left" if property.justify() => AlignItems::Left,
        "right" if property.justify() => AlignItems::Right,
        _ => return None,
    })
}

/// 从开头读一个自身对齐值，返回值与读掉的词数。
fn consume_self(t: &[String], property: SelfProperty) -> Option<(SelfValue, usize)> {
    let first = t.first()?.as_str();
    let second = t.get(1).map(String::as_str);
    let item = |align, n| Some((SelfValue::Item { align, safe: false }, n));
    if property == SelfProperty::JustifyItems {
        let legacy_position = |w: Option<&str>| match w {
            Some("left") => Some(AlignItems::Left),
            Some("right") => Some(AlignItems::Right),
            Some("center") => Some(AlignItems::Center),
            _ => None,
        };
        if first == "legacy" {
            return Some(match legacy_position(second) {
                Some(p) => (SelfValue::Legacy(Some(p)), 2),
                None => (SelfValue::Legacy(None), 1),
            });
        }
        if let (Some(p), Some("legacy")) = (legacy_position(Some(first)), second) {
            return Some((SelfValue::Legacy(Some(p)), 2));
        }
    }
    match first {
        "auto" if property.items() => None,
        "auto" => item(AlignItems::Auto, 1),
        "normal" => item(AlignItems::Normal, 1),
        "stretch" => item(AlignItems::Stretch, 1),
        "baseline" => item(AlignItems::Baseline, 1),
        "first" if second == Some("baseline") => item(AlignItems::Baseline, 2),
        "last" if second == Some("baseline") => item(AlignItems::LastBaseline, 2),
        "safe" | "unsafe" => {
            let align = self_position(second?, property)?;
            Some((
                SelfValue::Item {
                    align,
                    safe: first == "safe",
                },
                2,
            ))
        }
        _ => item(self_position(first, property)?, 1),
    }
}

/// 解析内容对齐的完整声明值（全局关键字除外）。
pub(crate) fn parse_content(value: &str, axis: ContentAxis) -> Option<ContentValue> {
    let t = words(value);
    consume_content(&t, axis)
        .filter(|&(_, n)| n == t.len())
        .map(|(v, _)| v)
}

/// 解析自身对齐的完整声明值（全局关键字除外）。
pub(crate) fn parse_self(value: &str, property: SelfProperty) -> Option<SelfValue> {
    let t = words(value);
    consume_self(&t, property)
        .filter(|&(_, n)| n == t.len())
        .map(|(v, _)| v)
}

/// `place-content`，返回 (align-content, justify-content)。
pub(crate) fn parse_place_content(value: &str) -> Option<(ContentValue, ContentValue)> {
    let t = words(value);
    let (align, n) = consume_content(&t, ContentAxis::Align)?;
    let rest = &t[n..];
    let justify = if !rest.is_empty() {
        let (j, m) = consume_content(rest, ContentAxis::Justify)?;
        (m == rest.len()).then_some(j)?
    } else if align == ContentValue::Baseline {
        ContentValue::Position {
            position: ContentPosition::Start,
            safe: false,
        }
    } else {
        let (j, m) = consume_content(&t, ContentAxis::Justify)?;
        (m == t.len()).then_some(j)?
    };
    Some((align, justify))
}

/// `place-items` / `place-self`：`items` 为真时是 `place-items`。返回 (align, justify)。
pub(crate) fn parse_place_self(value: &str, items: bool) -> Option<(SelfValue, SelfValue)> {
    let (a_prop, j_prop) = if items {
        (SelfProperty::AlignItems, SelfProperty::JustifyItems)
    } else {
        (SelfProperty::AlignSelf, SelfProperty::JustifySelf)
    };
    let t = words(value);
    let (align, n) = consume_self(&t, a_prop)?;
    let rest = &t[n..];
    // 第二个分量省略时把第一个再按 justify 属性解析，须读掉同样多的词。
    let src = if rest.is_empty() { &t[..] } else { rest };
    let (justify, m) = consume_self(src, j_prop)?;
    (m == src.len()).then_some((align, justify))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(position: ContentPosition, safe: bool) -> ContentValue {
        ContentValue::Position { position, safe }
    }

    fn item(align: AlignItems, safe: bool) -> SelfValue {
        SelfValue::Item { align, safe }
    }

    #[test]
    fn content_values_follow_blink_grammar() {
        use ContentAxis::*;
        assert_eq!(
            parse_content("safe center", Align),
            Some(pos(ContentPosition::Center, true))
        );
        assert_eq!(
            parse_content("unsafe end", Justify),
            Some(pos(ContentPosition::End, false))
        );
        assert_eq!(
            parse_content("first baseline", Align),
            Some(ContentValue::Baseline)
        );
        // Blink 的内容对齐不接受 last baseline；justify-content 拒绝全部基线值。
        assert_eq!(parse_content("last baseline", Align), None);
        assert_eq!(parse_content("baseline", Justify), None);
        // left / right 只属于 justify-content。
        assert_eq!(parse_content("left", Align), None);
        assert_eq!(
            parse_content("right", Justify),
            Some(pos(ContentPosition::Right, false))
        );
        // overflow-position 只能修饰位置关键字，且必须在前。
        assert_eq!(parse_content("safe space-between", Align), None);
        assert_eq!(parse_content("center safe", Align), None);
        assert_eq!(parse_content("safe", Align), None);
        assert_eq!(parse_content("center center", Align), None);
    }

    #[test]
    fn self_values_follow_blink_grammar() {
        use SelfProperty::*;
        assert_eq!(parse_self("auto", AlignItems), None);
        assert_eq!(parse_self("auto", JustifyItems), None);
        assert_eq!(
            parse_self("auto", AlignSelf),
            Some(item(super::AlignItems::Auto, false))
        );
        assert_eq!(
            parse_self("last baseline", AlignSelf),
            Some(item(super::AlignItems::LastBaseline, false))
        );
        assert_eq!(
            parse_self("safe self-end", JustifySelf),
            Some(item(super::AlignItems::End, true))
        );
        assert_eq!(parse_self("left", AlignSelf), None);
        assert_eq!(parse_self("safe stretch", AlignSelf), None);
        assert_eq!(
            parse_self("center legacy", JustifyItems),
            Some(SelfValue::Legacy(Some(super::AlignItems::Center)))
        );
        assert_eq!(parse_self("legacy start", JustifyItems), None);
        assert_eq!(parse_self("legacy", JustifySelf), None);
    }

    #[test]
    fn place_shorthands_copy_or_split() {
        assert_eq!(
            parse_place_content("center"),
            Some((
                pos(ContentPosition::Center, false),
                pos(ContentPosition::Center, false)
            ))
        );
        // 单个基线值：justify 取 start。
        assert_eq!(
            parse_place_content("first baseline"),
            Some((ContentValue::Baseline, pos(ContentPosition::Start, false)))
        );
        assert_eq!(
            parse_place_content("safe end left"),
            Some((
                pos(ContentPosition::End, true),
                pos(ContentPosition::Left, false)
            ))
        );
        assert_eq!(parse_place_content("left"), None);
        assert_eq!(parse_place_content("center baseline"), None);
        assert_eq!(parse_place_content("center end start"), None);
        // place-items 的第二个分量也要校验，不再只看首分量。
        assert_eq!(
            parse_place_self("center right", true),
            Some((
                item(AlignItems::Center, false),
                item(AlignItems::Right, false)
            ))
        );
        assert_eq!(parse_place_self("center bogus", true), None);
        assert_eq!(parse_place_self("auto", true), None);
        assert_eq!(
            parse_place_self("auto", false),
            Some((item(AlignItems::Auto, false), item(AlignItems::Auto, false)))
        );
        assert_eq!(
            parse_place_self("normal legacy", true),
            Some((item(AlignItems::Normal, false), SelfValue::Legacy(None)))
        );
        // 单个 left：align-items 不接受。
        assert_eq!(parse_place_self("left", true), None);
    }

    #[test]
    fn wide_keywords() {
        assert_eq!(wide(" INHERIT "), Some(Wide::Inherit));
        assert_eq!(wide("revert-layer"), Some(Wide::Initial));
        assert_eq!(wide("center"), None);
    }
}
