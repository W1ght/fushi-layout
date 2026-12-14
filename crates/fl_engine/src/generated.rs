//! 生成内容在选择器匹配后才生成排版子节点；导出一直使用原始文档的节点编号。
use super::{ComputedStyle, Display, DomTree, NodeId, NodeKind};
use crate::dom::DomNode;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pseudo {
    Before,
    After,
    Marker,
}

impl Pseudo {
    pub(super) fn split(selector: &str) -> (&str, Option<Self>) {
        for (suffix, pseudo) in [
            ("::marker", Self::Marker),
            ("::before", Self::Before),
            ("::after", Self::After),
            (":before", Self::Before),
            (":after", Self::After),
        ] {
            let Some(at) = selector.len().checked_sub(suffix.len()) else {
                continue;
            };
            if selector
                .get(at..)
                .is_some_and(|s| s.eq_ignore_ascii_case(suffix))
            {
                let base = &selector[..at];
                return (if base.is_empty() { "*" } else { base }, Some(pseudo));
            }
        }
        (selector, None)
    }
}

/// counter() 会生成独立的计数器文字盒。相邻字符串仍合并，但不能把标点与
/// 计数器并成同一个排版片段，否则前进量只量化一次，后续普通文本会偏移。
#[derive(Clone, Debug, Default)]
pub(super) struct Text {
    value: String,
    boundaries: Vec<usize>,
}

impl Text {
    fn fragments(&self) -> impl Iterator<Item = &str> {
        let mut start = 0;
        self.boundaries
            .iter()
            .copied()
            .chain(std::iter::once(self.value.len()))
            .filter_map(move |end| {
                let part = &self.value[start..end];
                start = end;
                (!part.is_empty()).then_some(part)
            })
    }
}

// CSS Syntax §4.3.5：字符串转义，最多六个十六进制位及一个可选空白终止符。
pub(super) fn text(
    value: &str,
    dom: &DomTree,
    id: NodeId,
    read: impl Fn(&str) -> i32,
) -> Option<Text> {
    parse_text(value, Some((dom, id)), read)
}

/// 页边距盒的 `content`：字符串与 `counter()`（`page`、`pages` 等由 `read` 给值）。非法时为 `None`。
pub(crate) fn evaluate(value: &str, read: impl Fn(&str) -> i32) -> Option<String> {
    parse_text(value, None, read).map(|t| t.value)
}

pub(super) fn literal(value: &str) -> Option<String> {
    parse_text(value, None, |_| 0).map(|s| s.value)
}

fn parse_text(
    value: &str,
    source: Option<(&DomTree, NodeId)>,
    read: impl Fn(&str) -> i32,
) -> Option<Text> {
    let mut value = value.trim();
    if value.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut boundaries = Vec::new();
    while !value.is_empty() {
        if let Some(rest) = super::strip_prefix_ci(value, "counter(") {
            let (args, tail) = rest.split_once(')')?;
            let (key, kind) = args.split_once(',').unwrap_or((args, "decimal"));
            if key.trim().is_empty() || !kind.trim().eq_ignore_ascii_case("decimal") {
                return None;
            }
            boundaries.push(out.len());
            out.push_str(&read(key.trim()).to_string());
            boundaries.push(out.len());
            value = tail.trim_start();
            continue;
        }
        if let Some(rest) = super::strip_prefix_ci(value, "attr(") {
            let (dom, id) = source?;
            let (name, tail) = rest.split_once(')')?;
            out.push_str(
                dom.attr(id, &name.trim().to_ascii_lowercase())
                    .unwrap_or(""),
            );
            value = tail.trim_start();
            continue;
        }
        let mut chars = value.chars();
        let quote = chars.next()?;
        if !matches!(quote, '\'' | '"') {
            return None;
        }
        loop {
            match chars.next()? {
                c if c == quote => break,
                '\\' => match chars.next()? {
                    '\n' => {}
                    digit if digit.is_ascii_hexdigit() => {
                        let mut code = digit.to_digit(16)?;
                        for _ in 1..6 {
                            let Some(d) =
                                chars.as_str().chars().next().and_then(|v| v.to_digit(16))
                            else {
                                break;
                            };
                            chars.next();
                            code = code * 16 + d;
                        }
                        if chars.as_str().starts_with([' ', '\n', '\t', '\r', '\x0c']) {
                            chars.next();
                        }
                        out.push(
                            char::from_u32(code)
                                .filter(|c| *c != '\0')
                                .unwrap_or('\u{fffd}'),
                        );
                    }
                    c => out.push(c),
                },
                '\n' => return None,
                c => out.push(c),
            }
        }
        value = chars.as_str().trim_start();
    }
    Some(Text {
        value: out,
        boundaries,
    })
}

