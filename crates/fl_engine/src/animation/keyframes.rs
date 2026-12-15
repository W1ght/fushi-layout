//! `@keyframes` 规则（CSS Animations 1 §4）。
//!
//! - 名字是 `<custom-ident>` 或 `<string>`，区分大小写；`none` 与 CSS 全局关键字非法；
//! - 关键帧选择器是 `from` / `to` / 百分比的逗号列表，任一项非法则整块关键帧丢弃；
//! - 关键帧里的 `!important` 声明忽略；`animation-timing-function` 不是动画属性，作为该关键帧的缓动；
//!   其余不可动画的属性（`animation-*`、`transition-*`、`direction` 等）忽略；
//! - 同一偏移且同一缓动的关键帧合并（后者覆盖同名属性），与 Chromium 一致；
//! - 同名 `@keyframes` 以文档中最后一条为准（含 `@media` 条件：取最后一条条件成立的）。

use super::super::parse_declarations;
use super::easing::Easing;

/// 一个关键帧：偏移、可选缓动、属性声明（保持书写顺序）。
#[derive(Debug, Clone, PartialEq)]
pub struct Keyframe {
    pub offset: f64,
    pub easing: Option<Easing>,
    pub decls: Vec<(String, String)>,
}

/// 一条 `@keyframes` 规则。
#[derive(Debug, Clone, PartialEq)]
pub struct KeyframesRule {
    pub name: String,
    /// 外层 `@media` 条件（小写，全部成立才生效）。
    pub media: Vec<String>,
    /// 按偏移排序（稳定排序，保持同偏移的书写顺序）。
    pub frames: Vec<Keyframe>,
}

/// 关键帧里不参与动画的属性。
pub fn is_animatable(prop: &str) -> bool {
    !(prop.starts_with("animation")
        || prop.starts_with("-webkit-animation")
        || prop.starts_with("transition")
        || prop.starts_with("-webkit-transition")
        || matches!(
            prop,
            "direction"
                | "unicode-bidi"
                | "writing-mode"
                | "text-orientation"
                | "text-combine-upright"
                | "will-change"
                | "all"
                | "contain"
                | "container"
                | "container-name"
                | "container-type"
        ))
}

/// 解析 `@keyframes` 头部的名字；非法返回 `None`。
pub fn parse_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        let inner = &raw[1..raw.len() - 1];
        return (!inner.is_empty()).then(|| inner.to_owned());
    }
    // 非空且不以数字开头；只含标识符字符；不以「- 数字」开头。
    let starts_ok = raw.bytes().next().is_some_and(|b| !b.is_ascii_digit());
    let ident_chars = raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b >= 0x80);
    let dash_digit = raw.starts_with('-') && raw.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
    let valid = starts_ok && ident_chars && !dash_digit;
    let lower = raw.to_ascii_lowercase();
    if !valid
        || matches!(
            lower.as_str(),
            "none" | "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
        )
    {
        return None;
    }
    Some(raw.to_owned())
}

/// 解析 `@keyframes` 块体。
pub fn parse_body(name: String, media: Vec<String>, body: &str) -> KeyframesRule {
    let mut frames: Vec<Keyframe> = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find('{') {
        let selector = rest[..open].trim();
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            break;
        };
        let block = &after[..close];
        rest = &after[close + 1..];
        let Some(offsets) = parse_selectors(selector) else {
            continue;
        };
        let mut easing = None;
        let mut decls: Vec<(String, String)> = Vec::new();
        for d in parse_declarations(block) {
            if d.important {
                continue;
            }
            if d.key == "animation-timing-function" || d.key == "-webkit-animation-timing-function"
            {
                if let Some(e) = Easing::parse(&d.value) {
                    easing = Some(e);
                }
                continue;
            }
            if !is_animatable(&d.key) {
                continue;
            }
            decls.retain(|(k, _)| *k != d.key);
            decls.push((d.key, d.value));
        }
        for offset in offsets {
            // 同偏移同缓动的关键帧合并。
            if let Some(existing) = frames
                .iter_mut()
                .find(|f| f.offset == offset && f.easing == easing)
            {
                for (k, v) in &decls {
                    existing.decls.retain(|(ek, _)| ek != k);
                    existing.decls.push((k.clone(), v.clone()));
                }
            } else {
                frames.push(Keyframe {
                    offset,
                    easing: easing.clone(),
                    decls: decls.clone(),
                });
            }
        }
    }
    frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    KeyframesRule {
        name,
        media,
        frames,
    }
}

/// `from` / `to` / `<percentage>` 列表；任一项非法返回 `None`。
fn parse_selectors(raw: &str) -> Option<Vec<f64>> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let p = part.trim().to_ascii_lowercase();
        let offset = match p.as_str() {
            "from" => 0.0,
            "to" => 1.0,
            _ => {
                let num = p.strip_suffix('%')?;
                let v: f64 = super::easing::parse_number(num)?;
                if !(0.0..=100.0).contains(&v) {
                    return None;
                }
                v / 100.0
            }
        };
        out.push(offset);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_offsets_easing_and_merges() {
        let rule = parse_body(
            "fade".into(),
            Vec::new(),
            "from { opacity: 0; animation-timing-function: steps(2) } 50%, 100% { opacity: .5 } \
             to { color: red; transition: none } 5x% { opacity: 9 }",
        );
        assert_eq!(rule.frames.len(), 3);
        assert_eq!(rule.frames[0].offset, 0.0);
        assert!(rule.frames[0].easing.is_some());
        let last = &rule.frames[2];
        assert_eq!(last.offset, 1.0);
        assert_eq!(
            last.decls,
            vec![
                ("opacity".to_owned(), ".5".to_owned()),
                ("color".to_owned(), "red".to_owned())
            ]
        );
    }

    #[test]
    fn names() {
        assert_eq!(parse_name("spin").as_deref(), Some("spin"));
        assert_eq!(parse_name("'a b'").as_deref(), Some("a b"));
        assert!(parse_name("none").is_none());
        assert!(parse_name("1abc").is_none());
    }
}
