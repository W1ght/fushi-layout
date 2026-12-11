//! 可变 HTML5 DOM Arena（基于 `html5ever`，零 `unsafe`）。
//!
//! 职责：
//! - 完整 WHATWG HTML5 文档与片段（`innerHTML`）解析；
//! - 节点增删改（按 DOM 规范做 pre-insert 校验，拒绝成环）、克隆、属性（保留书写顺序）与内联样式维护；
//! - HTML 序列化（`innerHTML` / `outerHTML` / 整页回写）；
//! - 轻量样式表级联（按 `!important`、来源、特异性、书写顺序排序，供 `window.getComputedStyle`）。
//!
//! 所有树遍历均为显式栈迭代，深度只受节点数上限约束，不会因深嵌套耗尽调用栈。

use std::borrow::Cow;
use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;
use std::fmt;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{
    namespace_url, ns, parse_document, parse_fragment, Attribute, LocalName, ParseOpts, QualName,
};

use crate::selector::{matching_specificity, Specificity};

/// Arena 中的 DOM 节点标识。
pub type NodeId = usize;

/// 元素属性表：按首次出现（书写）顺序保存，名字已小写化。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attributes(Vec<(String, String)>);

impl Attributes {
    /// 按名字（已小写）取值。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// 设置属性：已存在则原位改值，否则追加到末尾（与浏览器 `setAttribute` 一致）。
    pub fn set(&mut self, name: String, value: String) {
        if let Some(slot) = self.0.iter_mut().find(|(k, _)| *k == name) {
            slot.1 = value;
        } else {
            self.0.push((name, value));
        }
    }

    /// 仅在不存在时追加（HTML 解析器对重复属性取首个）。
    pub fn set_if_absent(&mut self, name: String, value: String) {
        if self.get(&name).is_none() {
            self.0.push((name, value));
        }
    }

    /// 删除属性。
    pub fn remove(&mut self, name: &str) {
        self.0.retain(|(k, _)| k != name);
    }

    /// 按书写顺序迭代 `(name, value)`。
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

/// 节点类型（对齐 W3C DOM `nodeType` 数值）。
#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    DocumentFragment,
    Element { tag: String, attrs: Attributes },
    Text(String),
    Comment(String),
}

impl NodeKind {
    pub fn node_type(&self) -> u16 {
        match self {
            NodeKind::Element { .. } => 1,
            NodeKind::Text(_) => 3,
            NodeKind::Comment(_) => 8,
            NodeKind::Document => 9,
            NodeKind::DocumentFragment => 11,
        }
    }
}

/// Arena 中的单个 DOM 节点。
#[derive(Debug, Clone)]
pub struct DomNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
}

/// DOM 变更失败的原因（映射为脚本可见的 `DOMException` 名）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomError {
    /// 插入会成环、父节点类型不允许子节点等（`HierarchyRequestError`）。
    HierarchyRequest(String),
    /// 参考节点 / 被删节点不是该父节点的子节点（`NotFoundError`）。
    NotFound(String),
    /// 节点 ID 不存在（脚本伪造或越界）。
    InvalidNode(NodeId),
    /// 超出会话的 DOM 节点总数上限。
    NodeLimit(usize),
    /// 超出会话的 DOM 嵌套深度上限。
    DepthLimit(usize),
}

impl DomError {
    /// 对应的 `DOMException.name`。
    pub fn dom_exception_name(&self) -> &'static str {
        match self {
            DomError::HierarchyRequest(_) => "HierarchyRequestError",
            DomError::NotFound(_) => "NotFoundError",
            DomError::InvalidNode(_) => "InvalidNodeTypeError",
            DomError::NodeLimit(_) | DomError::DepthLimit(_) => "QuotaExceededError",
        }
    }
}

impl fmt::Display for DomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DomError::HierarchyRequest(msg) | DomError::NotFound(msg) => f.write_str(msg),
            DomError::InvalidNode(id) => write!(f, "节点 {id} 不存在"),
            DomError::NodeLimit(max) => write!(f, "DOM 节点数超出上限 {max}"),
            DomError::DepthLimit(max) => write!(f, "DOM 嵌套深度超出上限 {max}"),
        }
    }
}

/// 一条声明：`(property, value, important)`。
type Declaration = (String, String, bool);

/// 样式表中的一条规则（供 `getComputedStyle` 级联）。
#[derive(Debug, Clone)]
struct CssRule {
    selector: String,
    decls: Vec<Declaration>,
}

/// 可变 HTML5 DOM 树。
#[derive(Debug, Clone)]
pub struct ScriptDom {
    pub nodes: Vec<DomNode>,
    pub document: NodeId,
    max_nodes: usize,
    max_depth: usize,
}