pub(crate) fn is_generated(dom: &DomTree, id: NodeId) -> bool {
    matches!(dom.tag_name(id), Some("::before" | "::after" | "::marker"))
}

type Styles = BTreeMap<NodeId, ComputedStyle>;

/// 只在命中生成内容时分配副本，避免改变源 DOM、:empty 和子节点索引。
pub(crate) fn expand(dom: &DomTree, styles: &Styles) -> Option<(DomTree, Styles)> {
    if !styles.values().any(|s| {
        s.generated
            .iter()
            .any(|(kind, _, _)| *kind != Pseudo::Marker)
    }) {
        return None;
    }
    let mut tree = dom.clone();
    let mut computed = styles.clone();
    for (&id, style) in styles {
        for (pseudo, text, child_style) in &style.generated {
            if *pseudo == Pseudo::Marker || child_style.display == Display::None {
                continue;
            }
            let elem = tree.nodes.len();
            tree.nodes.push(DomNode {
                id: elem,
                parent: Some(id),
                children: Vec::new(),
                kind: NodeKind::Element {
                    tag: match pseudo {
                        Pseudo::Marker => "::marker",
                        Pseudo::Before => "::before",
                        Pseudo::After => "::after",
                    }
                    .into(),
                    attrs: BTreeMap::new(),
                },
            });
            let children = &mut tree.nodes[id].children;
            match pseudo {
                Pseudo::Before | Pseudo::Marker => children.insert(0, elem),
                Pseudo::After => children.push(elem),
            }
            computed.insert(elem, child_style.clone());
            for fragment in text.fragments() {
                let child = tree.nodes.len();
                tree.nodes[elem].children.push(child);
                tree.nodes.push(DomNode {
                    id: child,
                    parent: Some(elem),
                    children: Vec::new(),
                    kind: NodeKind::Text(fragment.to_owned()),
                });
            }
        }
    }
    Some((tree, computed))
}

impl ComputedStyle {
    /// 标记文字与其绘制样式分离。没有 content 的 ::marker 只改变原标记的字体与颜色。
    pub(crate) fn marker_content(&self) -> (&ComputedStyle, Option<&str>) {
        if let Some((_, text, marker)) = self
            .generated
            .iter()
            .find(|(kind, _, _)| *kind == Pseudo::Marker)
        {
            if marker.marker_override {
                return (marker, Some(&text.value));
            }
            return (marker, self.marker_string.as_deref());
        }
        (self, self.marker_string.as_deref())
    }
}

pub(super) fn number_items(dom: &DomTree, styles: &mut Styles) {
    if !styles.values().any(|s| s.display == Display::ListItem) {
        return;
    }
    for node in &dom.nodes {
        if node.children.is_empty() {
            continue;
        }
        let reversed =
            dom.tag_name(node.id) == Some("ol") && dom.attr(node.id, "reversed").is_some();
        let number = |id, key| dom.attr(id, key).and_then(|s| s.trim().parse::<i32>().ok());
        let mut ordinal = number(node.id, "start").unwrap_or_else(|| {
            if reversed {
                node.children
                    .iter()
                    .filter(|c| {
                        styles
                            .get(c)
                            .is_some_and(|s| s.display == Display::ListItem)
                    })
                    .count() as i32
            } else {
                1
            }
        });
        for &child in &node.children {
            let Some(style) = styles.get_mut(&child) else {
                continue;
            };
            if style.display != Display::ListItem {
                continue;
            }
            if dom.tag_name(child) == Some("li") {
                ordinal = number(child, "value").unwrap_or(ordinal);
            }
            style.marker_ordinal = ordinal;
            ordinal = ordinal.saturating_add(if reversed { -1 } else { 1 });
        }
    }
}

#[cfg(test)]
mod content_tests {
    use super::*;
    #[test]
    fn counters_keep_their_own_text_fragments() {
        let content = parse_text(
            r#""序" counter(a) "：" " " counter(b) counter(c) ".""#,
            None,
            |name| if name == "b" { -3 } else { 12 },
        )
        .unwrap();
        assert_eq!(
            content.fragments().collect::<Vec<_>>(),
            ["序", "12", "： ", "-3", "12", "."]
        );
        assert_eq!(content.value, "序12： -312.");
    }
}
