//! 行高计算 quirk（Quirks Mode Standard §3.3 “The line height calculation quirk”）。
//!
//! Blink 对照：`LogicalLineBuilder` 的 `quirks_mode_` 分支与
//! `InlineLayoutStateStack::OnBeginPlaceItems` 的 `LineHeightMode::kQuirk`。只在
//! `Document::InLineHeightQuirksMode()`（quirks 与 limited-quirks）下生效：
//!
//! - 根行盒不预先放支柱（strut）。行里放了根盒直属的文字（`EnsureTextMetrics`）、
//!   控制项（`<br>`，且所在盒尚无度量时）、列表标记，或行样式是 `display: list-item`
//!   时才计入根盒的字体度量；
//! - 行内盒的开 / 闭标签是 `IsEmptyItem`（行内方向没有边框与内边距；quirks 下外边距
//!   不算，见 `IsInlineBoxStartEmpty`）时不计入自身支柱，只有放入文字时才计入；
//!   非空的开 / 闭标签落在本行时补上；
//! - 整行都没有度量（`metrics.IsEmpty()`）时按 `FontHeight()`（上下均为 0）处理。
//!
//! 结果：只含 `<img>` 等原子盒的行，行高就是原子盒自身高度，图片下方没有基线以下的空隙。
//!
//! 标准模式下 [`LineStruts`] 退化为原来的「每个祖先行内盒与根盒都放支柱」。

use std::collections::BTreeSet;

use super::{InlineItem, LayoutContext, VExtent};
use crate::dom::NodeId;
use crate::style::{ComputedStyle, Display};

/// Blink `FontHeight::Empty()`：尚无任何度量。与任何度量合并都取对方。
pub(super) const EMPTY_EXTENT: VExtent = VExtent {
    ascent: f64::NEG_INFINITY,
    descent: f64::NEG_INFINITY,
};

/// 行内某项向行盒提供度量的方式（对应 Blink 放置该项时调用的度量入口）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StrutSource {
    /// 文字（含 Ruby 基文、纵中横、连字符）：`EnsureTextMetrics` 计入所在最内层盒的支柱。
    Text,
    /// 控制项（`<br>`、保留的换行）：所在盒还没有度量时才计入其支柱（`PlaceControlItem`）。
    Control,
    /// 原子行内盒：自身度量另算，不为所在盒放支柱。
    Atomic,
}

/// 一行内支柱的计入状态。
pub(super) struct LineStruts<'l> {
    /// 是否处于行高 quirk（`InLineHeightQuirksMode()`）。
    quirk: bool,
    /// 本行的行内项（用于判断行内盒的非空开 / 闭标签是否落在本行）。
    items: &'l [InlineItem],
    /// 已计入支柱的盒（含根盒 `container`）。
    seen: BTreeSet<NodeId>,
    /// 已有度量的盒（Blink `InlineBoxState::HasMetrics`）。子盒的度量在闭标签处并入父盒，
    /// 所以放入内容时把它到根盒的整条祖先链都记为有度量。
    has_metrics: BTreeSet<NodeId>,
}

impl<'l> LineStruts<'l> {
    pub(super) fn new(quirk: bool, items: &'l [InlineItem]) -> Self {
        Self {
            quirk,
            items,
            seen: BTreeSet::new(),
            has_metrics: BTreeSet::new(),
        }
    }
}

