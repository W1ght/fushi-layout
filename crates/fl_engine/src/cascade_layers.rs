//! 级联层树（CSS Cascade 5 §6.4）。
//!
//! - 层名可带点号（`@layer a.b`）表示子层，嵌套的 `@layer` 块同样登记为外层的子层；
//! - 匿名层（`@layer { }`、`@import … layer`）各自独立、无法再次引用；
//! - 层序是层树的后序遍历：同一父层里的子层按首次声明顺序排列，父层自身（未分到子层）的
//!   规则排在全部子层之后；顶层之外的「未分层」规则是根，序最高。
//!
//! 规则里保存层 id（[`UNLAYERED`](super::UNLAYERED) 为根），级联前用 [`LayerTree::ranks`]
//! 换成层序：后声明的子层（例如先有 `@layer a {}` 再有 `@layer a.b {}`）也能排到父层之前。

use super::UNLAYERED;

#[derive(Debug, Clone)]
struct Layer {
    name: Option<String>,
    children: Vec<u32>,
}

/// 全部样式表共用的层树。id 为 `nodes` 下标；根（未分层）的 id 为 [`UNLAYERED`]。
#[derive(Debug, Clone, Default)]
pub(super) struct LayerTree {
    nodes: Vec<Layer>,
    root_children: Vec<u32>,
}

impl LayerTree {
    fn children(&self, parent: u32) -> &[u32] {
        if parent == UNLAYERED {
            &self.root_children
        } else {
            &self.nodes[parent as usize].children
        }
    }

    fn push(&mut self, parent: u32, name: Option<String>) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(Layer {
            name,
            children: Vec::new(),
        });
        if parent == UNLAYERED {
            self.root_children.push(id);
        } else {
            self.nodes[parent as usize].children.push(id);
        }
        id
    }

    /// 在 `parent` 下声明（或取已有的）具名层，`name` 可含点号。名字非法时返回 `None`。
    pub(super) fn declare(&mut self, parent: u32, name: &str) -> Option<u32> {
        let mut cur = parent;
        for part in name.trim().split('.') {
            let part = part.trim();
            if !super::query_cond::is_ident(part) {
                return None;
            }
            let existing = self
                .children(cur)
                .iter()
                .copied()
                .find(|&c| self.nodes[c as usize].name.as_deref() == Some(part));
            cur = match existing {
                Some(c) => c,
                None => self.push(cur, Some(part.to_owned())),
            };
        }
        Some(cur)
    }

    /// 新建匿名子层。
    pub(super) fn anonymous(&mut self, parent: u32) -> u32 {
        self.push(parent, None)
    }

    /// 每个层 id 的层序（越大越优先）。根不在表里，调用方按 [`UNLAYERED`] 处理。
    pub(super) fn ranks(&self) -> Vec<u32> {
        // 后序遍历：先排子层，再排父层自身。层树深度受样式表嵌套深度约束。
        fn visit(tree: &LayerTree, id: u32, order: &mut Vec<u32>) {
            for &c in &tree.nodes[id as usize].children {
                visit(tree, c, order);
            }
            order.push(id);
        }
        let mut order: Vec<u32> = Vec::with_capacity(self.nodes.len());
        for &c in &self.root_children {
            visit(self, c, &mut order);
        }
        let mut ranks = vec![0u32; self.nodes.len()];
        for (rank, id) in order.into_iter().enumerate() {
            ranks[id as usize] = rank as u32;
        }
        ranks
    }

    /// 层 id 换层序。
    pub(super) fn rank_of(ranks: &[u32], id: u32) -> u32 {
        if id == UNLAYERED {
            UNLAYERED
        } else {
            ranks.get(id as usize).copied().unwrap_or(UNLAYERED)
        }
    }

    /// 层的完整点号名（调试与测试用；匿名层段写作空串）。
    #[cfg(test)]
    pub(super) fn full_name(&self, id: u32) -> String {
        let mut parts = Vec::new();
        let mut cur = id;
        while cur != UNLAYERED {
            parts.push(self.nodes[cur as usize].name.clone().unwrap_or_default());
            // 层树不存父指针：在各层的子表里找到 `cur` 的父层，找不到即为根下的顶层。
            cur = (0..self.nodes.len() as u32)
                .find(|&p| self.nodes[p as usize].children.contains(&cur))
                .unwrap_or(UNLAYERED);
        }
        parts.reverse();
        parts.join(".")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sublayers_rank_before_their_parent() {
        let mut t = LayerTree::default();
        let a = t.declare(UNLAYERED, "a").unwrap();
        let b = t.declare(UNLAYERED, "b").unwrap();
        // 后声明的 a.x 仍排在 a 之前、b 之前。
        let ax = t.declare(UNLAYERED, "a.x").unwrap();
        let ay = t.declare(a, "y").unwrap();
        let ranks = t.ranks();
        let r = |id| LayerTree::rank_of(&ranks, id);
        assert!(r(ax) < r(ay));
        assert!(r(ay) < r(a));
        assert!(r(a) < r(b));
        assert!(r(b) < r(UNLAYERED));
        assert_eq!(t.full_name(ay), "a.y");
        assert_eq!(t.declare(UNLAYERED, "a.y"), Some(ay));
        assert_eq!(t.declare(UNLAYERED, "a..y"), None);
    }

    #[test]
    fn anonymous_layers_are_distinct() {
        let mut t = LayerTree::default();
        let x = t.anonymous(UNLAYERED);
        let y = t.anonymous(UNLAYERED);
        assert_ne!(x, y);
        let ranks = t.ranks();
        assert!(LayerTree::rank_of(&ranks, x) < LayerTree::rank_of(&ranks, y));
    }
}
