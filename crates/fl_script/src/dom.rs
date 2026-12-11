//! 可变 HTML5 DOM Arena（基于 `html5ever`，零 `unsafe`）。
//!
//! 职责：
//! - 完整 WHATWG HTML5 文档与片段（`innerHTML`）解析；
//! - 节点增删改、克隆、属性与内联样式（`style="..."`）维护；
//! - HTML 序列化（`innerHTML` / `outerHTML` / 整页回写）；
//! - 轻量样式表规则提取（供 `window.getComputedStyle` 解析 `display` 等属性，确保 jQuery `.toggle()` / `:visible` 正确判定）。

use std::borrow::Cow;
use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{
    namespace_url, ns, parse_document, parse_fragment, Attribute, LocalName, ParseOpts, QualName,
};

use crate::selector::matches_selector_list;

/// Arena 中的 DOM 节点标识。
pub type NodeId = usize;

/// 节点类型（对齐 W3C DOM `nodeType` 数值）。
#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    DocumentFragment,
    Element {
        tag: String,
        attrs: BTreeMap<String, String>,
    },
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

/// 样式表中的一条基础规则（供 `getComputedStyle` 级联）。
#[derive(Debug, Clone)]
struct CssRule {
    selector: String,
    decls: Vec<(String, String)>,
}

/// 可变 HTML5 DOM 树。
#[derive(Debug, Clone)]
pub struct ScriptDom {
    pub nodes: Vec<DomNode>,
    pub document: NodeId,
}

impl ScriptDom {
    /// 解析完整 HTML5 文档。
    pub fn parse_document(html: &str) -> Self {
        let sink = ArenaSink::new(NodeKind::Document);
        let parser = parse_document(sink, ParseOpts::default());
        parser.one(html)
    }

    /// 解析 HTML5 片段（用于 `element.innerHTML = ...`）。
    pub fn parse_fragment_into(&mut self, context_tag: &str, html: &str) -> Vec<NodeId> {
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

        let mut imported = Vec::with_capacity(source_ids.len());
        for src_id in source_ids {
            imported.push(self.import_subtree(&frag, src_id));
        }
        imported
    }

    fn import_subtree(&mut self, other: &ScriptDom, src_id: NodeId) -> NodeId {
        let kind = other.nodes[src_id].kind.clone();
        let new_id = self.alloc(kind);
        let children = other.nodes[src_id].children.clone();
        for c in children {
            let new_c = self.import_subtree(other, c);
            self.nodes[new_c].parent = Some(new_id);
            self.nodes[new_id].children.push(new_c);
        }
        new_id
    }

