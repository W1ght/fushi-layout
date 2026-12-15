//! 列表项序号：HTML §4.4.8 `ol` 的 start / reversed 与 `li` 的 value，加上 CSS Lists 3 的
//! `counter-set: list-item` / `counter-increment: list-item`。
//!
//! 对齐 Blink `ListItemOrdinal`（`CSSListCounterAccounting` 与 `CSSCounterResetReversed`
//! 在 Chromium 稳定版均未开启时的路径）：
//! - 列表所有者是渲染出来的 `ul` / `ol` / `menu`；序号不跨越所有者。没有所有者时，
//!   列表项的父元素充当列表（`EnclosingList`）；
//! - 列表项自身的 `counter-set: list-item N` 直接给出 N；`counter-increment: list-item N` 改变步长；
//! - 其余情况下 `li` 的 value 属性给出显式值；否则取前一项的值加步长；第一项从
//!   `start`（缺省为 1，reversed 时为列表项个数）起算；
//! - `ol` 以外元素上的 `counter-reset: list-item` 不影响标记（需要 `CSSCounterResetReversed`）。

use super::{ComputedStyle, Display, DomTree, NodeId, NodeKind};
use std::collections::{BTreeMap, BTreeSet};

type Styles = BTreeMap<NodeId, ComputedStyle>;

/// HTML §2.3.4.1 解析整数：跳过前导 ASCII 空白，可选正负号，读到第一个非数字为止；溢出无效。
pub(super) fn parse_html_integer(text: &str) -> Option<i32> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0c', '\r']);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let end = digits
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let magnitude: i64 = digits[..end].parse().ok()?;
    i32::try_from(if negative { -magnitude } else { magnitude }).ok()
}

/// 按文档先序收集渲染出来的元素（跳过 display:none 子树）。
fn rendered(dom: &DomTree, styles: &Styles) -> Vec<NodeId> {
    let mut out = Vec::new();
    let Some(root) = dom.document_element() else {
        return out;
    };
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !matches!(dom.node(id).kind, NodeKind::Element { .. }) {
            continue;
        }
        if styles.get(&id).is_none_or(|s| s.display == Display::None) {
            continue;
        }
        out.push(id);
        stack.extend(dom.node(id).children.iter().rev());
    }
    out
}

fn is_owner_tag(dom: &DomTree, id: NodeId) -> bool {
    matches!(dom.tag_name(id), Some("ul" | "ol" | "menu"))
}

/// Blink `ListItemOrdinal::EnclosingList`。
fn enclosing_list(dom: &DomTree, shown: &BTreeSet<NodeId>, item: NodeId) -> Option<NodeId> {
    let mut first = None;
    let mut cur = dom.node(item).parent;
    while let Some(id) = cur {
        if is_owner_tag(dom, id) && shown.contains(&id) {
            return Some(id);
        }
        first.get_or_insert(id);
        cur = dom.node(id).parent;
    }
    first
}

/// 为全部列表项写入 `marker_ordinal`。
pub(super) fn number_items(dom: &DomTree, styles: &mut Styles) {
    if !styles.values().any(|s| s.display == Display::ListItem) {
        return;
    }
    let order = rendered(dom, styles);
    let shown: BTreeSet<NodeId> = order.iter().copied().collect();
    let mut lists: Vec<(NodeId, Vec<NodeId>)> = Vec::new();
    let mut index: BTreeMap<NodeId, usize> = BTreeMap::new();
    for &id in &order {
        if styles
            .get(&id)
            .is_none_or(|s| s.display != Display::ListItem)
        {
            continue;
        }
        let Some(list) = enclosing_list(dom, &shown, id) else {
            continue;
        };
        let slot = *index.entry(list).or_insert_with(|| {
            lists.push((list, Vec::new()));
            lists.len() - 1
        });
        lists[slot].1.push(id);
    }
    for (list, items) in lists {
        let is_ol = dom.tag_name(list) == Some("ol");
        let reversed = is_ol && dom.attr(list, "reversed").is_some();
        // HTMLOListElement::InitialCounter：start 属性，缺省时 reversed 取项数、否则取 1。
        let initial: Option<i64> = is_ol.then(|| {
            dom.attr(list, "start")
                .and_then(parse_html_integer)
                .map_or(if reversed { items.len() as i64 } else { 1 }, i64::from)
        });
        let mut previous: Option<i64> = None;
        for item in items {
            let Some(style) = styles.get_mut(&item) else {
                continue;
            };
            let (_, set, increment) = style.counters.list_item();
            let value = if let Some(set) = set {
                i64::from(set)
            } else {
                let step = increment.map_or(if reversed { -1 } else { 1 }, i64::from);
                let explicit = (dom.tag_name(item) == Some("li"))
                    .then(|| dom.attr(item, "value").and_then(parse_html_integer))
                    .flatten();
                match explicit {
                    Some(v) => i64::from(v),
                    None => {
                        let base = match (previous, initial) {
                            (Some(p), _) => p,
                            (None, Some(start)) => start + if reversed { 1 } else { -1 },
                            (None, None) => 0,
                        };
                        base + step
                    }
                }
            };
            let value = value.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
            style.marker_ordinal = value as i32;
            previous = Some(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_html_integer;

    #[test]
    fn html_integers() {
        assert_eq!(parse_html_integer("  12abc"), Some(12));
        assert_eq!(parse_html_integer("-3"), Some(-3));
        assert_eq!(parse_html_integer("+7"), Some(7));
        assert_eq!(parse_html_integer("x1"), None);
        assert_eq!(parse_html_integer("99999999999"), None);
        assert_eq!(parse_html_integer(""), None);
    }
}
