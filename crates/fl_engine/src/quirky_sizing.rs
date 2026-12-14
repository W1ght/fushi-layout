//! 完整 quirks 模式（`Document::InQuirksMode()`）下块轴尺寸的三个 quirk：
//!
//! 1. body / html 填满视口（Quirks Mode Standard §3.6 “The body element fills the html element
//!    quirk”）。Blink `BlockNode::IsQuirkyAndFillsViewport`：html 或 body，非绝对定位、非浮动、
//!    非行内级。`CalculateDefaultBlockSize` 给它们一个确定的默认块尺寸（可用块尺寸减自身外边距），
//!    百分比按它解析；`ClampIntrinsicBlockSize` 让 `height: auto` 时的块尺寸至少为可用块尺寸减
//!    外边距和（body 用 `CalculateQuirkyBodyMarginBlockSum`，计入与子盒折叠后的外边距）。
//! 2. 百分比高度计算（Quirks Mode Standard §3.5 “The percentage height calculation quirk”）。
//!    Blink `BlockNode::UseParentPercentageResolutionBlockSizeForChildren` /
//!    `AdjustChildPercentageSize`：`height: auto` 的普通块把父级的百分比解析尺寸原样传给子盒；
//!    替换元素、表格单元格、绝对定位、弹性 / 网格容器不传；表格单元格的子盒也不适用
//!    （`CalculateChildPercentageSize` 的 `IsTableCellChild`）。
//! 3. 替换元素的 min / max 块尺寸（length_utils.cc `ComputeReplacedSize`）：quirks 下非绝对定位的
//!    替换元素用可用块尺寸（不经第 2 条穿透）解析 `min-height` / `max-height` 的百分比。

use super::{LayoutContext, MarginStrut};
use crate::dom::NodeId;
use crate::style::{Display, FloatSide, LengthOrAuto, TableRole};

