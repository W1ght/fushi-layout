//! 完整 quirks 模式下追加的 UA 规则。
//!
//! 依据 HTML Living Standard §15 Rendering（<https://html.spec.whatwg.org/multipage/rendering.html>）
//! 中写明「In quirks mode」的那几处：§15.3.3 flow content（`form` 的块末外边距）、§15.3.7 lists
//! （列表外的 `li` 标记放在内侧，嵌套列表恢复外侧或继承）、§15.3.8 tables（表格把字号、字重、
//! 字体样式与变体、行高、空白处理与文字对齐重置为初始值）、§15.3.10 form controls（除图片按钮外的
//! `input` 与 `textarea` 用 border-box）以及 §15.4 中 `img` 的 `align=left / right` 水平外边距 3px。
//! 文档模式的判定见 DOM 标准 <https://dom.spec.whatwg.org/#concept-document-quirks>。
//!
//! 引擎的选择器解析器还不支持属性选择器的 `i` 标志，所以这里直接按元素与属性匹配，产出 UA
//! 普通声明：特异性取等价选择器的特异性，顺序排在默认 UA 样式表全部规则之后、按下面的规则序号。
//!
//! - 表格对 `color` 的 quirk 等于继承，`color` 本来就继承，所以不产出声明。
//! - 嵌套列表里的 `list-style-position: unset` 对继承属性等于 `inherit`。

use super::{DomTree, NodeId};

/// 一条 quirks 声明：（特异性, 规则序号, 属性, 值）。
pub(super) type QuirkDecl = ((u32, u32, u32), usize, &'static str, &'static str);

const TABLE_RESET: [(&str, &str); 7] = [
    ("white-space", "normal"),
    ("line-height", "normal"),
    ("font-weight", "normal"),
    ("font-size", "medium"),
    ("font-variant", "normal"),
    ("font-style", "normal"),
    ("text-align", "start"),
];

fn is_list(tag: Option<&str>) -> bool {
    matches!(tag, Some("dir" | "menu" | "ol" | "ul"))
}

/// 祖先中是否有满足条件的元素（后代组合子）。
fn has_ancestor(dom: &DomTree, id: NodeId, pred: impl Fn(Option<&str>) -> bool) -> bool {
    let mut node = dom.node(id).parent;
    while let Some(p) = node {
        if pred(dom.tag_name(p)) {
            return true;
        }
        node = dom.node(p).parent;
    }
    false
}

/// 元素在 quirks 模式下命中的 quirks 声明（只对元素本身，不含伪元素）。
pub(super) fn declarations(dom: &DomTree, id: NodeId) -> Vec<QuirkDecl> {
    let tag = dom.tag_name(id);
    let mut out: Vec<QuirkDecl> = Vec::new();
    match tag {
        Some("img") => match dom.attr(id, "align") {
            Some(a) if a.eq_ignore_ascii_case("left") => {
                out.push(((0, 1, 1), 0, "margin-right", "3px"));
            }
            Some(a) if a.eq_ignore_ascii_case("right") => {
                out.push(((0, 1, 1), 1, "margin-left", "3px"));
            }
            _ => {}
        },
        Some("table") => {
            for (key, value) in TABLE_RESET {
                out.push(((0, 0, 1), 2, key, value));
            }
        }
        Some("input") => {
            let image = dom
                .attr(id, "type")
                .is_some_and(|t| t.eq_ignore_ascii_case("image"));
            if !image {
                out.push(((0, 1, 1), 3, "box-sizing", "border-box"));
            }
        }
        Some("textarea") => out.push(((0, 0, 1), 3, "box-sizing", "border-box")),
        Some("form") => out.push(((0, 0, 1), 4, "margin-block-end", "1em")),
        _ => {}
    }
    if tag == Some("li") {
        out.push(((0, 0, 1), 5, "list-style-position", "inside"));
    }
    if is_list(tag) && has_ancestor(dom, id, |t| t == Some("li")) {
        out.push(((0, 0, 2), 6, "list-style-position", "outside"));
    }
    if (is_list(tag) || tag == Some("li")) && has_ancestor(dom, id, is_list) {
        out.push(((0, 0, 2), 7, "list-style-position", "inherit"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(dom: &DomTree, tag: &str) -> Vec<NodeId> {
        (0..dom.nodes.len())
            .filter(|&i| dom.tag_name(i) == Some(tag))
            .collect()
    }

    #[test]
    fn table_resets_inherited_text_properties() {
        let dom = DomTree::parse("<table><tr><td>表</td></tr></table>");
        let table = find(&dom, "table")[0];
        let decls = declarations(&dom, table);
        assert!(decls.iter().any(|d| d.2 == "font-size" && d.3 == "medium"));
        assert!(decls.iter().all(|d| d.2 != "color"));
    }

    /// 列表外的 li 取 inside；列表内的 li 与 li 里的嵌套列表按 unset / outside。
    #[test]
    fn list_position_follows_nesting() {
        let dom = DomTree::parse("<li>孤</li><ul><li>内<ol><li>深</li></ol></li></ul>");
        let lis = find(&dom, "li");
        let lone = declarations(&dom, lis[0]);
        assert_eq!(lone.len(), 1);
        assert_eq!(lone[0].3, "inside");
        let inner = declarations(&dom, lis[1]);
        assert!(inner.iter().any(|d| d.3 == "inherit" && d.0 == (0, 0, 2)));
        let ol = find(&dom, "ol")[0];
        let nested = declarations(&dom, ol);
        // 两条同特异性，后出现的 unset（inherit）胜出。
        assert_eq!(
            nested.iter().max_by_key(|d| (d.0, d.1)).unwrap().3,
            "inherit"
        );
    }

    #[test]
    fn image_align_is_case_insensitive() {
        let dom = DomTree::parse(r#"<img align="LEFT"><img align="Right"><img align="middle">"#);
        let imgs = find(&dom, "img");
        assert_eq!(declarations(&dom, imgs[0])[0].2, "margin-right");
        assert_eq!(declarations(&dom, imgs[1])[0].2, "margin-left");
        assert!(declarations(&dom, imgs[2]).is_empty());
    }
}
