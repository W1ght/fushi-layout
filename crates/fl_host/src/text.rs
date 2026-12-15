//! 在布局转储与源 DOM 间建立文本映射。宿主偏移与 DOM Range 一样按 UTF-16 计数。
use crate::{Error, Session, Version};
use fl_engine::dom::{DomTree, NodeId, NodeKind};
use fl_tree::{BoxNode, Rect};
use std::{collections::HashMap, ops::Range};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    pub path: String,
    pub node_index: u32,
    pub offset: u32,
}

#[derive(Debug)]
pub struct Span {
    pub range: Range<usize>,
    pub source: Position,
    pub rects: Vec<Rect>,
}

#[derive(Default, Debug)]
pub struct Text {
    pub value: String,
    pub spans: Vec<Span>,
    len: usize,
}

impl Text {
    fn push(&mut self, value: &str, source: Position, rects: &[Rect]) {
        let start = self.len;
        self.len += value.encode_utf16().count();
        self.value.push_str(value);
        self.spans.push(Span {
            range: start..self.len,
            source,
            rects: rects.to_vec(),
        });
    }

    /// 从字素起点查 DOM 位置，拒绝落入代理对或组合字素中间的偏移。
    pub fn position(&self, offset: usize) -> Option<&Position> {
        let i = self
            .spans
            .binary_search_by_key(&offset, |s| s.range.start)
            .ok()?;
        Some(&self.spans[i].source)
    }

    pub fn offset(&self, position: &Position) -> Option<usize> {
        self.spans
            .iter()
            .find(|s| s.source == *position)
            .map(|s| s.range.start)
    }

    pub fn rects(&self, range: Range<usize>) -> Option<Vec<Rect>> {
        if range.start > range.end
            || [range.start, range.end]
                .iter()
                .any(|&p| p != self.len && self.position(p).is_none())
        {
            return None;
        }
        let start = self.spans.partition_point(|s| s.range.end <= range.start);
        Some(
            self.spans[start..]
                .iter()
                .take_while(|s| s.range.start < range.end)
                .flat_map(|s| s.rects.iter().cloned())
                .collect(),
        )
    }
}

#[derive(Default)]
pub struct Model {
    pub body: Text,
    pub ruby: Text,
    paths: HashMap<NodeId, String>,
}

impl Model {
    pub(crate) fn build(dom: &DomTree, root: &BoxNode) -> Self {
        let mut model = Self::default();
        if let Some(id) = dom.document_element() {
            model.walk(dom, id, root, false);
        }
        model
    }

    fn walk(&mut self, dom: &DomTree, id: NodeId, node: &BoxNode, annotation: bool) {
        self.paths.insert(id, node.path.clone());
        let annotation = annotation || node.tag == "rt";
        if node.tag == "br" && (node.rect.width > 0. || node.rect.height > 0.) {
            let text = if annotation {
                &mut self.ruby
            } else {
                &mut self.body
            };
            text.push(
                "\n",
                Position {
                    path: node.path.clone(),
                    node_index: 0,
                    offset: 0,
                },
                node.fragment_rects(),
            );
        }
        let mut elements = node.children.iter();
        let mut runs = node.texts.iter().peekable();
        for (index, &child) in dom.node(id).children.iter().enumerate() {
            match &dom.node(child).kind {
                NodeKind::Element { .. }
                    if dom.attr(child, "data-fl-matrix-layer-order").is_none() =>
                {
                    if let Some(next) = elements.next() {
                        self.walk(dom, child, next, annotation)
                    }
                }
                NodeKind::Text(_) => {
                    if let Some(run) = runs.next_if(|run| run.node_index as usize == index) {
                        let text = if annotation {
                            &mut self.ruby
                        } else {
                            &mut self.body
                        };
                        for cluster in &run.clusters {
                            if cluster.rects.is_empty() || cluster.text.is_empty() {
                                continue;
                            }
                            text.push(
                                &cluster.text,
                                Position {
                                    path: node.path.clone(),
                                    node_index: run.node_index,
                                    offset: cluster.offset,
                                },
                                &cluster.rects,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Hit<'a> {
    pub path: &'a str,
    pub href: Option<&'a str>,
    pub image: Option<&'a str>,
    pub position: Option<&'a Position>,
}

impl Session {
    /// 先按变换和裁剪命中最上层元素，再取该元素子树内的字素。URL 仅作数据，调用端另行判权。
    pub fn hit(&self, version: Version, x: f64, y: f64) -> Result<Option<Hit<'_>>, Error> {
        let doc = self.current(version)?;
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::InvalidPoint);
        }
        let snap = &doc.snapshot;
        if x < 0. || y < 0. || x >= snap.view.width || y >= snap.view.height {
            return Ok(None);
        }
        let Some(id) = snap.layout.hit_map.hit_test(x, y) else {
            return Ok(None);
        };
        let dom = &doc.parsed.dom;
        let Some(path) = snap.text.paths.get(&id) else {
            return Ok(None);
        };
        let mut hit = Hit {
            path,
            href: None,
            image: None,
            position: None,
        };
        let mut current = Some(id);
        while let Some(i) = current {
            match dom.tag_name(i) {
                Some("a") if hit.href.is_none() => hit.href = dom.attr(i, "href"),
                Some("img") if hit.image.is_none() => hit.image = dom.attr(i, "src"),
                _ => {}
            }
            current = dom.node(i).parent;
        }
        hit.position = snap
            .text
            .ruby
            .spans
            .iter()
            .chain(&snap.text.body.spans)
            .find(|s| {
                let p = &s.source.path;
                (path.is_empty()
                    || p == path
                    || p.strip_prefix(path).is_some_and(|v| v.starts_with('/')))
                    && s.rects
                        .iter()
                        .any(|r| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
            })
            .map(|s| &s.source);
        Ok(Some(hit))
    }
}