    pub fn alloc(&mut self, kind: NodeKind) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind,
        });
        id
    }

    pub fn node(&self, id: NodeId) -> Option<&DomNode> {
        self.nodes.get(id)
    }

    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.alloc(NodeKind::Element {
            tag: tag.to_ascii_lowercase(),
            attrs: BTreeMap::new(),
        })
    }

    pub fn create_text(&mut self, data: &str) -> NodeId {
        self.alloc(NodeKind::Text(data.to_owned()))
    }

    pub fn create_comment(&mut self, data: &str) -> NodeId {
        self.alloc(NodeKind::Comment(data.to_owned()))
    }

    pub fn create_fragment(&mut self) -> NodeId {
        self.alloc(NodeKind::DocumentFragment)
    }

    /// 创建独立的子 HTML 文档（支持 `document.implementation.createHTMLDocument("")`，jQuery 必需）。
    pub fn create_sub_document(&mut self) -> NodeId {
        let doc = self.alloc(NodeKind::Document);
        let html = self.create_element("html");
        let head = self.create_element("head");
        let body = self.create_element("body");
        self.append_child(doc, html);
        self.append_child(html, head);
        self.append_child(html, body);
        doc
    }

    pub fn special_node(&self, doc_id: NodeId, name: &str) -> Option<NodeId> {
        let html = self
            .nodes
            .get(doc_id)?
            .children
            .iter()
            .copied()
            .find(|&id| {
                matches!(
                    &self.nodes[id].kind,
                    NodeKind::Element { tag, .. } if tag == "html"
                )
            })?;
        if name == "html" {
            return Some(html);
        }
        self.nodes[html].children.iter().copied().find(|&id| {
            matches!(
                &self.nodes[id].kind,
                NodeKind::Element { tag, .. } if tag == name
            )
        })
    }

    pub fn sibling(&self, id: NodeId, delta: i32, elements_only: bool) -> Option<NodeId> {
        let parent = self.nodes.get(id)?.parent?;
        let siblings = &self.nodes[parent].children;
        let pos = siblings.iter().position(|&c| c == id)?;
        if delta < 0 {
            siblings[..pos]
                .iter()
                .rev()
                .copied()
                .find(|&c| !elements_only || matches!(self.nodes[c].kind, NodeKind::Element { .. }))
        } else {
            siblings[pos + 1..]
                .iter()
                .copied()
                .find(|&c| !elements_only || matches!(self.nodes[c].kind, NodeKind::Element { .. }))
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

    pub fn head(&self) -> Option<NodeId> {
        let root = self.document_element()?;
        self.nodes[root].children.iter().copied().find(|&id| {
            matches!(
                &self.nodes[id].kind,
                NodeKind::Element { tag, .. } if tag == "head"
            )
        })
    }

    pub fn body(&self) -> Option<NodeId> {
        let root = self.document_element()?;
        self.nodes[root].children.iter().copied().find(|&id| {
            matches!(
                &self.nodes[id].kind,
                NodeKind::Element { tag, .. } if tag == "body"
            )
        })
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
            NodeKind::Element { attrs, .. } => attrs.get(&key).map(String::as_str),
            _ => None,
        }
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let key = name.to_ascii_lowercase();
        if let Some(node) = self.nodes.get_mut(id) {
            if let NodeKind::Element { attrs, .. } = &mut node.kind {
                attrs.insert(key, value.to_owned());
            }
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        let key = name.to_ascii_lowercase();
        if let Some(node) = self.nodes.get_mut(id) {
            if let NodeKind::Element { attrs, .. } = &mut node.kind {
                attrs.remove(&key);
            }
        }
    }

    pub fn has_attr(&self, id: NodeId, name: &str) -> bool {
        self.attr(id, name).is_some()
    }

    pub fn attrs_pairs(&self, id: NodeId) -> Vec<(String, String)> {
        match self.nodes.get(id).map(|n| &n.kind) {
            Some(NodeKind::Element { attrs, .. }) => {
                attrs.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn detach(&mut self, child: NodeId) {
        if let Some(old_parent) = self.nodes.get_mut(child).and_then(|n| n.parent.take()) {
            self.nodes[old_parent].children.retain(|&c| c != child);
        }
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> NodeId {
        if matches!(
            self.nodes.get(child).map(|n| &n.kind),
            Some(NodeKind::DocumentFragment)
        ) {
            let moved = std::mem::take(&mut self.nodes[child].children);
            for c in moved {
                self.nodes[c].parent = Some(parent);
                self.nodes[parent].children.push(c);
            }
            return child;
        }
        self.detach(child);
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
        child
    }

    pub fn insert_before(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        ref_child: Option<NodeId>,
    ) -> NodeId {
        let Some(ref_id) = ref_child else {
            return self.append_child(parent, new_child);
        };
        if matches!(
            self.nodes.get(new_child).map(|n| &n.kind),
            Some(NodeKind::DocumentFragment)
        ) {
            let moved = std::mem::take(&mut self.nodes[new_child].children);
            for c in moved {
                self.insert_before(parent, c, Some(ref_id));
            }
            return new_child;
        }
        self.detach(new_child);
        let pos = self.nodes[parent]
            .children
            .iter()
            .position(|&c| c == ref_id)
            .unwrap_or(self.nodes[parent].children.len());
        self.nodes[new_child].parent = Some(parent);
        self.nodes[parent].children.insert(pos, new_child);
        new_child
    }

    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> NodeId {
        if self.nodes.get(child).and_then(|n| n.parent) == Some(parent) {
            self.detach(child);
        }
        child
    }

    pub fn replace_child(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        old_child: NodeId,
    ) -> NodeId {
        if new_child == old_child {
            return old_child;
        }
        self.insert_before(parent, new_child, Some(old_child));
        self.remove_child(parent, old_child)
    }

    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let kind = self.nodes[id].kind.clone();
        let cloned = self.alloc(kind);
        if deep {
            let children = self.nodes[id].children.clone();
            for c in children {
                let cc = self.clone_node(c, true);
                self.nodes[cc].parent = Some(cloned);
                self.nodes[cloned].children.push(cc);
            }
        }
        cloned
    }

    pub fn text_content(&self, id: NodeId) -> String {
        match self.nodes.get(id).map(|n| &n.kind) {
            Some(NodeKind::Text(s) | NodeKind::Comment(s)) => s.clone(),
            Some(NodeKind::Document) => String::new(),
            Some(NodeKind::Element { .. } | NodeKind::DocumentFragment) => {
                let mut out = String::new();
                self.collect_text(id, &mut out);
                out
            }
            None => String::new(),
        }
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        for &c in &self.nodes[id].children {
            match &self.nodes[c].kind {
                NodeKind::Text(s) => out.push_str(s),
                NodeKind::Element { .. } | NodeKind::DocumentFragment => self.collect_text(c, out),
                _ => {}
            }
        }
    }

    pub fn set_text_content(&mut self, id: NodeId, value: &str) {
        match self.nodes.get_mut(id).map(|n| &mut n.kind) {
            Some(NodeKind::Text(s) | NodeKind::Comment(s)) => {
                *s = value.to_owned();
            }
            Some(NodeKind::Element { .. } | NodeKind::DocumentFragment) => {
                let old = std::mem::take(&mut self.nodes[id].children);
                for c in old {
                    self.nodes[c].parent = None;
                }
                if !value.is_empty() {
                    let tid = self.create_text(value);
                    self.append_child(id, tid);
                }
            }
            _ => {}
        }
    }

    pub fn set_inner_html(&mut self, id: NodeId, html: &str) {
        let context_tag = self.tag_name(id).unwrap_or("div").to_owned();
        let old = std::mem::take(&mut self.nodes[id].children);
        for c in old {
            self.nodes[c].parent = None;
        }
        let parsed = self.parse_fragment_into(&context_tag, html);
        for c in parsed {
            self.append_child(id, c);
        }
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

    fn serialize_node(&self, id: NodeId, out: &mut String) {
        let Some(node) = self.nodes.get(id) else {
            return;
        };
        match &node.kind {
            NodeKind::Document | NodeKind::DocumentFragment => {
                for &c in &node.children {
                    self.serialize_node(c, out);
                }
            }
            NodeKind::Text(s) => {
                let raw_parent = node
                    .parent
                    .and_then(|p| self.tag_name(p))
                    .is_some_and(|t| matches!(t, "script" | "style"));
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
                for (k, v) in attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    escape_html_attr(v, out);
                    out.push('"');
                }
                out.push('>');
                if !is_void_element(tag) {
                    for &c in &node.children {
                        self.serialize_node(c, out);
                    }
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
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
                    .filter(|&c| matches!(self.nodes[c].kind, NodeKind::Element { .. }))
                    .collect()
            })
            .unwrap_or_default()
    }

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
        let mut out = Vec::new();
        let mut err: Option<String> = None;
        self.walk_descendant_elements(root, false, &mut |nid| {
            if err.is_some() {
                return;
            }
            match matches_selector_list(self, nid, selector) {
                Ok(true) => out.push(nid),
                Ok(false) => {}
                Err(e) => err = Some(e),
            }
        });
        if let Some(e) = err {
            return Err(e);
        }
        Ok(out)
    }

    pub fn walk_descendant_elements(
        &self,
        id: NodeId,
        include_self: bool,
        f: &mut impl FnMut(NodeId),
    ) {
        if include_self && matches!(self.nodes[id].kind, NodeKind::Element { .. }) {
            f(id);
        }
        for &c in &self.nodes[id].children {
            self.walk_descendant_elements(c, true, f);
        }
    }

    /// 收集文档中按顺序出现的 `<script>` 元素（`(node_id, src_attr, inline_code, type_attr)`）。
    pub fn collect_scripts(&self) -> Vec<(NodeId, Option<String>, String, Option<String>)> {
        let mut out = Vec::new();
        self.walk_descendant_elements(self.document, false, &mut |nid| {
            if self.tag_name(nid) == Some("script") {
                let src = self.attr(nid, "src").map(ToOwned::to_owned);
                let ty = self.attr(nid, "type").map(ToOwned::to_owned);
                let code = self.text_content(nid);
                out.push((nid, src, code, ty));
            }
        });
        out
    }

    /// 计算节点在文档 `<style>` + UA 默认规则 + 行内 `style` 下的基础计算样式（供 `getComputedStyle`）。
    pub fn computed_style_map(&self, id: NodeId) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        let tag = self.tag_name(id).unwrap_or("");
        map.insert("display".to_owned(), ua_default_display(tag).to_owned());
        map.insert("visibility".to_owned(), "visible".to_owned());
        map.insert("position".to_owned(), "static".to_owned());
        map.insert("opacity".to_owned(), "1".to_owned());

        // 收集所有 `<style>` 文本中的简单规则，按文档顺序应用匹配声明。
        for rule in self.collect_inline_css_rules() {
            if matches_selector_list(self, id, &rule.selector).unwrap_or(false) {
                for (k, v) in rule.decls {
                    map.insert(k, v);
                }
            }
        }

        // 行内 `style="..."` 覆盖样式表声明。
        if let Some(inline) = self.attr(id, "style") {
            for (k, v) in parse_inline_style(inline) {
                map.insert(k, v);
            }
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

/// 解析内联 `style="..."` 为有序 `(property, value)` 列表。
pub fn parse_inline_style(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in raw.split(';') {
        let trimmed = part.trim();
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v
            .trim()
            .strip_suffix("!important")
            .unwrap_or(v.trim())
            .trim()
            .to_owned();
        if !key.is_empty() && !val.is_empty() {
            if let Some(existing) = out
                .iter_mut()
                .find(|(ek, _): &&mut (String, String)| ek == &key)
            {
                existing.1 = val;
            } else {
                out.push((key, val));
            }
        }
    }
    out
}

fn parse_simple_stylesheet(css: &str, out: &mut Vec<CssRule>) {
    let cleaned = strip_css_comments(css);
    let mut i = 0;
    let bytes = cleaned.as_bytes();
    while i < bytes.len() {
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
        let decls = parse_inline_style(body);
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
        let mut map = BTreeMap::new();
        for a in attrs {
            map.entry(a.name.local.as_ref().to_ascii_lowercase())
                .or_insert_with(|| a.value.to_string());
        }
        self.alloc(NodeKind::Element { tag, attrs: map }, Some(name))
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
