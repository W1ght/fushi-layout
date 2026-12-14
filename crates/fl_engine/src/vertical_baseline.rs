//! 竖排盒的首末基线查询（Blink `LogicalBoxFragment::FirstBaseline / LastBaseline`）。
//!
//! 竖排（引擎尚未支持 `text-orientation: sideways`）的字体基线按 Blink
//! `ComputedStyle::GetFontBaseline` 取 central：每列 em 盒的中线。行内排版与竖排弹性布局把本盒的
//! (首, 末) 基线写进 `LayoutContext::vertical_baselines`（距边框盒块起点的物理 x 距离）；块级子盒
//! 容器不存值，查询时按文档顺序取第一个（末基线取最后一个）有基线的流内块级子盒并换算偏移。
use super::*;

impl LayoutContext<'_> {
    /// 竖排盒的首基线：距 `id` 边框盒块起点（vertical-rl 为右缘、vertical-lr 为左缘）的物理 x 距离。
    /// 须在盒已排版、`box_rects` 已写入后调用。`wm` 是读取基线所用的书写模式：与盒自身书写模式
    /// 不同（或不是竖排）时返回 `None`，由调用方合成（Blink `IsWritingModeEqual`）。
    pub(super) fn vertical_first_baseline(&self, id: NodeId, wm: WritingMode) -> Option<f64> {
        self.vertical_baseline_of(id, wm, false)
    }

    /// 竖排盒的末基线，语义同 [`Self::vertical_first_baseline`]。
    pub(super) fn vertical_last_baseline(&self, id: NodeId, wm: WritingMode) -> Option<f64> {
        self.vertical_baseline_of(id, wm, true)
    }

    fn vertical_baseline_of(&self, id: NodeId, wm: WritingMode, last: bool) -> Option<f64> {
        if !wm.is_vertical() || !matches!(self.dom.node(id).kind, NodeKind::Element { .. }) {
            return None;
        }
        let style = self.style(id);
        if style.writing_mode != wm || style.display == Display::None {
            return None;
        }
        if let Some(&(first, last_b)) = self.vertical_baselines.get(&id) {
            return Some(if last { last_b } else { first });
        }
        let rect = *self.box_rects.get(&id)?;
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        let pick = |c: NodeId| -> Option<f64> {
            if !matches!(self.dom.node(c).kind, NodeKind::Element { .. }) {
                return None;
            }
            let cs = self.style(c);
            if cs.float != FloatSide::None
                || !matches!(
                    cs.display,
                    Display::Block | Display::ListItem | Display::Flex
                )
            {
                return None;
            }
            let cr = *self.box_rects.get(&c)?;
            let b = self.vertical_baseline_of(c, wm, last)?;
            // 子盒块起点相对本盒块起点的偏移。
            let offset = if wm == WritingMode::VerticalLr {
                cr.x - rect.x
            } else {
                (rect.x + rect.width) - (cr.x + cr.width)
            };
            Some(offset + b)
        };
        if last {
            children.iter().rev().find_map(|&c| pick(c))
        } else {
            children.iter().find_map(|&c| pick(c))
        }
    }
}
