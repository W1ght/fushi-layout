//! 列表框式 select（`multiple` 或 `size > 1`，HTML「list box」呈现），按 Chromium 158 Linux 对齐：
//! - 宿主与选项的 UA 样式：html.css 中 `select:-internal-list-box` 一组规则在
//!   `appearance: auto` 下取 `-internal-auto-base()` 的第一个值（自定义 select 的 base 外观未启用）。
//! - 影子结构：`ListBoxSelectType::ManuallyAssignSlots` 只把 option / optgroup / hr / span / div
//!   子节点分配进插槽，其余子节点不渲染；optgroup 的标签是影子里的
//!   `::-internal-optgroup-label`（`HTMLOptGroupElement::DidAddUserAgentShadowRoot`）；option
//!   只渲染 `DisplayLabel()`（`::-internal-option-label-container`）。
//! - 块向固有尺寸：`LayoutBox::DefaultIntrinsicContentBlockSize` 的
//!   `ListBoxItemBlockSize × ListBoxSize − 滚动条`。参考端以 `--hide-scrollbars` 运行
//!   （`PaintLayerScrollableArea::ComputeScrollbarExistence` 不建滚动条），滚动条厚度为 0，
//!   列表框也不绘制滚动条、不预留滚动条槽。
//! - 外观：`ThemePainter` 对 kListbox 返回 true，背景与边框按 CSS 绘制（圆角 2px）。
use super::super::{ComputedStyle, Display, DomTree, LineHeight, MinSize, NodeId, NodeKind};
use super::{
    hide_children, non_negative, option_disabled, option_label, push_element, push_text, Kind,
    Styles,
};
use crate::fonts::FontMetrics;

/// `kDefaultListBoxSize`：没有合法 `size` 时显示 4 行。
const DEFAULT_SIZE: u32 = 4;

/// 宿主 select 的 UA 声明（`select` 与 `select:-internal-list-box`）。
pub(super) fn host_declarations(
    dark: bool,
    disabled: bool,
    push: &mut impl FnMut(&'static str, &'static str),
) {
    push("box-sizing", "border-box");
    push("white-space", "nowrap");
    push("color", if dark { "#ffffff" } else { "#000000" });
    push("background-color", if dark { "#3b3b3b" } else { "#ffffff" });
    push(
        "border",
        if dark {
            "1px solid #858585"
        } else {
            "1px solid #767676"
        },
    );
    push("border-radius", "2px");
    // overflow-inline: hidden；overflow-block: scroll（横排下分别是 x / y）。
    push("overflow-x", "hidden");
    push("overflow-y", "scroll");
    push("vertical-align", "text-bottom");
    if disabled {
        push("opacity", "0.7");
        push("color", if dark { "#aaaaaa" } else { "#808080" });
        push("border-color", "rgba(118, 118, 118, 0.3)");
    }
}

/// 元素所属的列表框（option / hr 可经一层 optgroup）。
fn owner_list_box(dom: &DomTree, id: NodeId) -> Option<NodeId> {
    let mut parent = dom.node(id).parent?;
    if dom.tag_name(id) != Some("optgroup") && dom.tag_name(parent) == Some("optgroup") {
        parent = dom.node(parent).parent?;
    }
    (dom.tag_name(parent) == Some("select") && Kind::of(dom, parent) == Some(Kind::ListBox))
        .then_some(parent)
}

/// 列表框里的 option 是否被选中：`multiple` 时每个带 `selected` 的选项都选中；单选列表框
/// （`size > 1`）只有最后一个带 `selected` 的选项选中，且不自动选中第一项
/// （HTML「selectedness setting algorithm」只对显示尺寸为 1 的单选 select 补选）。
pub(super) fn option_checked(dom: &DomTree, select: NodeId, option: NodeId) -> bool {
    if dom.attr(select, "multiple").is_some() {
        return dom.attr(option, "selected").is_some();
    }
    super::options(dom, select)
        .into_iter()
        .rev()
        .find(|&o| dom.attr(o, "selected").is_some())
        == Some(option)
}

