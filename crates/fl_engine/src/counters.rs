//! CSS Lists §4：按照文档树顺序作用于同胞，子树新建的计数器不泄漏到上层。
use super::{generated, ComputedStyle, Display, DomTree, NodeId, Pseudo};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub(super) struct Counters {
    reset: Vec<(String, i32)>,
    increment: Vec<(String, i32)>,
    set: Vec<(String, i32)>,
}

fn parse(value: &str, default: i32) -> Option<Vec<(String, i32)>> {
    let mut entries = Vec::new();
    if value.eq_ignore_ascii_case("none") {
        return Some(entries);
    }
    let mut it = value.split_ascii_whitespace().peekable();
    while let Some(name) = it.next() {
        if name.eq_ignore_ascii_case("none") || name.parse::<i32>().is_ok() {
            return None;
        }
        let amount = if let Some(v) = it.peek().and_then(|n| n.parse::<i32>().ok()) {
            it.next();
            v
        } else {
            default
        };
        entries.push((name.to_owned(), amount));
    }
    Some(entries)
}

pub(super) fn apply(style: &mut ComputedStyle, key: &str, value: &str) -> bool {
    let (field, default) = match key {
        "counter-reset" => (&mut style.counters.reset, 0),
        "counter-increment" => (&mut style.counters.increment, 1),
        "counter-set" => (&mut style.counters.set, 0),
        _ => return false,
    };
    if let Some(list) = parse(value, default) {
        *field = list;
    }
    true
}

type Scope = BTreeMap<String, i32>;
fn update(stack: &mut [Scope], ops: &Counters) {
    for (k, v) in &ops.reset {
        stack.last_mut().unwrap().insert(k.clone(), *v);
    }
    for (entries, inc) in [(&ops.increment, true), (&ops.set, false)] {
        for (name, n) in entries {
            let i = stack
                .iter()
                .rposition(|s| s.contains_key(name))
                .unwrap_or(stack.len() - 1);
            let val = stack[i].entry(name.clone()).or_insert(0);
            *val = if inc { val.saturating_add(*n) } else { *n };
        }
    }
}

pub(super) fn resolve(dom: &DomTree, root: NodeId, styles: &mut BTreeMap<NodeId, ComputedStyle>) {
    fn visit(
        dom: &DomTree,
        id: NodeId,
        styles: &mut BTreeMap<NodeId, ComputedStyle>,
        stack: &mut Vec<Scope>,
    ) {
        let Some(style) = styles.get_mut(&id) else {
            return;
        };
        if style.display == Display::None {
            return;
        }
        update(stack, &style.counters);
        let mut generated = std::mem::take(&mut style.generated);
        let mut children = Scope::new();
        if style.display == Display::ListItem {
            // HTML 有序列表的隐式计数器也能被 ::marker 与子级的 counter(list-item) 引用。
            children.insert("list-item".to_owned(), style.marker_ordinal);
        }
        stack.push(children);
        for current in [Pseudo::Marker, Pseudo::Before, Pseudo::After] {
            if current == Pseudo::After {
                for &child in &dom.node(id).children {
                    visit(dom, child, styles, stack);
                }
            }
            for (kind, output, child_style) in &mut generated {
                if *kind != current || child_style.display == Display::None {
                    continue;
                }
                update(stack, &child_style.counters);
                if let Some(raw) = child_style.counter_content.take() {
                    *output = generated::text(&raw, dom, id, |key| {
                        stack
                            .iter()
                            .rev()
                            .find_map(|s| s.get(key))
                            .copied()
                            .unwrap_or(0)
                    })
                    .unwrap_or_default();
                }
            }
        }
        stack.pop();
        styles.get_mut(&id).unwrap().generated = generated;
    }
    visit(dom, root, styles, &mut vec![Scope::new()]);
}