impl LayoutContext<'_> {
    /// Blink `BlockNode::IsQuirkyAndFillsViewport`。
    pub(super) fn is_quirky_and_fills_viewport(&self, id: NodeId) -> bool {
        if !self.mode.in_quirks() || self.is_out_of_flow(id) {
            return false;
        }
        let style = self.style(id);
        if style.float != FloatSide::None {
            return false;
        }
        // 行内级：Blink `IsInlineLevel`。
        if matches!(
            style.display,
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::Ruby
        ) {
            return false;
        }
        self.is_document_element(id) || self.is_document_body(id)
    }

    /// Blink `CalculateDefaultBlockSize` 去掉边框与内边距：填满视口的 html / body 的确定内容高度。
    /// 可用块尺寸取其包含块的确定高度（html 为初始包含块，body 为 html 的内容高度）。
    pub(super) fn quirky_default_content_height(&self, id: NodeId) -> Option<f64> {
        if !self.is_quirky_and_fills_viewport(id) {
            return None;
        }
        let available = self.containing_block_definite_height(id)?;
        let style = self.style(id);
        let vp =
            style.padding[0] + style.padding[2] + style.border_width[0] + style.border_width[2];
        let border_box = (available - style.margin[0] - style.margin[2])
            .max(0.)
            .max(vp);
        Some(border_box - vp)
    }

    /// `height: auto` 的父盒 `parent` 留给子盒的百分比解析高度（标准模式为不确定）。
    ///
    /// quirks 下：填满视口的 html / body 有确定默认高度；其余普通块按
    /// `UseParentPercentageResolutionBlockSizeForChildren` 把自己的百分比解析高度传下去。
    pub(super) fn quirky_auto_height_percentage_base(&self, parent: NodeId) -> Option<f64> {
        if !self.mode.in_quirks() {
            return None;
        }
        if self.is_quirky_and_fills_viewport(parent) {
            return self.quirky_default_content_height(parent);
        }
        if !self.uses_parent_percentage_resolution_for_children(parent) {
            return None;
        }
        self.containing_block_definite_height(parent)
    }

    /// Blink `UseParentPercentageResolutionBlockSizeForChildren` 的非匿名分支（调用方已保证
    /// quirks 与 `height: auto`）。只有块容器（`LayoutBlock`）参与；表格单元格的子盒
    /// 由 `IsTableCellChild` 排除，与单元格本身不传等价。
    fn uses_parent_percentage_resolution_for_children(&self, parent: NodeId) -> bool {
        if self.dom.tag_name(parent).is_none() {
            return false;
        }
        let style = self.style(parent);
        if style.height != LengthOrAuto::Auto
            || crate::images::is_replaced(self.dom.tag_name(parent))
            || style.table.role == TableRole::Cell
            || self.is_out_of_flow(parent)
            || style.grid.active
            || matches!(style.display, Display::Flex | Display::InlineFlex)
        {
            return false;
        }
        // 行内盒不是 LayoutBlock；引擎按 DOM 父节点找包含块，行内父盒同样按 Blink 的块祖先穿透。
        matches!(
            style.display,
            Display::Block | Display::ListItem | Display::InlineBlock | Display::Inline
        )
    }

    /// Blink `ClampIntrinsicBlockSize` 的「填满视口」部分：`height: auto` 的 html / body 内容高度
    /// 至少为可用块尺寸减外边距和再减边框与内边距。
    ///
    /// - `box_y` / `avail_y`：本盒边框盒顶边与外边距起点，差值即折叠后的块起始外边距；
    /// - `margin_bottom`：本盒向外传出的块结束外边距（已与末子盒折叠）。
    ///
    /// 建立独立格式化上下文时（html，或 `overflow` 非 visible 的 body）外边距不与子盒折叠，
    /// 直接取自身上下外边距之和（`ComputeMarginsForSelf`）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn quirky_fill_viewport_content_height(
        &self,
        id: NodeId,
        content_height: f64,
        vp: f64,
        is_bfc_root: bool,
        box_y: f64,
        avail_y: f64,
        margin_bottom: MarginStrut,
    ) -> f64 {
        if !self.is_quirky_and_fills_viewport(id) || self.style(id).height != LengthOrAuto::Auto {
            return content_height;
        }
        let Some(available) = self.containing_block_definite_height(id) else {
            return content_height;
        };
        let style = self.style(id);
        let margin_sum = if is_bfc_root || !self.is_document_body(id) {
            style.margin[0] + style.margin[2]
        } else {
            // `CalculateQuirkyBodyMarginBlockSum`。
            (box_y - avail_y) + margin_bottom.value()
        };
        content_height.max((available - margin_sum).max(0.) - vp)
    }

    /// quirks 下非绝对定位替换元素解析 `min-height` / `max-height` 百分比的基准：可用块尺寸，
    /// 即父盒自身的确定内容高度，不经百分比高度 quirk 的穿透。`cb_h` 是常规的百分比解析高度。
    pub(super) fn replaced_min_max_percentage_base(
        &self,
        id: NodeId,
        cb_h: Option<f64>,
    ) -> Option<f64> {
        if !self.mode.in_quirks() || self.is_out_of_flow(id) {
            return cb_h;
        }
        let Some(parent) = self.dom.node(id).parent else {
            return cb_h;
        };
        if self.dom.tag_name(parent).is_none()
            || self.height_override.contains_key(&parent)
            || self.style(parent).height != LengthOrAuto::Auto
        {
            return cb_h;
        }
        self.quirky_default_content_height(parent)
    }

    /// 文档元素（`<html>` 根）。
    fn is_document_element(&self, id: NodeId) -> bool {
        self.dom.tag_name(id) == Some("html")
            && self
                .dom
                .node(id)
                .parent
                .is_some_and(|p| self.dom.tag_name(p).is_none())
    }

    /// Blink `IsBody`：文档元素的第一个 `<body>` 子元素（`Document::body()`）。
    fn is_document_body(&self, id: NodeId) -> bool {
        if self.dom.tag_name(id) != Some("body") {
            return false;
        }
        let Some(parent) = self.dom.node(id).parent else {
            return false;
        };
        self.is_document_element(parent)
            && self
                .dom
                .node(parent)
                .children
                .iter()
                .copied()
                .find(|&c| self.dom.tag_name(c) == Some("body"))
                == Some(id)
    }
}
