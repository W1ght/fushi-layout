//! 匿名表格对象（CSS 2.2 §17.2.1，Blink `LayoutTable` 系列的 `AddChild` 修补）。
//!
//! 与生成内容一样，修补只作用于排版树：新盒追加在 DOM 数组末尾，源 DOM 的节点编号不变，
//! FragmentTree 仍按源 DOM 导出，所以匿名盒不出现在 `fl-tree/2` 里。
//!
//! 规则按规范的三步执行：
//! 1. 表格、行组、行里可折叠的纯空白文字不生成盒（排版时 `table_children` 只看元素，自然略过）。
//! 2. 补齐缺失的子盒：表格的非法子盒由匿名行包裹，行组的非行子盒由匿名行包裹，
//!    行的非单元格子盒由匿名单元格包裹。
//! 3. 补齐缺失的父盒：放错位置的连续表格内部盒由匿名表格包裹（父盒为行内盒时是
//!    `inline-table`），其中连续的单元格再由匿名行包裹。

use crate::dom::{DomNode, DomTree, NodeId, NodeKind};
use crate::style::{anonymous_table_box, ComputedStyle, Display, TableRole as Role};
use std::collections::BTreeMap;

type Styles = BTreeMap<NodeId, ComputedStyle>;

/// 匿名盒的标签。以 `::` 开头，与生成内容一样不会被选择器或导出匹配到。
const ANONYMOUS_TAG: &str = "::table-anonymous";

fn is_collapsible_space(text: &str) -> bool {
    text.chars()
        .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}'))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// 不生成盒的节点：空白文字、注释、`display: none`。
    Ignorable,
    /// 其他文字或非表格元素。
    Content,
    /// 具有某种表格角色的元素。
    Table(Role),
}

fn kind(tree: &DomTree, styles: &Styles, id: NodeId) -> Kind {
    match &tree.node(id).kind {
        NodeKind::Text(t) if is_collapsible_space(t) => Kind::Ignorable,
        NodeKind::Text(_) => Kind::Content,
        NodeKind::Element { .. } => match styles.get(&id) {
            None => Kind::Ignorable,
            Some(s) if s.display == Display::None => Kind::Ignorable,
            // 脱离文档流的盒不参与表格结构（CSS 2.2 §17.2.1 只处理流内盒）。
            Some(s) if s.position.out_of_flow() => Kind::Content,
            Some(s) if s.table.role == Role::Other => Kind::Content,
            Some(s) if s.table.role == Role::Table => Kind::Content,
            Some(s) => Kind::Table(s.table.role),
        },
        _ => Kind::Ignorable,
    }
}

struct Fixer<'a> {
    tree: DomTree,
    styles: Styles,
    source: &'a Styles,
    changed: bool,
}

impl Fixer<'_> {
    fn role(&self, id: NodeId) -> Role {
        self.styles.get(&id).map_or(Role::Other, |s| s.table.role)
    }

    /// 把 `parent.children[start..end]` 换成一个匿名盒，返回新盒编号。
    fn wrap(
        &mut self,
        parent: NodeId,
        start: usize,
        end: usize,
        role: Role,
        inline: bool,
    ) -> NodeId {
        let id = self.tree.nodes.len();
        let members: Vec<NodeId> = self.tree.nodes[parent].children[start..end].to_vec();
        for &m in &members {
            self.tree.nodes[m].parent = Some(id);
        }
        self.tree.nodes.push(DomNode {
            id,
            parent: Some(parent),
            children: members,
            kind: NodeKind::Element {
                tag: ANONYMOUS_TAG.into(),
                attrs: BTreeMap::new(),
            },
        });
        self.tree.nodes[parent]
            .children
            .splice(start..end, std::iter::once(id));
        // 被修补的父节点都是已计算样式的元素（根元素同样有样式）。
        if let Some(parent_style) = self
            .styles
            .get(&parent)
            .or_else(|| self.source.get(&parent))
            .cloned()
        {
            self.styles
                .insert(id, anonymous_table_box(&parent_style, role, inline));
        }
        self.changed = true;
        id
    }

    /// 在 `parent` 的子节点里找出满足 `member` 的最长连续段（段内允许夹空白），逐段包裹。
    /// 段首尾的可忽略节点留在段外。
    fn wrap_runs(
        &mut self,
        parent: NodeId,
        member: impl Fn(Kind) -> bool,
        role: Role,
        inline: bool,
    ) -> Vec<NodeId> {
        let mut wrappers = Vec::new();
        let mut i = 0;
        loop {
            let children = self.tree.nodes[parent].children.clone();
            let kinds: Vec<Kind> = children
                .iter()
                .map(|&c| kind(&self.tree, &self.styles, c))
                .collect();
            let Some(start) = (i..children.len()).find(|&j| member(kinds[j])) else {
                break;
            };
            let mut end = start + 1;
            let mut last = start;
            while end < children.len() && (member(kinds[end]) || kinds[end] == Kind::Ignorable) {
                if member(kinds[end]) {
                    last = end;
                }
                end += 1;
            }
            let id = self.wrap(parent, start, last + 1, role, inline);
            wrappers.push(id);
            i = start + 1;
        }
        wrappers
    }

    fn fix(&mut self, id: NodeId) {
        if !matches!(self.tree.node(id).kind, NodeKind::Element { .. }) {
            return;
        }
        let role = self.role(id);
        match role {
            Role::Table => {
                // 不是合法表格子盒的内容由匿名行包裹（单元格随后在行内保持原样）。
                self.wrap_runs(
                    id,
                    |k| match k {
                        Kind::Content => true,
                        Kind::Table(r) => !r.proper_table_child(),
                        Kind::Ignorable => false,
                    },
                    Role::Row,
                    false,
                );
            }
            r if r.row_group() => {
                self.wrap_runs(
                    id,
                    |k| match k {
                        Kind::Content => true,
                        Kind::Table(r) => r != Role::Row,
                        Kind::Ignorable => false,
                    },
                    Role::Row,
                    false,
                );
            }
            Role::Row => {
                self.wrap_runs(
                    id,
                    |k| match k {
                        Kind::Content => true,
                        Kind::Table(r) => r != Role::Cell,
                        Kind::Ignorable => false,
                    },
                    Role::Cell,
                    false,
                );
            }
            // 列与列组的子节点不生成盒。
            Role::Column | Role::ColumnGroup => return,
            _ => {
                let inline = self
                    .styles
                    .get(&id)
                    .is_some_and(|s| s.display == Display::Inline);
                let tables =
                    self.wrap_runs(id, |k| matches!(k, Kind::Table(_)), Role::Table, inline);
                for table in tables {
                    // 匿名表格里的连续单元格先合成匿名行。
                    self.wrap_runs(table, |k| k == Kind::Table(Role::Cell), Role::Row, false);
                }
            }
        }
        let children = self.tree.nodes[id].children.clone();
        for child in children {
            self.fix(child);
        }
    }
}

/// 为排版树补齐匿名表格对象。不需要修补时返回 None，调用方继续使用原树。
pub(crate) fn expand(dom: &DomTree, styles: &Styles) -> Option<(DomTree, Styles)> {
    if !styles
        .values()
        .any(|s| s.table.role != Role::Other && s.display != Display::None)
    {
        return None;
    }
    let root = dom.document_element()?;
    let mut fixer = Fixer {
        tree: dom.clone(),
        styles: styles.clone(),
        source: styles,
        changed: false,
    };
    fixer.fix(root);
    fixer.changed.then_some((fixer.tree, fixer.styles))
}