/// 列表框内 option / optgroup / hr 的 UA 声明（只依赖配色的规则；与配色无关的 option、optgroup
/// 通用规则在 style.rs 的 UA 样式表里）。不在列表框里时返回空。
pub(crate) fn item_declarations(
    dom: &DomTree,
    id: NodeId,
    dark: bool,
) -> Vec<(bool, &'static str, &'static str)> {
    let mut out = Vec::new();
    let Some(tag) = dom.tag_name(id) else {
        return out;
    };
    if !matches!(tag, "option" | "optgroup" | "hr") {
        return out;
    }
    let Some(select) = owner_list_box(dom, id) else {
        return out;
    };
    let select_disabled =
        dom.attr(select, "disabled").is_some() || super::button::disabled(dom, select);
    let gray = if dark { "#aaaaaa" } else { "#808080" };
    match tag {
        "hr" => {
            // `select:-internal-list-box hr`：无边框，上方留 0.5em。
            out.push((false, "border-style", "none"));
            out.push((false, "margin-top", "0.5em"));
            out.push((false, "margin-bottom", "0"));
        }
        "optgroup" => {
            out.push((true, "line-height", "normal"));
            if select_disabled || dom.attr(id, "disabled").is_some() {
                out.push((false, "color", gray));
            }
        }
        _ => {
            out.push((true, "line-height", "normal"));
            let disabled = select_disabled || option_disabled(dom, id);
            if option_checked(dom, select, id) {
                // 未聚焦的列表框：选中项底色 light-dark(#cecece, #545454)，文字 light-dark(#101010, #fff)；
                // 禁用时文字改为 light-dark(gray, #aaa)。
                out.push((
                    false,
                    "background-color",
                    if dark { "#545454" } else { "#cecece" },
                ));
                out.push((
                    false,
                    "color",
                    match (disabled, dark) {
                        (true, _) => gray,
                        (false, true) => "#ffffff",
                        (false, false) => "#101010",
                    },
                ));
            } else if disabled {
                out.push((false, "color", gray));
            }
        }
    }
    out
}

/// 能进入列表框插槽的子节点（`CanAssignToSelectSlot` 与 `CanAssignToCustomizableSelectSlot`）。
fn slotted(dom: &DomTree, id: NodeId) -> bool {
    matches!(
        dom.tag_name(id),
        Some("option" | "optgroup" | "hr" | "span" | "div")
    )
}

/// option 只渲染 `DisplayLabel()`：真实子节点移入不显示的容器，换成一段标签文字。
fn relabel(tree: &mut DomTree, computed: &mut Styles, source: &Styles, option: NodeId) {
    let Some(style) = source.get(&option) else {
        return;
    };
    let label = option_label(tree, option);
    let children = std::mem::take(&mut tree.nodes[option].children);
    push_text(tree, option, label);
    let style = style.clone();
    hide_children(tree, computed, option, &style, children);
}

/// `::-internal-optgroup-label`：块级，`padding: 0 2px 1px`，`min-height: 1.2em`，字重继承 optgroup。
fn group_label(tree: &mut DomTree, computed: &mut Styles, group: NodeId, style: &ComputedStyle) {
    let text = tree.attr(group, "label").unwrap_or("").to_owned();
    let label = push_element(tree, group, "::-internal-optgroup-label");
    // 移到 optgroup 的第一个子节点（影子根里标签排在插槽之前）。
    let children = &mut tree.nodes[group].children;
    children.pop();
    children.insert(0, label);
    let mut s = ComputedStyle::inherit_from(style);
    // 作者用 legend 代替 label 属性时不渲染标签（`UpdateGroupLabel`）。
    let has_legend = tree.nodes[group]
        .children
        .iter()
        .any(|&c| tree.tag_name(c) == Some("legend"));
    s.display = if has_legend {
        Display::None
    } else {
        Display::Block
    };
    s.padding = [0., 2., 1., 2.];
    s.min_height = MinSize::Px(crate::text::floor_layout_unit(style.font_size * 1.2));
    computed.insert(label, s);
    push_text(tree, label, text);
}

