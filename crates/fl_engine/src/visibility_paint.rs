//! 绘制时的可见性判断（CSS Display 3 §4 `visibility`，对照 Blink `BoxFragmentPainter`）。
//!
//! - `visibility` 不是 `visible` 的元素不绘制自身的背景、边框、阴影、列表标记、替换内容与文字，
//!   但子树照常遍历：后代可以用 `visibility: visible` 重新显示。
//! - 因排版而隐藏的盒（Blink `IsHiddenDueToLayout`，见 table_collapse.rs）整棵子树都不绘制，
//!   由 `paint_node` 直接跳过。

use super::{LayoutContext, NodeId};

impl LayoutContext<'_> {
    /// 元素自身的盒面（背景、边框、阴影）是否绘制。
    pub(super) fn surface_paints(&self, id: NodeId) -> bool {
        !self.hidden_by_layout.contains(&id)
            && self.styles.get(&id).is_none_or(|s| s.visibility.paints())
    }

    /// 文本节点的可见性取其父元素的计算值（文本继承父元素的 `visibility`）。
    pub(super) fn text_paints(&self, text: NodeId) -> bool {
        self.dom
            .node(text)
            .parent
            .and_then(|p| self.styles.get(&p))
            .is_none_or(|s| s.visibility.paints())
    }
}
