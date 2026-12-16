//! WHATWG HTML5 解析与紧凑 Arena DOM 树。
//!
//! 直接使用 `html5ever` 解析 HTML，保证隐式 `<html>`/`<head>`/`<body>` 补全、自闭合标签、
//! 字符实体（如 `&shy;`）及子节点顺序与 Chromium DOM 完全一致，从而天然对齐 `fl-tree/2` 的
//! 元素 `path` 与文本 `node_index`。

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::collections::BTreeMap;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{parse_document, Attribute, ParseOpts, QualName};

/// DOM 节点在 Arena 中的索引。
pub type NodeId = usize;

/// DOM 节点类型。
#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    Element {
        tag: String,
        attrs: BTreeMap<String, String>,
    },
    Text(String),
    Comment,
}

/// 文档内的一个样式来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StyleSource {
    /// `<link rel="stylesheet" href>`
    Link(String),
    /// `<style>` 的文本内容
    Inline(String),
}

/// Arena 中的单个 DOM 节点。
#[derive(Debug, Clone)]
pub struct DomNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
}

/// 完整的 HTML5 DOM 树。
#[derive(Debug, Clone)]
pub struct DomTree {
    pub nodes: Vec<DomNode>,
    pub document: NodeId,
}

/// 保存解析器判定的文档模式；既有 DomTree 字面构造和节点编号保持不变。
#[derive(Debug, Clone)]
pub struct ParsedDocument {
    pub dom: DomTree,
    pub(crate) mode: QuirksMode,
    /// 文档是否启用脚本（HTML「scripting flag」）。禁用时（不带 `allow-scripts` 的沙箱子框架）
    /// `<noscript>` 的内容按标记解析，`<noscript>` 照常生成盒（Blink `HTMLNoScriptElement::LayoutObjectIsNeeded`）；
    /// 启用时它的内容是原始文本、不生成盒。
    pub(crate) scripting: bool,
}

impl ParsedDocument {
    /// 宿主视口沿用脚本快照的滚动入口，排版时由 CSSOM View 范围夹取。
    pub fn set_viewport_scroll(&mut self, offset: [f64; 2]) -> Result<(), String> {
        if !offset.iter().all(|v| v.is_finite()) {
            return Err("滚动坐标必须有限".into());
        }
        let root = self.dom.document_element().ok_or("缺少文档根")?;
        let NodeKind::Element { attrs, .. } = &mut self.dom.nodes[root].kind else {
            return Err("缺少文档根".into());
        };
        let name = fl_script::reserved_name(fl_script::VIEWPORT_SCROLL_ATTR);
        attrs.insert(name.to_owned(), format!("{} {}", offset[0], offset[1]));
        Ok(())
    }
}

impl From<DomTree> for ParsedDocument {
    fn from(dom: DomTree) -> Self {
        Self {
            dom,
            mode: QuirksMode::NoQuirks,
            scripting: true,
        }
    }
}

impl DomTree {
    /// 只需要 DOM 结构时使用。排版请保留 parse_document 返回的模式。
    pub fn parse(html: &str) -> DomTree {
        Self::parse_document(html).dom
    }

    /// 使用 HTML5 树构建器判定的模式，避免从 doctype 字符串再次猜测。
    pub fn parse_document(html: &str) -> ParsedDocument {
        Self::parse_document_scripting(html, true)
    }

    /// 同 [`Self::parse_document`]，`scripting` 为假时按「脚本禁用」解析（`<noscript>` 的内容是标记）。
    pub fn parse_document_scripting(html: &str, scripting: bool) -> ParsedDocument {
        let sink = ArenaSink::new();
        let opts = ParseOpts {
            tree_builder: TreeBuilderOpts {
                scripting_enabled: scripting,
                ..TreeBuilderOpts::default()
            },
            ..ParseOpts::default()
        };
        let mut parsed = parse_document(sink, opts).one(html);
        parsed.scripting = scripting;
        crate::style::animation::detach_marker(&mut parsed.dom);
        let name = fl_script::reserved_name(fl_script::TEXT_RUNS_ATTR);
        if html.contains(name) {
            for id in 0..parsed.dom.nodes.len() {
                if let NodeKind::Element { attrs, .. } = &mut parsed.dom.nodes[id].kind {
                    if let Some(record) = attrs.remove(name) {
                        parsed.dom.restore_text_runs(id, &record);
                    }
                }
            }
        }
        parsed
    }