/// 建立列表框的扁平树：未分配进插槽的子节点不渲染，option 换成标签文字，optgroup 前置标签。
pub(super) fn expand(
    tree: &mut DomTree,
    computed: &mut Styles,
    source: &Styles,
    id: NodeId,
    style: &ComputedStyle,
) {
    let children = std::mem::take(&mut tree.nodes[id].children);
    let dom: &DomTree = tree;
    let (kept, dropped): (Vec<NodeId>, Vec<NodeId>) =
        children.into_iter().partition(|&c| slotted(dom, c));
    tree.nodes[id].children = kept.clone();
    hide_children(tree, computed, id, style, dropped);
    for c in kept {
        let tag = tree.tag_name(c).map(str::to_owned);
        match tag.as_deref() {
            Some("option") => relabel(tree, computed, source, c),
            Some("optgroup") => {
                let Some(group_style) = source.get(&c).cloned() else {
                    continue;
                };
                let options: Vec<NodeId> = tree.nodes[c]
                    .children
                    .iter()
                    .copied()
                    .filter(|&o| tree.tag_name(o) == Some("option"))
                    .collect();
                for o in options {
                    relabel(tree, computed, source, o);
                }
                group_label(tree, computed, c, &group_style);
            }
            _ => {}
        }
    }
}

/// 选项行高（`ListBoxItemBlockSize`）乘以显示行数。选项是 `display: block`、`line-height: normal`
/// （`!important`）、`padding-block-end: 1px`、`min-block-size: 1.2em` 的块；Blink 取各项实际高度的
/// 最大值，这里按宿主字体换算同一结果。没有选项时取 `ListBoxDefaultItemHeight`（字体高度加 1）。
pub(super) fn block_size(
    dom: &DomTree,
    id: NodeId,
    style: &ComputedStyle,
    metrics: FontMetrics,
    line_height: &dyn Fn(LineHeight) -> f64,
) -> f64 {
    let rows = dom
        .attr(id, "size")
        .and_then(non_negative)
        .filter(|v| *v >= 1)
        .unwrap_or(DEFAULT_SIZE);
    let has_items = dom.node(id).children.iter().any(|&c| {
        matches!(&dom.node(c).kind, NodeKind::Element { .. })
            && matches!(dom.tag_name(c), Some("option" | "optgroup" | "hr"))
    });
    let item = if has_items {
        let min = crate::text::floor_layout_unit(style.font_size * 1.2);
        line_height(LineHeight::Normal).max(min) + 1.
    } else {
        (metrics.ascent + metrics.descent).round() + 1.
    };
    item * f64::from(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(dom: &DomTree, tag: &str, nth: usize) -> NodeId {
        dom.nodes
            .iter()
            .filter(|n| dom.tag_name(n.id) == Some(tag))
            .nth(nth)
            .unwrap()
            .id
    }

    #[test]
    fn multiple_select_is_list_box_and_keeps_every_selected_option() {
        let d = DomTree::parse(
            "<select multiple><option selected>a<option>b<option selected>c</select>",
        );
        let s = find(&d, "select", 0);
        assert_eq!(Kind::of(&d, s), Some(Kind::ListBox));
        assert!(option_checked(&d, s, find(&d, "option", 0)));
        assert!(!option_checked(&d, s, find(&d, "option", 1)));
        assert!(option_checked(&d, s, find(&d, "option", 2)));
    }

    #[test]
    fn single_list_box_selects_only_last_and_never_defaults() {
        let d =
            DomTree::parse("<select size=3><option selected>a<option selected>b<option>c</select>");
        let s = find(&d, "select", 0);
        assert!(!option_checked(&d, s, find(&d, "option", 0)));
        assert!(option_checked(&d, s, find(&d, "option", 1)));
        let d = DomTree::parse("<select size=3><option>a<option>b</select>");
        let s = find(&d, "select", 0);
        assert!(!option_checked(&d, s, find(&d, "option", 0)));
    }

    #[test]
    fn option_declarations_only_inside_list_box() {
        let d = DomTree::parse(
            "<select size=4><optgroup label=g><option selected>a</optgroup></select>\
             <select><option selected>b</select>",
        );
        let in_box = item_declarations(&d, find(&d, "option", 0), false);
        assert!(in_box.contains(&(false, "background-color", "#cecece")));
        assert!(in_box.contains(&(true, "line-height", "normal")));
        assert!(item_declarations(&d, find(&d, "option", 1), false).is_empty());
    }
}
