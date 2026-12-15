//! 行内盒的 `box-decoration-break: clone`（CSS Fragmentation 3 §5.4），对齐 Blink：
//!
//! - **断行**（`LineBreaker::RecalcClonedBoxDecorations`）：续行开头仍开着的 clone 行内盒，
//!   其行内起始侧的外边距、边框与内边距（`ComputeOpenTagResult`）计入行首位置，占用本行的可用宽度。
//!   行内结束侧不参与断行：减去结束侧的 `BoxDecorationBreakCloneLineBreaking` 在 Chrome 158 里
//!   只是测试特性（`status: "test"`），稳定版不启用。
//! - **排版**（`InlineLayoutStateStack::OnBeginPlaceItems` / `OnEndPlaceItems`）：续行上的盒片段有
//!   起始边，在行尾断开的盒片段有结束边。两侧的盒边都占行内空间（行宽另加结束侧，影响 `text-align`），
//!   片段矩形包含两侧的边框与内边距。
//! - **绘制**（`InlineBoxFragmentPainter`）：每个片段各按完整的盒绘制背景、渐变、圆角、边框与阴影，
//!   不像 `slice` 那样把各行接回一条装饰带再裁剪。
//!
//! 引擎里行内盒的水平盒边挂在首尾行内项上（`InlineItem::edges`），这里给续行的首项、断开行的
//! 末项补上 clone 盒的盒边，后续的排版、片段矩形与 bidi 重排都按普通盒边处理。竖排的行内盒边
//! 不占行进（引擎的竖排行内排版不计盒边），竖排只按片段绘制完整的盒。
use super::{
    BoxScale, ComputedStyle, Direction, Display, InlineEdge, InlineItem, LayoutContext, NodeId,
    Rect, Scene,
};
use crate::style::BoxDecorationBreak;

/// 行内起始侧（逻辑）对应的物理边：`direction: ltr` 时为左（3），rtl 时为右（1）。
fn start_side(style: &ComputedStyle) -> usize {
    if style.direction == Direction::Ltr {
        3
    } else {
        1
    }
}

/// 行内结束侧对应的物理边。
fn end_side(style: &ComputedStyle) -> usize {
    if style.direction == Direction::Ltr {
        1
    } else {
        3
    }
}

/// 某一侧的外边距、边框与内边距之和（Blink `ComputeOpenTagResult` / `ComputeInlineEndSize`）。
fn edge_advance(style: &ComputedStyle, side: usize) -> f64 {
    style.margin[side] + style.padding[side] + style.border_width[side]
}

impl LayoutContext<'_> {
    /// 从 `owner` 起向上到 `container`（不含）为止的 clone 行内盒，由内向外。
    fn cloned_inline_ancestors(&self, owner: NodeId, container: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut current = Some(owner);
        while let Some(id) = current {
            if id == container {
                break;
            }
            if let Some(style) = self.styles.get(&id) {
                if style.display == Display::Inline
                    && style.columns.decoration == BoxDecorationBreak::Clone
                {
                    out.push(id);
                }
            }
            current = self.dom.node(id).parent;
        }
        out
    }

    /// 行内项是否在元素 `elem` 之内（沿所属元素向上找，到 `container` 为止）。
    pub(super) fn item_inside(&self, item: &InlineItem, elem: NodeId, container: NodeId) -> bool {
        let mut current = Some(item.owner_elem);
        while let Some(id) = current {
            if id == elem {
                return true;
            }
            if id == container {
                return false;
            }
            current = self.dom.node(id).parent;
        }
        false
    }

    /// 从第 `at` 个行内项开始的续行上，仍开着的 clone 行内盒的起始边之和。
    /// 盒的行内项在逻辑顺序上连续，所以前一项也在盒内时盒在前一行就已开始。
    pub(super) fn cloned_start_size(
        &self,
        container: NodeId,
        items: &[InlineItem],
        at: usize,
    ) -> f64 {
        if at == 0 || at >= items.len() {
            return 0.;
        }
        self.cloned_inline_ancestors(items[at].owner_elem, container)
            .into_iter()
            .filter(|&e| self.item_inside(&items[at - 1], e, container))
            .map(|e| edge_advance(&self.styles[&e], start_side(&self.styles[&e])))
            .sum()
    }

    /// 给一行（`line` 是该行在 `items` 里的范围，`line_items` 是去掉行尾空白并合并字素簇后的
    /// 行内项）补上 clone 行内盒在断开处的盒边：在本行之前已开始的盒，首项补起始边；在本行之后
    /// 仍继续的盒，末项补结束边。没有需要补的盒边时返回 `None`。
    pub(super) fn clone_line_edges(
        &self,
        container: NodeId,
        items: &[InlineItem],
        line: std::ops::Range<usize>,
        line_items: &[InlineItem],
    ) -> Option<Vec<InlineItem>> {
        let (first, last) = (line_items.first()?, line_items.last()?);
        let mut starts = Vec::new();
        if line.start > 0 {
            for e in self.cloned_inline_ancestors(first.owner_elem, container) {
                if self.item_inside(&items[line.start - 1], e, container) {
                    let style = &self.styles[&e];
                    starts.push(InlineEdge {
                        elem: e,
                        side: start_side(style),
                        advance: edge_advance(style, start_side(style)),
                    });
                }
            }
        }
        let mut ends = Vec::new();
        if let Some(next) = items.get(line.end) {
            for e in self.cloned_inline_ancestors(last.owner_elem, container) {
                if self.item_inside(next, e, container) {
                    let style = &self.styles[&e];
                    ends.push(InlineEdge {
                        elem: e,
                        side: end_side(style),
                        advance: edge_advance(style, end_side(style)),
                    });
                }
            }
        }
        if starts.is_empty() && ends.is_empty() {
            return None;
        }
        let mut out = line_items.to_vec();
        out[0].edges.extend(starts);
        let tail = out.len() - 1;
        out[tail].edges.extend(ends);
        Some(out)
    }

    /// `clone` 的行内盒片段：每段各是完整的盒（Blink 对 clone 不按 image strip 接回，
    /// `SidesToInclude` 包含全部四边）。绘制顺序同单个盒：外阴影、背景、渐变、内阴影、边框。
    pub(super) fn paint_cloned_parts(
        style: &ComputedStyle,
        scene: &mut Scene,
        scale: BoxScale,
        parts: &[Rect],
        viewport: [f64; 2],
    ) {
        for &part in parts {
            let radii = scale.radii(style, part);
            crate::style::shadow::enqueue(scene, style, part, false);
            if style.background_color[3] != 0 {
                let source = style.background_paint_color().source;
                scene.background_item_source(
                    part,
                    radii,
                    style.background_color,
                    source,
                    scale.active,
                );
            }
            crate::style::gradient::enqueue(scene, style, part, radii, scale.active, viewport);
            crate::style::shadow::enqueue(scene, style, part, true);
            let widths = scale.widths(style.border_width);
            if widths.iter().any(|&v| v > 0.) {
                let start = scene.commands.len();
                scene.border_item(
                    part,
                    radii,
                    widths,
                    scale.edges(style.border_edges()),
                    scale.active,
                );
                scene.fill_paint_sources(start, &style.border_source_table());
            }
        }
    }
}
