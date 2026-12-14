//! HTML §15.3.9 默认块外边距。只在完整 quirks 模式生效，作者声明仍然参与正常级联。
use super::{DomTree, NodeId, NodeKind};

/// HTML 的元素间空白仅含 ASCII 空白，不包括 NBSP。
fn substantial(dom: &DomTree, id: NodeId) -> bool {
    match &dom.node(id).kind {
        NodeKind::Element { .. } => true,
        NodeKind::Text(s) => !s
            .bytes()
            .all(|b| matches!(b, b'\t' | b'\n' | 0x0c | b'\r' | b' ')),
        _ => false,
    }
}

/// 返回应在 UA 层归零的块起始、结束边。
pub(super) fn margins(dom: &DomTree, id: NodeId) -> (bool, bool) {
    let tag = dom.tag_name(id);
    if !matches!(
        tag,
        Some(
            "p" | "blockquote"
                | "dir"
                | "dl"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "listing"
                | "menu"
                | "ol"
                | "plaintext"
                | "pre"
                | "ul"
                | "xmp"
        )
    ) {
        return (false, false);
    }
    let Some(parent) = dom.node(id).parent else {
        return (false, false);
    };
    let cell = match dom.tag_name(parent) {
        Some("td" | "th") => true,
        Some("body") => false,
        _ => return (false, false),
    };
    let siblings = &dom.node(parent).children;
    let first = siblings.iter().copied().find(|&c| substantial(dom, c)) == Some(id);
    let last = cell
        && siblings
            .iter()
            .rev()
            .copied()
            .find(|&c| substantial(dom, c))
            == Some(id);
    let blank = (first || last) && !dom.node(id).children.iter().any(|&c| substantial(dom, c));
    (
        first || (last && blank),
        (first && blank) || (last && tag == Some("p")),
    )
}