impl ScriptDom {
    /// 解析完整 HTML5 文档（不设节点数 / 深度上限，见 [`ScriptDom::set_limits`]）。
    pub fn parse_document(html: &str) -> Self {
        let sink = ArenaSink::new(NodeKind::Document);
        let parser = parse_document(sink, ParseOpts::default());
        parser.one(html)
    }

    /// 设置脚本变更时的节点总数与嵌套深度上限（解析阶段不受限，脚本增长受限）。
    pub fn set_limits(&mut self, max_nodes: usize, max_depth: usize) {
        self.max_nodes = max_nodes;
        self.max_depth = max_depth;
    }

    /// 校验节点 ID 存在。
    pub fn check_id(&self, id: NodeId) -> Result<NodeId, DomError> {
        if id < self.nodes.len() {
            Ok(id)
        } else {
            Err(DomError::InvalidNode(id))
        }
    }

    /// 解析 HTML5 片段（用于 `element.innerHTML = ...`），返回导入到本 Arena 的顶层节点。
    pub fn parse_fragment_into(
        &mut self,
        context_tag: &str,
        html: &str,
    ) -> Result<Vec<NodeId>, DomError> {
        let sink = ArenaSink::new(NodeKind::DocumentFragment);
        let context_name = QualName::new(None, ns!(html), LocalName::from(context_tag));
        let parser = parse_fragment(sink, ParseOpts::default(), context_name, Vec::new());
        let frag = parser.one(html);

        // html5ever `parse_fragment` 会在根下生成一个隐式 `<html>` 容器，子节点位于其下。
        let top_children = frag.nodes[frag.document].children.clone();
        let source_ids: Vec<NodeId> = if top_children.len() == 1
            && matches!(
                &frag.nodes[top_children[0]].kind,
                NodeKind::Element { tag, .. } if tag == "html"
            ) {
            frag.nodes[top_children[0]].children.clone()
        } else {
            top_children
        };

        // 片段 Arena 内节点数即为导入量的上界，先整体校验，避免半途失败留下孤儿。
        if self.nodes.len().saturating_add(frag.nodes.len()) > self.max_nodes {
            return Err(DomError::NodeLimit(self.max_nodes));
        }
        let mut imported = Vec::with_capacity(source_ids.len());
        for src_id in source_ids {
            imported.push(self.import_subtree(&frag, src_id)?);
        }
        Ok(imported)
    }

    fn import_subtree(&mut self, other: &ScriptDom, src_root: NodeId) -> Result<NodeId, DomError> {
        let new_root = self.alloc(other.nodes[src_root].kind.clone())?;
        let mut stack = vec![(src_root, new_root)];
        while let Some((src, dst)) = stack.pop() {
            for &c in &other.nodes[src].children {
                let new_c = self.alloc(other.nodes[c].kind.clone())?;
                self.nodes[new_c].parent = Some(dst);
                self.nodes[dst].children.push(new_c);
                stack.push((c, new_c));
            }
        }
        Ok(new_root)
    }

