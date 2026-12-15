//! 从同一轮排版的可见字素生成阅读顺序。原始链接由宿主命中接口解析，不在语义层自动导航。
use fl_engine::dom::{DomTree, NodeId};
use fl_tree::{BoxNode, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Text,
    Heading(u8),
    Link,
    Image,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub role: Role,
    pub path: String,
    pub label: String,
    pub bounds: Rect,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Context<'a> {
    pub annotation: bool,
    hidden: bool,
    group: Option<(&'a str, Role)>,
}

impl<'a> Context<'a> {
    pub fn enter(
        self,
        dom: &DomTree,
        id: NodeId,
        node: &'a BoxNode,
        paragraph: bool,
        visible: bool,
        out: &mut Vec<Entry>,
    ) -> Self {
        let annotation = self.annotation || node.tag == "rt";
        let hidden = self.hidden
            || annotation
            || node.tag == "rp"
            || dom
                .attr(id, "aria-hidden")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let mut next = Self {
            annotation,
            hidden,
            group: self.group,
        };
        if hidden {
            return next;
        }
        let role = match node.tag.as_str() {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Role::Heading(node.tag.as_bytes()[1] - b'0'),
            "a" if dom.attr(id, "href").is_some() => Role::Link,
            "img" => Role::Image,
            _ if paragraph => Role::Text,
            _ => return next,
        };
        if !matches!(self.group, Some((_, Role::Link))) {
            next.group = Some((&node.path, role));
        }
        let label = dom
            .attr(id, "aria-label")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (role == Role::Image).then(|| dom.attr(id, "alt")).flatten());
        if let Some(value) = label {
            if visible && !value.trim().is_empty() {
                next.append(out, value, node.fragment_rects());
            }
            next.hidden = true;
        }
        next
    }

    pub fn append(self, entries: &mut Vec<Entry>, text: &str, rects: &[Rect]) {
        if self.hidden {
            return;
        }
        let (path, role) = self.group.unwrap_or(("", Role::Text));
        // 折行的空格只留下两端的插入点。保留同一朗读组内的分词边界，
        // 不为零面积矩形创建新节点，也不扩大原有命中范围。
        if rects.len() >= 2
            && text.chars().all(char::is_whitespace)
            && rects
                .iter()
                .all(|r| (r.width == 0. && r.height > 0.) || (r.height == 0. && r.width > 0.))
        {
            if let Some(prev) = entries
                .last_mut()
                .filter(|e| e.role == role && e.path == path)
            {
                prev.label.push_str(text);
            }
            return;
        }
        let mut added = false;
        for r in rects.iter().filter(|r| r.width > 0. && r.height > 0.) {
            if let Some(prev) = entries
                .last_mut()
                .filter(|e| e.role == role && e.path == path)
            {
                if !added {
                    prev.label.push_str(text);
                }
                let b = &mut prev.bounds;
                let right = (b.x + b.width).max(r.x + r.width);
                let bottom = (b.y + b.height).max(r.y + r.height);
                b.x = b.x.min(r.x);
                b.y = b.y.min(r.y);
                b.width = right - b.x;
                b.height = bottom - b.y;
            } else {
                entries.push(Entry {
                    role,
                    path: path.to_owned(),
                    label: text.to_owned(),
                    bounds: *r,
                });
            }
            added = true;
        }
    }
}
