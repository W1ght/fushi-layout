//! 离线宿主回放：只还原记录在案的无属性、纯行子树。先校验并解析全部路径，
//! 再修改父子关系；不能让前一个行组的上提改变下一个行组的编号。
use fl_engine::dom::{DomTree, NodeKind};
use std::collections::BTreeSet;

const INVALID: &str = "无效的宿主行组清单或 DOM 结构";

pub(super) fn restore(dom: &mut DomTree, paths: &str) -> Result<(), String> {
    if paths.len() > 16384 {
        return Err(INVALID.into());
    }
    let html = dom.document_element().ok_or(INVALID)?;
    let mut groups = BTreeSet::new();
    for path in paths.split(',') {
        let mut node = html;
        if !path.starts_with("1/") || !(3..=128).contains(&path.split('/').count()) {
            return Err(INVALID.into());
        }
        for part in path.split('/') {
            if part.is_empty()
                || part.len() > 6
                || part.len() > 1 && part.starts_with('0')
                || !part.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(INVALID.into());
            }
            let n = part.parse::<usize>().map_err(|_| INVALID)?;
            node = dom
                .node(node)
                .children
                .iter()
                .copied()
                .filter(|&c| dom.tag_name(c).is_some())
                .nth(n)
                .ok_or(INVALID)?;
        }
        let group = dom.node(node);
        let table = group.parent.ok_or(INVALID)?;
        let valid = matches!(&group.kind, NodeKind::Element{tag,attrs} if tag=="tbody" && attrs.is_empty())
            && dom.tag_name(table) == Some("table")
            && group
                .children
                .iter()
                .any(|&c| dom.tag_name(c) == Some("tr"))
            && group.children.iter().all(|&c| match &dom.node(c).kind {
                NodeKind::Comment => true,
                NodeKind::Text(t) => t.bytes().all(|c| c.is_ascii_whitespace()),
                NodeKind::Element { tag, .. } => tag == "tr",
                _ => false,
            });
        if !valid || !groups.insert((table, node)) || groups.len() > 256 {
            return Err(INVALID.into());
        }
    }
    for (table, node) in groups {
        let index = dom
            .node(table)
            .children
            .iter()
            .position(|&c| c == node)
            .ok_or(INVALID)?;
        let rows = std::mem::take(&mut dom.nodes[node].children);
        for &row in &rows {
            dom.nodes[row].parent = Some(table);
        }
        dom.nodes[node].parent = None;
        dom.nodes[table].children.splice(index..=index, rows);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_all_groups_before_mutating() {
        let mut dom=DomTree::parse("<table><tbody><tr></tr></tbody><tbody><tr></tr></tbody><tbody id='author'><tr></tr></tbody></table>");
        let table = dom
            .nodes
            .iter()
            .find(|n| dom.tag_name(n.id) == Some("table"))
            .unwrap()
            .id;
        for invalid in [
            "1/0/0,1/0/2",
            "1/0/0,1/0/0",
            "1/0/00",
            "1/0/-1",
            "1/0/0/0",
            "0/0/0",
        ] {
            assert!(restore(&mut dom, invalid).is_err());
            assert_eq!(dom.tag_name(dom.node(table).children[0]), Some("tbody"));
        }
        restore(&mut dom, "1/0/0,1/0/1").unwrap();
        let tags = dom
            .node(table)
            .children
            .iter()
            .map(|&c| dom.tag_name(c).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(tags, ["tr", "tr", "tbody"]);
        assert!(dom
            .node(table)
            .children
            .iter()
            .all(|&c| dom.node(c).parent == Some(table)));
    }
}