    /// 分配新节点（受节点总数上限约束）。
    pub fn alloc(&mut self, kind: NodeKind) -> Result<NodeId, DomError> {
        if self.nodes.len() >= self.max_nodes {
            return Err(DomError::NodeLimit(self.max_nodes));
        }
        let id = self.nodes.len();
        self.nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind,
        });
        Ok(id)
    }

    pub fn node(&self, id: NodeId) -> Option<&DomNode> {
        self.nodes.get(id)
    }

    pub fn create_element(&mut self, tag: &str) -> Result<NodeId, DomError> {
        self.alloc(NodeKind::Element {
            tag: tag.to_ascii_lowercase(),
            attrs: Attributes::default(),
        })
    }

    pub fn create_text(&mut self, data: &str) -> Result<NodeId, DomError> {
        self.alloc(NodeKind::Text(data.to_owned()))
    }

    pub fn create_comment(&mut self, data: &str) -> Result<NodeId, DomError> {
        self.alloc(NodeKind::Comment(data.to_owned()))
    }

    pub fn create_fragment(&mut self) -> Result<NodeId, DomError> {
        self.alloc(NodeKind::DocumentFragment)
    }

    /// 创建独立的子 HTML 文档（支持 `document.implementation.createHTMLDocument("")`，jQuery 必需）。
    pub fn create_sub_document(&mut self) -> Result<NodeId, DomError> {
        let doc = self.alloc(NodeKind::Document)?;
        let html = self.create_element("html")?;
        let head = self.create_element("head")?;
        let body = self.create_element("body")?;
        self.append_child(doc, html)?;
        self.append_child(html, head)?;
        self.append_child(html, body)?;
        Ok(doc)
    }

    fn is_element(&self, id: NodeId) -> bool {
        matches!(
            self.nodes.get(id).map(|n| &n.kind),
            Some(NodeKind::Element { .. })
        )
    }

    fn find_child_element(&self, parent: NodeId, name: &str) -> Option<NodeId> {
        self.nodes
            .get(parent)?
            .children
            .iter()
            .copied()
            .find(|&id| {
                matches!(
                    &self.nodes[id].kind,
                    NodeKind::Element { tag, .. } if tag == name
                )
            })
    }

    pub fn special_node(&self, doc_id: NodeId, name: &str) -> Option<NodeId> {
        let html = self.find_child_element(doc_id, "html")?;
        if name == "html" {
            return Some(html);
        }
        self.find_child_element(html, name)
    }

    pub fn sibling(&self, id: NodeId, delta: i32, elements_only: bool) -> Option<NodeId> {
        let parent = self.nodes.get(id)?.parent?;
        let siblings = &self.nodes[parent].children;
        let pos = siblings.iter().position(|&c| c == id)?;
        let pick = |c: &NodeId| !elements_only || self.is_element(*c);
        if delta < 0 {
            siblings[..pos].iter().rev().copied().find(pick)
        } else {
            siblings[pos + 1..].iter().copied().find(pick)
        }
    }

    /// 按 W3C DOM 规范计算 `a.compareDocumentPosition(b)` 位掩码（供 jQuery Sizzle 排序）。
    pub fn compare_document_position(&self, a: NodeId, b: NodeId) -> u16 {
        if a == b {
            return 0;
        }
        if self.contains(a, b) {
            return 16 | 4; // CONTAINED_BY | FOLLOWING
        }
        if self.contains(b, a) {
            return 8 | 2; // CONTAINS | PRECEDING
        }
        let path_a = self.ancestor_chain(a);
        let path_b = self.ancestor_chain(b);
        if path_a.first() != path_b.first() {
            return 1 | 32 | if a < b { 4 } else { 2 }; // DISCONNECTED
        }
        let mut common = 0usize;
        while common + 1 < path_a.len()
            && common + 1 < path_b.len()
            && path_a[common + 1] == path_b[common + 1]
        {
            common += 1;
        }
        let lca = path_a[common];
        let child_a = path_a[common + 1];
        let child_b = path_b[common + 1];
        let children = &self.nodes[lca].children;
        let pos_a = children.iter().position(|&c| c == child_a).unwrap_or(0);
        let pos_b = children.iter().position(|&c| c == child_b).unwrap_or(0);
        if pos_a < pos_b {
            4 // FOLLOWING
        } else {
            2 // PRECEDING
        }
    }

    fn ancestor_chain(&self, id: NodeId) -> Vec<NodeId> {
        let mut chain = Vec::new();
        let mut cur = Some(id);
        while let Some(nid) = cur {
            chain.push(nid);
            cur = self.nodes.get(nid).and_then(|n| n.parent);
        }
        chain.reverse();
        chain
    }

    pub fn document_element(&self) -> Option<NodeId> {
        self.find_child_element(self.document, "html")
    }

    pub fn head(&self) -> Option<NodeId> {
        self.find_child_element(self.document_element()?, "head")
    }

    pub fn body(&self) -> Option<NodeId> {
        self.find_child_element(self.document_element()?, "body")
    }

    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        let key = name.to_ascii_lowercase();
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { attrs, .. } => attrs.get(&key),
            _ => None,
        }
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let key = name.to_ascii_lowercase();
        if let Some(NodeKind::Element { attrs, .. }) = self.nodes.get_mut(id).map(|n| &mut n.kind) {
            attrs.set(key, value.to_owned());
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        let key = name.to_ascii_lowercase();
        if let Some(NodeKind::Element { attrs, .. }) = self.nodes.get_mut(id).map(|n| &mut n.kind) {
            attrs.remove(&key);
        }
    }

    pub fn has_attr(&self, id: NodeId, name: &str) -> bool {
        self.attr(id, name).is_some()
    }

    /// 按书写顺序返回属性对。
    pub fn attrs_pairs(&self, id: NodeId) -> Vec<(String, String)> {
        match self.nodes.get(id).map(|n| &n.kind) {
            Some(NodeKind::Element { attrs, .. }) => attrs
                .iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn detach(&mut self, child: NodeId) {
        if let Some(old_parent) = self.nodes.get_mut(child).and_then(|n| n.parent.take()) {
            self.nodes[old_parent].children.retain(|&c| c != child);
        }
    }

    /// 在 `parent` 下挂入高度为 `inserted_height()` 的子树后是否超出深度上限。
    /// 未设上限时不做任何遍历；祖先链只走到上限为止。
    fn exceeds_depth_limit(&self, parent: NodeId, inserted_height: impl FnOnce() -> usize) -> bool {
        if self.max_depth == usize::MAX {
            return false;
        }
        let mut depth = 0usize;
        let mut cur = self.nodes.get(parent).and_then(|n| n.parent);
        while let Some(p) = cur {
            depth += 1;
            if depth > self.max_depth {
                return true;
            }
            cur = self.nodes.get(p).and_then(|n| n.parent);
        }
        depth.saturating_add(inserted_height()) > self.max_depth
    }

    /// 子树高度（单节点为 1）。
    fn subtree_height(&self, id: NodeId) -> usize {
        let mut max = 0usize;
        let mut stack = vec![(id, 1usize)];
        while let Some((nid, h)) = stack.pop() {
            max = max.max(h);
            for &c in &self.nodes[nid].children {
                stack.push((c, h + 1));
            }
        }
        max
    }

    /// DOM 规范「ensure pre-insert validity」：拒绝成环、非法父节点、错误的参考节点与超深嵌套。
    fn ensure_pre_insert_validity(
        &self,
        parent: NodeId,
        node: NodeId,
        child: Option<NodeId>,
    ) -> Result<(), DomError> {
        self.check_id(parent)?;
        self.check_id(node)?;
        if let Some(c) = child {
            self.check_id(c)?;
        }
        if !matches!(
            self.nodes[parent].kind,
            NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Element { .. }
        ) {
            return Err(DomError::HierarchyRequest(
                "该类型节点不能拥有子节点".to_owned(),
            ));
        }
        // node 是 parent 的同一或祖先节点时插入会成环。
        if self.contains(node, parent) {
            return Err(DomError::HierarchyRequest(
                "新子节点是父节点的祖先（插入会成环）".to_owned(),
            ));
        }
        if let Some(c) = child {
            if self.nodes[c].parent != Some(parent) {
                return Err(DomError::NotFound(
                    "参考节点不是该父节点的子节点".to_owned(),
                ));
            }
        }
        match self.nodes[node].kind {
            NodeKind::Document => {
                return Err(DomError::HierarchyRequest(
                    "Document 不能作为子节点插入".to_owned(),
                ));
            }
            NodeKind::Text(_) if matches!(self.nodes[parent].kind, NodeKind::Document) => {
                return Err(DomError::HierarchyRequest(
                    "Document 不能直接包含文本节点".to_owned(),
                ));
            }
            _ => {}
        }
        let is_fragment = matches!(self.nodes[node].kind, NodeKind::DocumentFragment);
        if self.exceeds_depth_limit(parent, || {
            let h = self.subtree_height(node);
            if is_fragment {
                h.saturating_sub(1)
            } else {
                h
            }
        }) {
            return Err(DomError::DepthLimit(self.max_depth));
        }
        Ok(())
    }

    /// 无校验地把 `node`（非片段）插到 `parent` 的 `before` 之前（`None` 为末尾）。
    fn insert_raw(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) {
        self.detach(node);
        let pos = before
            .and_then(|r| self.nodes[parent].children.iter().position(|&c| c == r))
            .unwrap_or(self.nodes[parent].children.len());
        self.nodes[node].parent = Some(parent);
        self.nodes[parent].children.insert(pos, node);
    }

    /// 插入并返回实际挂到树上的节点（片段展开为其子节点）。
    fn insert_checked(
        &mut self,
        parent: NodeId,
        node: NodeId,
        child: Option<NodeId>,
    ) -> Result<Vec<NodeId>, DomError> {
        self.ensure_pre_insert_validity(parent, node, child)?;
        let mut reference = child;
        if reference == Some(node) {
            reference = self.sibling(node, 1, false);
        }
        if matches!(self.nodes[node].kind, NodeKind::DocumentFragment) {
            let moved = std::mem::take(&mut self.nodes[node].children);
            for &c in &moved {
                self.nodes[c].parent = None;
                self.insert_raw(parent, c, reference);
            }
            return Ok(moved);
        }
        self.insert_raw(parent, node, reference);
        Ok(vec![node])
    }

    /// `parent.appendChild(child)`，返回实际插入的节点列表。
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<Vec<NodeId>, DomError> {
        self.insert_checked(parent, child, None)
    }

    /// `parent.insertBefore(new_child, ref_child)`，返回实际插入的节点列表。
    pub fn insert_before(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        ref_child: Option<NodeId>,
    ) -> Result<Vec<NodeId>, DomError> {
        self.insert_checked(parent, new_child, ref_child)
    }

    /// `parent.removeChild(child)`。
    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> Result<NodeId, DomError> {
        self.check_id(parent)?;
        self.check_id(child)?;
        if self.nodes[child].parent != Some(parent) {
            return Err(DomError::NotFound(
                "要删除的节点不是该父节点的子节点".to_owned(),
            ));
        }
        self.detach(child);
        Ok(child)
    }

    /// `parent.replaceChild(new_child, old_child)`，返回实际插入的节点列表。
    pub fn replace_child(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        old_child: NodeId,
    ) -> Result<Vec<NodeId>, DomError> {
        self.check_id(old_child)?;
        if self.nodes[old_child].parent != Some(parent) {
            return Err(DomError::NotFound(
                "被替换节点不是该父节点的子节点".to_owned(),
            ));
        }
        // 校验时把 old_child 当作参考节点（它确实是 parent 的子节点）。
        self.ensure_pre_insert_validity(parent, new_child, Some(old_child))?;
        if new_child == old_child {
            return Ok(Vec::new());
        }
        let mut reference = self.sibling(old_child, 1, false);
        if reference == Some(new_child) {
            reference = self.sibling(new_child, 1, false);
        }
        self.detach(old_child);
        self.insert_checked(parent, new_child, reference)
    }

    /// 克隆节点（`deep` 时克隆整棵子树），迭代实现。
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> Result<NodeId, DomError> {
        self.check_id(id)?;
        let root = self.alloc(self.nodes[id].kind.clone())?;
        if deep {
            let mut stack = vec![(id, root)];
            while let Some((src, dst)) = stack.pop() {
                let children = self.nodes[src].children.clone();
                for c in children {
                    let cc = self.alloc(self.nodes[c].kind.clone())?;
                    self.nodes[cc].parent = Some(dst);
                    self.nodes[dst].children.push(cc);
                    stack.push((c, cc));
                }
            }
        }
        Ok(root)
    }

    pub fn text_content(&self, id: NodeId) -> String {
        match self.nodes.get(id).map(|n| &n.kind) {
            Some(NodeKind::Text(s) | NodeKind::Comment(s)) => s.clone(),
            Some(NodeKind::Element { .. } | NodeKind::DocumentFragment) => {
                let mut out = String::new();
                self.walk_descendants(id, false, &mut |nid| {
                    if let NodeKind::Text(s) = &self.nodes[nid].kind {
                        out.push_str(s);
                    }
                });
                out
            }
            Some(NodeKind::Document) | None => String::new(),
        }
    }

    pub fn set_text_content(&mut self, id: NodeId, value: &str) -> Result<(), DomError> {
        self.check_id(id)?;
        match &mut self.nodes[id].kind {
            NodeKind::Text(s) | NodeKind::Comment(s) => {
                *s = value.to_owned();
            }
            NodeKind::Element { .. } | NodeKind::DocumentFragment => {
                let tid = if value.is_empty() {
                    None
                } else {
                    Some(self.create_text(value)?)
                };
                let old = std::mem::take(&mut self.nodes[id].children);
                for c in old {
                    self.nodes[c].parent = None;
                }
                if let Some(tid) = tid {
                    self.insert_raw(id, tid, None);
                }
            }
            NodeKind::Document => {}
        }
        Ok(())
    }

    /// `element.innerHTML = html`，返回新插入的顶层节点。
    pub fn set_inner_html(&mut self, id: NodeId, html: &str) -> Result<Vec<NodeId>, DomError> {
        self.check_id(id)?;
        if !matches!(
            self.nodes[id].kind,
            NodeKind::Element { .. } | NodeKind::DocumentFragment
        ) {
            return Err(DomError::HierarchyRequest(
                "该类型节点不支持 innerHTML".to_owned(),
            ));
        }
        let context_tag = self.tag_name(id).unwrap_or("div").to_owned();
        let parsed = self.parse_fragment_into(&context_tag, html)?;
        if self.exceeds_depth_limit(id, || {
            parsed
                .iter()
                .map(|&c| self.subtree_height(c))
                .max()
                .unwrap_or(0)
        }) {
            return Err(DomError::DepthLimit(self.max_depth));
        }
        let old = std::mem::take(&mut self.nodes[id].children);
        for c in old {
            self.nodes[c].parent = None;
        }
        for &c in &parsed {
            self.insert_raw(id, c, None);
        }
        Ok(parsed)
    }

    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        if let Some(node) = self.nodes.get(id) {
            for &c in &node.children {
                self.serialize_node(c, &mut out);
            }
        }
        out
    }

    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize_node(id, &mut out);
        out
    }

    /// 序列化完整文档 HTML（带 `<!DOCTYPE html>`）。
    pub fn serialize_document(&self) -> String {
        let mut out = String::from("<!DOCTYPE html>");
        for &c in &self.nodes[self.document].children {
            self.serialize_node(c, &mut out);
        }
        out
    }

    /// 显式栈序列化（不递归），深嵌套文档不会耗尽调用栈。
    fn serialize_node(&self, root: NodeId, out: &mut String) {
        enum Step {
            Open(NodeId),
            Close(NodeId),
        }
        let mut stack = vec![Step::Open(root)];
        while let Some(step) = stack.pop() {
            let id = match step {
                Step::Close(id) => {
                    if let Some(tag) = self.tag_name(id) {
                        out.push_str("</");
                        out.push_str(tag);
                        out.push('>');
                    }
                    continue;
                }
                Step::Open(id) => id,
            };
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            match &node.kind {
                NodeKind::Document | NodeKind::DocumentFragment => {
                    stack.extend(node.children.iter().rev().map(|&c| Step::Open(c)));
                }
                NodeKind::Text(s) => {
                    let raw_parent = node
                        .parent
                        .and_then(|p| self.tag_name(p))
                        .is_some_and(is_raw_text_element);
                    if raw_parent {
                        out.push_str(s);
                    } else {
                        escape_html_text(s, out);
                    }
                }
                NodeKind::Comment(s) => {
                    out.push_str("<!--");
                    out.push_str(s);
                    out.push_str("-->");
                }
                NodeKind::Element { tag, attrs } => {
                    out.push('<');
                    out.push_str(tag);
                    for (k, v) in attrs.iter() {
                        out.push(' ');
                        out.push_str(k);
                        out.push_str("=\"");
                        escape_html_attr(v, out);
                        out.push('"');
                    }
                    out.push('>');
                    if !is_void_element(tag) {
                        stack.push(Step::Close(id));
                        stack.extend(node.children.iter().rev().map(|&c| Step::Open(c)));
                    }
                }
            }
        }
    }

    pub fn element_children(&self, id: NodeId) -> Vec<NodeId> {
        self.nodes
            .get(id)
            .map(|n| {
                n.children
                    .iter()
                    .copied()
                    .filter(|&c| self.is_element(c))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `ancestor` 是否为 `target` 的同一或祖先节点（父链无环由插入校验保证）。
    pub fn contains(&self, ancestor: NodeId, target: NodeId) -> bool {
        let mut cur = Some(target);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            cur = self.nodes.get(id).and_then(|n| n.parent);
        }
        false
    }

    pub fn is_connected(&self, id: NodeId) -> bool {
        self.contains(self.document, id)
    }

    pub fn get_element_by_id(&self, root: NodeId, target_id: &str) -> Option<NodeId> {
        if target_id.is_empty() {
            return None;
        }
        let mut found = None;
        self.walk_descendant_elements(root, false, &mut |nid| {
            if found.is_none() && self.attr(nid, "id") == Some(target_id) {
                found = Some(nid);
            }
        });
        found
    }

    pub fn get_elements_by_tag_name(&self, root: NodeId, tag: &str) -> Vec<NodeId> {
        let want_all = tag == "*";
        let lower = tag.to_ascii_lowercase();
        let mut out = Vec::new();
        self.walk_descendant_elements(root, false, &mut |nid| {
            if want_all || self.tag_name(nid) == Some(lower.as_str()) {
                out.push(nid);
            }
        });
        out
    }

    pub fn get_elements_by_class_name(&self, root: NodeId, class_list: &str) -> Vec<NodeId> {
        let required: Vec<&str> = class_list.split_ascii_whitespace().collect();
        if required.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.walk_descendant_elements(root, false, &mut |nid| {
            let classes = self.attr(nid, "class").unwrap_or("");
            let matched = required
                .iter()
                .all(|req| classes.split_ascii_whitespace().any(|c| c == *req));
            if matched {
                out.push(nid);
            }
        });
        out
    }

    pub fn query_selector(&self, root: NodeId, selector: &str) -> Result<Option<NodeId>, String> {
        let all = self.query_selector_all(root, selector)?;
        Ok(all.into_iter().next())
    }

    pub fn query_selector_all(&self, root: NodeId, selector: &str) -> Result<Vec<NodeId>, String> {
        let compiled = crate::selector::SelectorList::parse(selector)?;
        let mut out = Vec::new();
        self.walk_descendant_elements(root, false, &mut |nid| {
            if compiled.matches(self, nid) {
                out.push(nid);
            }
        });
        Ok(out)
    }

    /// 先序遍历 `id` 的后代（`include_self` 时含自身），显式栈实现。
    pub fn walk_descendants(&self, id: NodeId, include_self: bool, f: &mut impl FnMut(NodeId)) {
        let Some(node) = self.nodes.get(id) else {
            return;
        };
        let mut stack: Vec<NodeId> = Vec::new();
        if include_self {
            stack.push(id);
        } else {
            stack.extend(node.children.iter().rev());
        }
        while let Some(nid) = stack.pop() {
            f(nid);
            stack.extend(self.nodes[nid].children.iter().rev());
        }
    }

    /// 先序遍历 `id` 的后代元素（`include_self` 时含自身）。
    pub fn walk_descendant_elements(
        &self,
        id: NodeId,
        include_self: bool,
        f: &mut impl FnMut(NodeId),
    ) {
        self.walk_descendants(id, include_self, &mut |nid| {
            if self.is_element(nid) {
                f(nid);
            }
        });
    }

    /// 收集 `root`（含自身）子树中按树序出现的 `<script>` 元素 ID。
    pub fn script_elements_in(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.walk_descendant_elements(root, true, &mut |nid| {
            if self.tag_name(nid) == Some("script") {
                out.push(nid);
            }
        });
        out
    }

    /// 计算节点在 UA 默认值 + 文档 `<style>` + 行内 `style` 下的基础计算样式（供 `getComputedStyle`）。
    ///
    /// 级联顺序：普通声明 < 行内普通声明 < `!important` 样式表声明 < 行内 `!important`；
    /// 同层按选择器特异性、再按书写顺序。
    pub fn computed_style_map(&self, id: NodeId) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        let tag = self.tag_name(id).unwrap_or("");
        map.insert("display".to_owned(), ua_default_display(tag).to_owned());
        map.insert("visibility".to_owned(), "visible".to_owned());
        map.insert("position".to_owned(), "static".to_owned());
        map.insert("opacity".to_owned(), "1".to_owned());

        // (层, 特异性, 顺序, 属性, 值)；层：0 样式表普通、1 行内普通、2 样式表 important、3 行内 important。
        let mut cascade: Vec<(u8, Specificity, usize, String, String)> = Vec::new();
        let mut order = 0usize;
        for rule in self.collect_inline_css_rules() {
            // 无效选择器的规则整条丢弃（与浏览器一致）。
            let Ok(Some(spec)) = matching_specificity(self, id, &rule.selector) else {
                continue;
            };
            for (k, v, important) in rule.decls {
                cascade.push((if important { 2 } else { 0 }, spec, order, k, v));
                order += 1;
            }
        }
        if let Some(inline) = self.attr(id, "style") {
            for (k, v, important) in parse_declarations(inline) {
                cascade.push((if important { 3 } else { 1 }, Specificity::MAX, order, k, v));
                order += 1;
            }
        }
        cascade.sort_by_key(|a| (a.0, a.1, a.2));
        for (_, _, _, k, v) in cascade {
            map.insert(k, v);
        }
        map
    }

    fn collect_inline_css_rules(&self) -> Vec<CssRule> {
        let mut rules = Vec::new();
        self.walk_descendant_elements(self.document, false, &mut |nid| {
            if self.tag_name(nid) == Some("style") {
                let css = self.text_content(nid);
                parse_simple_stylesheet(&css, &mut rules);
            }
        });
        rules
    }
}

