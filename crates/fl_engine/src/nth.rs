//! Selectors 4 的结构伪类。以元素兄弟为序，不计注释、文本或生成内容。
use super::{matches_selector, parse_selector, split_top_level, DomTree, NodeId, Selector};

#[derive(Debug, Clone)]
pub(super) struct Nth {
    a: i32,
    b: i32,
    reverse: bool,
    of_type: bool,
    pub(super) filter: Vec<Selector>,
}

fn formula(input: &str) -> Option<(i32, i32)> {
    let lower = input.trim().to_ascii_lowercase();
    match lower.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let Some((a, tail)) = lower.split_once('n') else {
        return Some((0, lower.parse().ok()?));
    };
    let a = match a {
        "" | "+" => 1,
        "-" => -1,
        n => n.parse().ok()?,
    };
    let tail = tail.trim_start();
    if tail.is_empty() {
        return Some((a, 0));
    }
    let rest = tail.strip_prefix(['+', '-'])?.trim_start();
    if !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let b = format!("{}{rest}", &tail[..1]).parse().ok()?;
    Some((a, b))
}

impl Nth {
    pub(super) fn parse(name: &str, raw: &str) -> Option<Self> {
        let of_type = name.ends_with("-of-type");
        let mut filter = vec![];
        let mut expr = raw;
        if let Some((pos, _)) = raw
            .to_ascii_lowercase()
            .match_indices("of")
            .find(|&(i, _)| {
                raw[..i].ends_with(char::is_whitespace)
                    && (i + 2 == raw.len() || raw[i + 2..].starts_with(char::is_whitespace))
            })
        {
            if of_type {
                return None;
            }
            expr = &raw[..pos];
            for part in split_top_level(&raw[pos + 2..], b',') {
                let part = part.trim();
                if part.is_empty()
                    || part.starts_with(['>', '~', '+'])
                    || part.ends_with(['>', '~', '+'])
                {
                    return None;
                }
                let sel = parse_selector(part);
                if sel.parts.is_empty() || sel.parts.iter().any(|(_, p)| p.unsupported) {
                    return None;
                }
                filter.push(sel);
            }
            if filter.is_empty() {
                return None;
            }
        }
        let (a, b) = formula(expr)?;
        Some(Self {
            a,
            b,
            reverse: name.starts_with("nth-last-"),
            of_type,
            filter,
        })
    }

    pub(super) fn matches(&self, dom: &DomTree, id: NodeId) -> bool {
        let tag = dom.tag_name(id);
        let includes = |n: NodeId| {
            let kind = dom.tag_name(n);
            kind.is_some()
                && (!self.of_type || kind == tag)
                && (self.filter.is_empty()
                    || self.filter.iter().any(|s| matches_selector(dom, n, s)))
        };
        if !includes(id) {
            return false;
        }
        let count = if let Some(parent) = dom.node(id).parent {
            let siblings = &dom.node(parent).children;
            if self.reverse {
                siblings
                    .iter()
                    .rev()
                    .take_while(|&&n| n != id)
                    .filter(|&&n| includes(n))
                    .count()
            } else {
                siblings
                    .iter()
                    .take_while(|&&n| n != id)
                    .filter(|&&n| includes(n))
                    .count()
            }
        } else {
            0
        };
        let delta = count as i64 + 1 - i64::from(self.b);
        let a = i64::from(self.a);
        if a == 0 {
            delta == 0
        } else {
            delta % a == 0 && delta / a >= 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_steps_and_filtered_indices() {
        let dom = DomTree::parse(
            "<section><i></i>text<!-- x --><b class=q></b><i class=q></i><i></i></section>",
        );
        let items: Vec<_> = (0..dom.nodes.len())
            .filter(|&i| matches!(dom.tag_name(i), Some("i" | "b")))
            .collect();
        let positions = |name, expr| {
            let n = Nth::parse(name, expr).unwrap();
            items
                .iter()
                .enumerate()
                .filter(|(_, i)| n.matches(&dom, **i))
                .map(|(k, _)| k + 1)
                .collect::<Vec<_>>()
        };
        assert_eq!(positions("nth-child", "2n + 1"), [1, 3]);
        assert_eq!(positions("nth-child", "-n+2"), [1, 2]);
        assert_eq!(positions("nth-last-of-type", "even"), [3]);
        assert_eq!(positions("nth-last-child", "1 of .q"), [3]);
        assert_eq!(positions("nth-of-type", "2"), [3]);
        assert_eq!(positions("nth-child", "odd of .q, b"), [2]);
        for bad in ["", "2 n", "n++2", "2.1", "n 3", "2 of > i", "3 of"] {
            assert!(Nth::parse("nth-child", bad).is_none(), "{bad}");
        }
    }
}
