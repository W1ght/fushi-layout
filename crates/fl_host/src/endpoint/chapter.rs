//! 静态章节的学习单位索引。与 Fushi reader_engine/study_unit.js 的逐文本节点口径对照。
//! 索引以源 DOM 为准，重排只重新解析字素矩形。渲染不到的目标不能顺延到下一字。
use super::{Endpoint, Reply};
use crate::{
    text::{Position, Span},
    Error, Snapshot, Version, View,
};
use fl_engine::dom::{DomTree, NodeId, NodeKind};
use icu_properties::{maps, script, GeneralCategoryGroup as Group, Script};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Anchor {
    chapter: String,
    unit: usize,
    cp: u32,
}

struct Unit {
    parent: NodeId,
    node: u32,
    start: u32,
    end: u32,
    cp: char,
}

pub(crate) struct Index {
    key: String,
    units: Vec<Unit>,
}

fn unspaced(c: char) -> bool {
    if c.is_ascii() {
        return false;
    }
    let ext = script::script_with_extensions();
    [
        Script::Han,
        Script::Hiragana,
        Script::Katakana,
        Script::Hangul,
        Script::Bopomofo,
        Script::Yi,
        Script::Thai,
        Script::Lao,
        Script::Khmer,
        Script::Myanmar,
        Script::Tibetan,
    ]
    .iter()
    .any(|&s| ext.has_script(c as u32, s))
}

impl Index {
    fn new(dom: &DomTree, key: String, total: usize) -> Result<Self, Error> {
        if key.trim().is_empty() || key.len() > 256 {
            return Err(Error::InvalidRequest);
        }
        let mut index = Self {
            key,
            units: Vec::new(),
        };
        let body = dom
            .document_element()
            .and_then(|id| {
                dom.node(id)
                    .children
                    .iter()
                    .copied()
                    .find(|&child| dom.tag_name(child) == Some("body"))
            })
            .ok_or(Error::InvalidRequest)?;
        let mut stack = vec![(body, 0)];
        while let Some((id, n)) = stack.pop() {
            let node = dom.node(id);
            match &node.kind {
                NodeKind::Element { tag, .. } => {
                    if matches!(
                        tag.as_str(),
                        "rt" | "rp"
                            | "rtc"
                            | "style"
                            | "script"
                            | "template"
                            | "noscript"
                            | "title"
                            | "noembed"
                            | "noframes"
                            | "datalist"
                    ) || dom.attr(id, "data-fushi-chrome").is_some()
                    {
                        continue;
                    }
                    stack.extend(
                        node.children
                            .iter()
                            .enumerate()
                            .rev()
                            .map(|(i, &child)| (child, i as u32)),
                    );
                }
                NodeKind::Text(text) => {
                    index.add(node.parent.ok_or(Error::InvalidRequest)?, n, text)
                }
                _ => {}
            }
        }
        if index.units.len() != total {
            return Err(Error::InvalidRange);
        }
        Ok(index)
    }

    fn add(&mut self, parent: NodeId, node: u32, text: &str) {
        let mut word: Option<usize> = None;
        let mut start = 0;
        for cp in text.chars() {
            let end = start + cp.len_utf16() as u32;
            let gc = maps::general_category().get(cp);
            if Group::Mark.contains(gc)
                || matches!(cp, '\u{200c}' | '\u{200d}' | '\'' | '\u{2019}' | '\u{02bc}')
            {
                if let Some(i) = word {
                    self.units[i].end = end;
                }
            } else if Group::Letter.contains(gc) || Group::Number.contains(gc) {
                let single = unspaced(cp);
                if let Some(i) = word.filter(|_| !single) {
                    self.units[i].end = end;
                } else {
                    word = (!single).then_some(self.units.len());
                    self.units.push(Unit {
                        parent,
                        node,
                        start,
                        end,
                        cp,
                    });
                }
            } else {
                word = None;
            }
            start = end;
        }
    }

    pub(super) fn at(&self, s: &Snapshot, pos: &Position) -> Option<Value> {
        let (unit, u) = self.units.iter().enumerate().find(|(_, u)| {
            u.node == pos.node_index
                && (u.start..u.end).contains(&pos.offset)
                && s.text.paths.get(&u.parent) == Some(&pos.path)
        })?;
        Some(json!({"chapter":self.key,"unit":unit,"cp":u.cp as u32}))
    }