/// 解析声明块为有序 `(property, value, important)` 列表（同名后者覆盖前者）。
fn parse_declarations(raw: &str) -> Vec<Declaration> {
    let mut out: Vec<Declaration> = Vec::new();
    for part in raw.split(';') {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let mut val = v.trim();
        let mut important = false;
        if val.len() >= 10 && val[val.len() - 10..].eq_ignore_ascii_case("!important") {
            val = val[..val.len() - 10].trim_end();
            important = true;
        }
        if key.is_empty() || val.is_empty() {
            continue;
        }
        if let Some(existing) = out.iter_mut().find(|(ek, _, _)| *ek == key) {
            // 同一声明块内：important 不被后来的普通声明覆盖。
            if important || !existing.2 {
                existing.1 = val.to_owned();
                existing.2 = important;
            }
        } else {
            out.push((key, val.to_owned(), important));
        }
    }
    out
}

/// 解析内联 `style="..."` 为有序 `(property, value)` 列表（丢弃 `!important` 标记）。
pub fn parse_inline_style(raw: &str) -> Vec<(String, String)> {
    parse_declarations(raw)
        .into_iter()
        .map(|(k, v, _)| (k, v))
        .collect()
}

fn parse_simple_stylesheet(css: &str, out: &mut Vec<CssRule>) {
    let cleaned = strip_css_comments(css);
    let mut i = 0;
    while i < cleaned.len() {
        let Some(open_rel) = cleaned[i..].find('{') else {
            break;
        };
        let header = cleaned[i..i + open_rel].trim();
        let body_start = i + open_rel + 1;
        let Some(body_len) = find_closing_brace(&cleaned[body_start..]) else {
            break;
        };
        let body = cleaned[body_start..body_start + body_len].trim();
        i = body_start + body_len + 1;

        if header.is_empty() || header.starts_with('@') {
            continue;
        }
        let decls = parse_declarations(body);
        if !decls.is_empty() {
            out.push(CssRule {
                selector: header.to_owned(),
                decls,
            });
        }
    }
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("*/") {
            rest = &after[end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn find_closing_brace(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                if depth == 0 {
                    return Some(idx);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn ua_default_display(tag: &str) -> &'static str {
    match tag {
        "head" | "title" | "meta" | "link" | "style" | "script" | "template" | "noscript"
        | "rp" => "none",
        "html" | "body" | "div" | "p" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        | "section" | "article" | "main" | "header" | "footer" | "blockquote" | "pre" | "form"
        | "dl" | "dt" | "dd" | "hr" => "block",
        "li" => "list-item",
        "table" => "table",
        "tr" => "table-row",
        "td" | "th" => "table-cell",
        "tbody" => "table-row-group",
        "thead" => "table-header-group",
        "ruby" => "ruby",
        "rt" => "ruby-text",
        _ => "inline",
    }
}

fn is_raw_text_element(tag: &str) -> bool {
    matches!(tag, "script" | "style")
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn escape_html_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn escape_html_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

struct ArenaSink {
    nodes: RefCell<Vec<DomNode>>,
    qual_names: RefCell<Vec<Option<QualName>>>,
}

impl ArenaSink {
    fn new(root_kind: NodeKind) -> Self {
        let root = DomNode {
            id: 0,
            parent: None,
            children: Vec::new(),
            kind: root_kind,
        };
        Self {
            nodes: RefCell::new(vec![root]),
            qual_names: RefCell::new(vec![None]),
        }
    }

    fn alloc(&self, kind: NodeKind, qname: Option<QualName>) -> NodeId {
        let mut nodes = self.nodes.borrow_mut();
        let id = nodes.len();
        nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind,
        });
        self.qual_names.borrow_mut().push(qname);
        id
    }

    fn detach(&self, child: NodeId) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(old_parent) = nodes[child].parent.take() {
            nodes[old_parent].children.retain(|&c| c != child);
        }
    }
}

impl TreeSink for ArenaSink {
    type Handle = NodeId;
    type Output = ScriptDom;
    type ElemName<'a>
        = Ref<'a, QualName>
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        ScriptDom {
            nodes: self.nodes.into_inner(),
            document: 0,
            max_nodes: usize::MAX,
            max_depth: usize::MAX,
        }
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        let idx = *target;
        Ref::map(self.qual_names.borrow(), |names| {
            names[idx].as_ref().expect("elem_name 仅对元素节点调用")
        })
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> Self::Handle {
        let tag = name.local.as_ref().to_ascii_lowercase();
        let mut list = Attributes::default();
        for a in attrs {
            list.set_if_absent(
                a.name.local.as_ref().to_ascii_lowercase(),
                a.value.to_string(),
            );
        }
        self.alloc(NodeKind::Element { tag, attrs: list }, Some(name))
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment(text.to_string()), None)
    }

    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment(data.to_string()), None)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendNode(id) => {
                self.detach(id);
                let mut nodes = self.nodes.borrow_mut();
                nodes[id].parent = Some(*parent);
                nodes[*parent].children.push(id);
            }
            NodeOrText::AppendText(text) => {
                {
                    let mut nodes = self.nodes.borrow_mut();
                    if let Some(&last_id) = nodes[*parent].children.last() {
                        if let NodeKind::Text(ref mut existing) = nodes[last_id].kind {
                            existing.push_str(&text);
                            return;
                        }
                    }
                }
                let id = self.alloc(NodeKind::Text(text.to_string()), None);
                let mut nodes = self.nodes.borrow_mut();
                nodes[id].parent = Some(*parent);
                nodes[*parent].children.push(id);
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self.nodes.borrow()[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        *target
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        let parent = self.nodes.borrow()[*sibling]
            .parent
            .expect("append_before_sibling 要求 sibling 有父节点");
        match new_node {
            NodeOrText::AppendNode(id) => {
                self.detach(id);
                let mut nodes = self.nodes.borrow_mut();
                let pos = nodes[parent]
                    .children
                    .iter()
                    .position(|&c| c == *sibling)
                    .unwrap_or(nodes[parent].children.len());
                nodes[id].parent = Some(parent);
                nodes[parent].children.insert(pos, id);
            }
            NodeOrText::AppendText(text) => {
                {
                    let mut nodes = self.nodes.borrow_mut();
                    let pos = nodes[parent]
                        .children
                        .iter()
                        .position(|&c| c == *sibling)
                        .unwrap_or(nodes[parent].children.len());
                    if pos > 0 {
                        let prev_id = nodes[parent].children[pos - 1];
                        if let NodeKind::Text(ref mut existing) = nodes[prev_id].kind {
                            existing.push_str(&text);
                            return;
                        }
                    }
                }
                let id = self.alloc(NodeKind::Text(text.to_string()), None);
                let mut nodes = self.nodes.borrow_mut();
                let pos = nodes[parent]
                    .children
                    .iter()
                    .position(|&c| c == *sibling)
                    .unwrap_or(nodes[parent].children.len());
                nodes[id].parent = Some(parent);
                nodes[parent].children.insert(pos, id);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut nodes = self.nodes.borrow_mut();
        if let NodeKind::Element {
            attrs: ref mut list,
            ..
        } = nodes[*target].kind
        {
            for a in attrs {
                list.set_if_absent(
                    a.name.local.as_ref().to_ascii_lowercase(),
                    a.value.to_string(),
                );
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.detach(*target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let children = {
            let mut nodes = self.nodes.borrow_mut();
            std::mem::take(&mut nodes[*node].children)
        };
        let mut nodes = self.nodes.borrow_mut();
        for c in children {
            nodes[c].parent = Some(*new_parent);
            nodes[*new_parent].children.push(c);
        }
    }
}
