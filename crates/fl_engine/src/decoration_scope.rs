//! 装饰在盒之间的传播（CSS Text Decoration 3 §2.1，Blink `AppliedTextDecorations`
//! 与 `InlinePaintContext` 的装饰盒）。
//!
//! - 装饰由声明它的盒发起，传播到全部流内后代，包括块级后代；后代写 `none` 不能取消。
//! - 原子行内盒（inline-block 等）、浮动、绝对 / 固定定位盒和 ruby 注音（`rt`）
//!   截断传播：它们自己的装饰仍画在其内容上，祖先的装饰不再进入。
//! - 发起盒在当前行内格式化上下文之内时，它就是装饰盒，位置与字体取自它；
//!   发起盒是块容器或更外层的块时，装饰盒为行盒根，即当前块容器（Blink `SetLineBox`）。
//! - 顺序为由外到内，与 Blink 的绘制顺序一致：内层的线后画，覆盖外层。
use crate::dom::{DomTree, NodeId};
use crate::style::{ComputedStyle, Display, FloatSide};
use std::collections::BTreeMap;

/// 一个发起装饰的盒与它对应的装饰盒。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DecoratingBox {
    /// 声明 `text-decoration-line` 的元素，线型、颜色、粗细与偏移取自它。
    pub source: NodeId,
    /// 提供字体与基线的盒：行内发起盒本身，或当前块容器。
    pub frame: NodeId,
}

/// Blink `StopPropagateTextDecorations`。
fn stops_propagation(style: &ComputedStyle) -> bool {
    matches!(
        style.display,
        Display::InlineBlock | Display::InlineFlex | Display::RubyText
    ) || style.float != FloatSide::None
        || style.position.out_of_flow()
}

pub(crate) fn decorates(style: &ComputedStyle) -> bool {
    style.text_underline || style.text_overline || style.text_line_through
}

/// 自 `owner`（文字所属元素）向上收集作用于它的装饰，由外到内排列。
/// `container` 是这段文字所在的块容器。
pub(crate) fn decorating_boxes(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    owner: NodeId,
    container: NodeId,
) -> Vec<DecoratingBox> {
    let mut out = Vec::new();
    let mut inside = true;
    let mut node = owner;
    // DOM 深度有限；计数上限只防御畸形树中的环。
    for _ in 0..4096 {
        let Some(style) = styles.get(&node) else {
            break;
        };
        if decorates(style) {
            out.push(DecoratingBox {
                source: node,
                frame: if inside { node } else { container },
            });
        }
        if node == container {
            inside = false;
        }
        if stops_propagation(style) {
            break;
        }
        let Some(parent) = dom.node(node).parent else {
            break;
        };
        node = parent;
    }
    out.reverse();
    out
}