    /// 只接收同进程脚本快照的边界信息。先验证整份子节点记录，HTML 纠错、换行
    /// 规范化或不合法的 UTF-8 边界导致无法对应时保留原解析结果，不部分恢复。
    fn restore_text_runs(&mut self, parent: NodeId, record: &str) -> Option<()> {
        let mut children = self.nodes[parent].children.iter().copied().peekable();
        let mut plan = Vec::new();
        for (i, group) in record.split(';').enumerate() {
            if i > 0 {
                let id = children.next()?;
                if matches!(self.nodes[id].kind, NodeKind::Text(_)) {
                    return None;
                }
                plan.push((Some(id), None));
            }
            if group.is_empty() {
                continue;
            }
            let mut original = None;
            let mut text = "";
            if let Some(&id) = children.peek() {
                if let NodeKind::Text(s) = &self.nodes[id].kind {
                    original = children.next();
                    text = s;
                }
            }
            for len in group.split(',') {
                let len = len.parse::<usize>().ok()?;
                let part = text.get(..len)?;
                text = text.get(len..)?;
                plan.push((original.take(), Some(part.to_owned())));
            }
            if !text.is_empty() {
                return None;
            }
        }
        if children.next().is_some() {
            return None;
        }
        let mut restored = Vec::with_capacity(plan.len());
        for (existing, part) in plan {
            let id = match (existing, part) {
                (Some(id), text) => {
                    if let Some(s) = text {
                        self.nodes[id].kind = NodeKind::Text(s);
                    }
                    id
                }
                (None, Some(s)) => {
                    let id = self.nodes.len();
                    self.nodes.push(DomNode {
                        id,
                        parent: Some(parent),
                        children: Vec::new(),
                        kind: NodeKind::Text(s),
                    });
                    id
                }
                (None, None) => unreachable!("只有文本片段会新增节点"),
            };
            restored.push(id);
        }
        self.nodes[parent].children = restored;
        Some(())
    }

    pub fn node(&self, id: NodeId) -> &DomNode {
        &self.nodes[id]
    }

    /// 查找文档根 `<html>` 元素。
    pub fn document_element(&self) -> Option<NodeId> {
        self.nodes[self.document]
            .children
            .iter()
            .copied()
            .find(|&id| {
                matches!(
                    &self.nodes[id].kind,
                    NodeKind::Element { tag, .. } if tag == "html"
                )
            })
    }

    /// 按文档顺序收集样式来源（`<link rel="stylesheet">` 与 `<style>` 交错时保持原顺序，
    /// 这是 CSS 层叠「出现顺序」的依据）。
    pub fn stylesheet_sources(&self) -> Vec<StyleSource> {
        self.stylesheet_owners()
            .into_iter()
            .map(|(_, source)| source)
            .collect()
    }

    /// 同 [`Self::stylesheet_sources`]，并给出所属元素（`<link>` / `<style>`）：读 `media`
    /// 属性、求无前导 `@scope` 的作用域根用。
    pub fn stylesheet_owners(&self) -> Vec<(NodeId, StyleSource)> {
        let mut out: Vec<(NodeId, StyleSource)> = Vec::new();
        self.walk_elements(self.document, &mut |id| {
            let NodeKind::Element { tag, attrs } = &self.nodes[id].kind else {
                return;
            };
            if tag == "link"
                && attrs.get("rel").is_some_and(|r| {
                    r.split_ascii_whitespace()
                        .any(|t| t.eq_ignore_ascii_case("stylesheet"))
                })
            {
                if let Some(href) = attrs.get("href") {
                    out.push((id, StyleSource::Link(href.clone())));
                }
            } else if tag == "style" {
                let mut text = String::new();
                for &c in &self.nodes[id].children {
                    if let NodeKind::Text(t) = &self.nodes[c].kind {
                        text.push_str(t);
                    }
                }
                out.push((id, StyleSource::Inline(text)));
            }
        });
        out
    }

    /// 在 `<head>` 的最前面插入一个 `<style>` 元素（与 DOM `head.prepend(style)` 等价）。
    /// 返回新元素的 id；文档没有 `<head>` 时返回 `None`。
    pub fn prepend_style_to_head(&mut self, css: &str) -> Option<NodeId> {
        let root = self.document_element()?;
        let head = self.nodes[root]
            .children
            .iter()
            .copied()
            .find(|&c| self.tag_name(c) == Some("head"))?;
        let style_id = self.nodes.len();
        self.nodes.push(DomNode {
            id: style_id,
            parent: Some(head),
            children: Vec::new(),
            kind: NodeKind::Element {
                tag: "style".to_owned(),
                attrs: BTreeMap::new(),
            },
        });
        let text_id = self.nodes.len();
        self.nodes.push(DomNode {
            id: text_id,
            parent: Some(style_id),
            children: Vec::new(),
            kind: NodeKind::Text(css.to_owned()),
        });
        self.nodes[style_id].children.push(text_id);
        self.nodes[head].children.insert(0, style_id);
        Some(style_id)
    }