impl LayoutContext<'_> {
    /// 行盒度量的初值：标准模式放根盒支柱（CSS 2.1 §10.8.1），quirk 下为空度量。
    pub(super) fn initial_line_extent(
        &self,
        struts: &mut LineStruts<'_>,
        container_id: NodeId,
        container_style: &ComputedStyle,
    ) -> VExtent {
        if !struts.quirk {
            struts.seen.insert(container_id);
            return self.box_extent(container_style);
        }
        // Blink `CreateLine`：quirks 下列表项的每一行都放根盒支柱。
        if container_style.display == Display::ListItem {
            struts.seen.insert(container_id);
            return self.box_extent(container_style);
        }
        EMPTY_EXTENT
    }

    /// 把行内项 `owner`（所在最内层盒）到根盒之间应计入的支柱并入行盒。
    pub(super) fn unite_item_struts(
        &self,
        struts: &mut LineStruts<'_>,
        owner: NodeId,
        container_id: NodeId,
        container_style: &ComputedStyle,
        source: StrutSource,
        ext: &mut VExtent,
    ) {
        if !struts.quirk {
            self.unite_inline_ancestors(owner, container_id, &mut struts.seen, ext);
            return;
        }
        // 非空的开 / 闭标签落在本行：`HandleOpenTag` 计入、`HandleCloseTag` 补上。
        let mut cur = Some(owner);
        while let Some(e) = cur {
            if e == container_id {
                break;
            }
            if !struts.seen.contains(&e) && self.quirky_edge_on_line(e, struts.items) {
                struts.seen.insert(e);
                ext.unite(self.shifted_strut(e, container_id));
            }
            cur = self.dom.node(e).parent;
        }
        let ensure = match source {
            StrutSource::Text => true,
            StrutSource::Control => !struts.has_metrics.contains(&owner),
            StrutSource::Atomic => false,
        };
        if ensure && struts.seen.insert(owner) {
            ext.unite(if owner == container_id {
                self.box_extent(container_style)
            } else {
                self.shifted_strut(owner, container_id)
            });
        }
        self.mark_has_metrics(struts, owner, container_id);
    }

    /// 列表标记：Blink `PlaceListMarker` 对根行盒 `EnsureTextMetrics`。
    pub(super) fn unite_root_strut(
        &self,
        struts: &mut LineStruts<'_>,
        container_id: NodeId,
        container_style: &ComputedStyle,
        ext: &mut VExtent,
    ) {
        if struts.seen.insert(container_id) {
            ext.unite(self.box_extent(container_style));
        }
        struts.has_metrics.insert(container_id);
    }

    /// 空行内盒的占位原子项（只有行内方向盒边、没有内容的 `display: inline` 元素）在 quirk 下
    /// 是否为 `IsEmptyItem`：行内方向既无边框也无内边距（外边距不算）。
    pub(super) fn is_quirky_empty_inline(&self, struts: &LineStruts<'_>, elem: NodeId) -> bool {
        if !struts.quirk {
            return false;
        }
        let style = self.style(elem);
        style.display == Display::Inline
            && !crate::images::is_replaced(self.dom.tag_name(elem))
            && [1, 3]
                .iter()
                .all(|&side| style.padding[side] == 0. && style.border_width[side] == 0.)
    }

    /// 整行没有任何度量时按 `FontHeight()` 处理（Blink「In quirks mode, metrics is empty if no content」）。
    pub(super) fn finish_line_extent(ext: VExtent) -> VExtent {
        if ext.ascent == f64::NEG_INFINITY || ext.descent == f64::NEG_INFINITY {
            VExtent {
                ascent: 0.,
                descent: 0.,
            }
        } else {
            ext
        }
    }

    /// 竖排列的支柱宽度：标准模式恒为 `line_height`；quirk 下只有列里放了非原子项
    /// （文字、控制项、标记等）或容器是列表项时才计入根盒支柱，否则为 0。
    pub(super) fn vertical_column_strut(
        &self,
        items: &[InlineItem],
        container_style: &ComputedStyle,
        line_height: f64,
    ) -> f64 {
        if !self.mode.in_line_height_quirks()
            || container_style.display == Display::ListItem
            || items
                .iter()
                .any(|it| !matches!(it.payload, super::InlinePayload::Atomic { .. }))
        {
            line_height
        } else {
            0.
        }
    }

    /// 行内盒 `elem` 的支柱，按其在行内的基线偏移平移。
    fn shifted_strut(&self, elem: NodeId, container_id: NodeId) -> VExtent {
        let mut metrics = self.box_extent(self.style(elem));
        let shift = self.inline_shift(elem, container_id, None);
        metrics.ascent += shift;
        metrics.descent -= shift;
        metrics
    }

    /// `elem` 的某个非空（行内方向有边框或内边距）盒边是否落在本行。
    fn quirky_edge_on_line(&self, elem: NodeId, items: &[InlineItem]) -> bool {
        let style = self.style(elem);
        items.iter().flat_map(|it| it.edges.iter()).any(|edge| {
            edge.elem == elem
                && (style.padding[edge.side] != 0. || style.border_width[edge.side] != 0.)
        })
    }

    fn mark_has_metrics(&self, struts: &mut LineStruts<'_>, owner: NodeId, container_id: NodeId) {
        let mut cur = Some(owner);
        while let Some(e) = cur {
            struts.has_metrics.insert(e);
            if e == container_id {
                break;
            }
            cur = self.dom.node(e).parent;
        }
    }
}