    fn span<'a>(&self, s: &'a Snapshot, unit: usize) -> Result<&'a Span, Error> {
        let u = self.units.get(unit).ok_or(Error::InvalidRange)?;
        let path = s.text.paths.get(&u.parent).ok_or(Error::InvalidRange)?;
        s.text
            .body
            .spans
            .iter()
            .find(|span| {
                span.source.node_index == u.node
                    && span.source.offset == u.start
                    && &span.source.path == path
                    && span.rects.iter().any(|r| r.width > 0. && r.height > 0.)
            })
            .ok_or(Error::InvalidRange)
    }

    fn point(&self, s: &Snapshot, unit: usize) -> Result<Value, Error> {
        let span = self.span(s, unit)?;
        let r = span
            .rects
            .iter()
            .find(|r| r.width > 0. && r.height > 0.)
            .ok_or(Error::InvalidRange)?;
        Ok(json!({"unit":unit,"cp":self.units[unit].cp as u32,
            "path":span.source.path,"node_index":span.source.node_index,"offset":span.source.offset,
            "start":span.range.start,"end":span.range.end,"rect":r}))
    }
}

impl Endpoint {
    pub(super) fn load_chapter(
        &mut self,
        html: &str,
        view: View,
        chapter: String,
        units: usize,
        entry: Option<String>,
    ) -> Result<Reply, Error> {
        if self.session.closed {
            return Err(Error::Closed);
        }
        let mut root = self.root.clone();
        if let Some(key) = entry {
            if !root.dir.as_os_str().is_empty() {
                return Err(Error::InvalidRequest);
            }
            root.dir = super::package_parent(&key)?;
        }
        let parsed = DomTree::parse_document_scripting(html, false);
        let index = Index::new(&parsed.dom, chapter, units)?;
        let mut reply =
            self.session
                .load_parsed(parsed, root, Some(index), None, view, Self::frame)?;
        self.scripts.reset();
        reply.metadata["units"] = json!(units);
        Ok(reply)
    }

    pub(super) fn chapter_points(
        &self,
        version: Version,
        offsets: &[usize],
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        if offsets.is_empty() || offsets.len() > 64 {
            return Err(Error::InvalidRequest);
        }
        let points = offsets
            .iter()
            .map(|&i| index.point(&doc.snapshot, i))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Reply {
            metadata: json!({"document":version.document,"revision":version.revision,"chapter":index.key,"points":points}),
            png: vec![],
        })
    }

    pub(super) fn restore_anchor(&mut self, version: Version, a: Anchor) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.clone().ok_or(Error::InvalidRequest)?;
        if a.chapter != index.key || index.units.get(a.unit).map(|u| u.cp as u32) != Some(a.cp) {
            return Err(Error::InvalidRange);
        }
        let s = &doc.snapshot;
        let span = index.span(s, a.unit)?;
        let r = span
            .rects
            .iter()
            .find(|r| r.width > 0. && r.height > 0.)
            .ok_or(Error::InvalidRange)?;
        let mut target = s.layout.script_geometry.viewport_scroll;
        for (axis, (start, len, size)) in
            [(r.x, r.width, s.view.width), (r.y, r.height, s.view.height)]
                .into_iter()
                .enumerate()
        {
            if start < 0. || start + len > size {
                target[axis] += start + (len - size) / 2.;
            }
        }
        self.session.scroll_with(version, target, |next| {
            let span = index.span(next, a.unit)?;
            if !span.rects.iter().any(|r| {
                r.width > 0.
                    && r.height > 0.
                    && r.x < next.view.width
                    && r.y < next.view.height
                    && r.x + r.width > 0.
                    && r.y + r.height > 0.
            }) {
                return Err(Error::InvalidRange);
            }
            let mut reply = Self::frame(next)?;
            reply.metadata["point"] = index.point(next, a.unit)?;
            reply.metadata["chapter"] = json!(index.key);
            Ok(reply)
        })
    }
}