    fn walk_elements(&self, id: NodeId, f: &mut impl FnMut(NodeId)) {
        if matches!(self.nodes[id].kind, NodeKind::Element { .. }) {
            f(id);
        }
        for &child in &self.nodes[id].children {
            self.walk_elements(child, f);
        }
    }

    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].kind {
            NodeKind::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        match &self.nodes[id].kind {
            NodeKind::Element { attrs, .. } => attrs.get(name).map(String::as_str),
            _ => None,
        }
    }

    pub fn has_class(&self, id: NodeId, class_name: &str) -> bool {
        self.attr(id, "class")
            .is_some_and(|c| c.split_ascii_whitespace().any(|t| t == class_name))
    }

    /// 沿祖先链解析生效的 `lang` 属性（小写）。显式空值表示语言未知。
    pub fn effective_lang(&self, id: NodeId) -> Option<String> {
        let mut cur = Some(id);
        while let Some(nid) = cur {
            if let Some(lang) = self.attr(nid, "lang") {
                let trimmed = lang.trim();
                return (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase());
            }
            cur = self.nodes[nid].parent;
        }
        None
    }
}

struct ArenaSink {
    mode: Cell<QuirksMode>,
    nodes: RefCell<Vec<DomNode>>,
    qual_names: RefCell<Vec<Option<QualName>>>,
    /// `<template>` → 它的模板内容片段（HTML §4.12.3：解析器把模板里的标记放进一个游离的
    /// DocumentFragment，不作为模板元素的子节点；Blink `HTMLTemplateElement::content`）。
    template_contents: RefCell<BTreeMap<NodeId, NodeId>>,
}

impl ArenaSink {
    fn new() -> Self {
        let doc = DomNode {
            id: 0,
            parent: None,
            children: Vec::new(),
            kind: NodeKind::Document,
        };
        Self {
            mode: Cell::new(QuirksMode::NoQuirks),
            nodes: RefCell::new(vec![doc]),
            qual_names: RefCell::new(vec![None]),
            template_contents: RefCell::new(BTreeMap::new()),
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
    type Output = ParsedDocument;
    type ElemName<'a>
        = Ref<'a, QualName>
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        ParsedDocument {
            dom: DomTree {
                nodes: self.nodes.into_inner(),
                document: 0,
            },
            mode: self.mode.get(),
            scripting: true,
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
        let mut map: BTreeMap<String, String> = BTreeMap::new();
        for a in attrs {
            map.entry(a.name.local.as_ref().to_ascii_lowercase())
                .or_insert_with(|| a.value.to_string());
        }
        self.alloc(NodeKind::Element { tag, attrs: map }, Some(name))
    }

    fn create_comment(&self, _text: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment, None)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment, None)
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
        if let Some(&content) = self.template_contents.borrow().get(target) {
            return content;
        }
        // 模板内容是不连入文档树的片段（没有父节点，也不在任何节点的 children 里）：
        // 排版、样式与 fl-tree 转储都从文档根往下走，自然看不到它，与 Chromium 的 DOM 一致。
        let content = self.alloc(NodeKind::Document, None);
        self.template_contents.borrow_mut().insert(*target, content);
        content
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.mode.set(mode);
    }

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
                    .expect("sibling 必在父节点子列表中");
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
                        .expect("sibling 必在父节点子列表中");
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
                    .expect("sibling 必在父节点子列表中");
                nodes[id].parent = Some(parent);
                nodes[parent].children.insert(pos, id);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut nodes = self.nodes.borrow_mut();
        if let NodeKind::Element {
            attrs: ref mut map, ..
        } = nodes[*target].kind
        {
            for a in attrs {
                map.entry(a.name.local.as_ref().to_ascii_lowercase())
                    .or_insert_with(|| a.value.to_string());
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.detach(*target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let children: Vec<NodeId> = {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_contents_stay_out_of_the_tree() {
        // HTML §4.12.3：模板里的标记进游离的内容片段，模板元素本身没有子节点（Chromium 的 DOM 同样）。
        let dom = DomTree::parse(
            "<body><template id=t><div class=s><b>1</b></div></template><p>x</p></body>",
        );
        let template = (0..dom.nodes.len())
            .find(|&i| dom.tag_name(i) == Some("template"))
            .unwrap();
        assert!(dom.node(template).children.is_empty());
        let div = (0..dom.nodes.len())
            .find(|&i| dom.tag_name(i) == Some("div"))
            .unwrap();
        let content = dom.node(div).parent.unwrap();
        assert!(matches!(dom.node(content).kind, NodeKind::Document));
        assert_eq!(dom.node(content).parent, None);
        assert_ne!(content, dom.document);
    }
}
