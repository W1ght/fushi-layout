//! 元素滚动偏移：脚本写入 `scrollTop` / `scrollLeft` 之后的排版与绘制（CSSOM View §7）。
//!
//! **数据来源**：脚本会话把滚动偏移存在节点的内部状态里（`fl_script::node_state`），交给引擎的
//! 排版快照（序列化文档）在滚动容器上带保留属性 [`SCROLL_OFFSET_ATTR`]，值为 `"x y"`（CSS 像素）。
//! 同步布局（`script_layout.rs`）和最终渲染读的是同一份快照，所以脚本读到的几何与画面一致。
//!
//! **机制**（对齐 Blink `PaintLayerScrollableArea`）：
//! 1. 夹取。`ClampScrollOffsetAfterLayout` 把偏移限制在 `[0, 可滚动溢出 − 滚动视口]` 内。滚动
//!    视口是 padding box。可滚动溢出是 padding box 与以下几项的并集：被滚动后代的边框盒（流内
//!    直接子盒带上块末 / 行末外边距），以及文本，最后再加上容器自身的行末 / 块末内边距（LayoutNG
//!    的 scrollable overflow 规则）。嵌套的裁剪容器只贡献自身边框盒；
//! 2. 平移。Blink 的 ScrollTranslation 节点位于容器自身的 transform 之内、后代的 paint offset
//!    之上。这里在定位完成之后、视觉变换之前，把被滚动的后代（盒、行内片段、文本字素簇、
//!    显示项、旋转面）整体平移 `(−x, −y)`。这样 `fl-tree/1` 转储（即 `getBoundingClientRect`）
//!    与绘制都反映滚动位置；
//! 3. 裁剪。沿用已有的 overflow 裁剪（`finish_paint` 按 padding box 推入 Clip），被滚走的内容
//!    在容器外不可见。
//!
//! 哪些后代随容器滚动：包含块链经过容器的后代。`position: fixed` 的后代不滚动；容器内没有定位
//! 祖先（容器自身也未定位、无变换）的绝对定位后代，其包含块在容器之外，也不滚动。
//!
//! 只处理横排、LTR 的滚动容器（滚动原点在左上）。RTL 与竖排容器的滚动原点在右侧，
//! `scrollLeft` 取负值，暂不接入，偏移被忽略。

use std::collections::BTreeMap;

use super::LayoutContext;
use crate::dom::{NodeId, NodeKind};
use crate::fragments::Rect;
use crate::style::{ComputedStyle, Direction, Display, Overflow, Position, WritingMode};
use crate::text::snap_layout_unit;

/// 排版快照里携带滚动偏移的保留属性。须与 `fl_script::SCROLL_OFFSET_ATTR` 一致。
pub const SCROLL_OFFSET_ATTR: &str = "data-fl-scroll-offset";

/// 解析保留属性的值 `"x y"`；格式不对或不是有限数时为 `None`。
pub(crate) fn parse_offset(raw: &str) -> Option<[f64; 2]> {
    let mut it = raw.split_ascii_whitespace();
    let x: f64 = it.next()?.parse().ok()?;
    let y: f64 = it.next()?.parse().ok()?;
    if it.next().is_some() || !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some([x, y])
}

/// 某一轴是否可滚动（`hidden` 也能被脚本滚动；`visible` / `clip` 不能）。
fn axis_scrollable(o: Overflow) -> bool {
    matches!(o, Overflow::Hidden | Overflow::Scroll | Overflow::Auto)
}

/// 后代是否随容器滚动：`fixed` 不随；绝对定位只在容器内已有包含块（`positioned`）时随。
fn scrolls_with(s: &ComputedStyle, positioned: bool) -> bool {
    match s.position {
        Position::Fixed => false,
        Position::Absolute => positioned,
        _ => true,
    }
}

/// 是否为绝对定位后代建立包含块（已定位或有变换）。
fn establishes_containing_block(s: &ComputedStyle) -> bool {
    s.position != Position::Static || !s.transforms.is_empty()
}

impl LayoutContext<'_> {
    /// 按文档先序（外层容器先）应用所有滚动偏移，返回各容器实际采用的偏移（夹取后，含 0）。
    /// 外层先平移时内层容器与其内容一起移动，内层再相对自身平移，嵌套滚动自然叠加。
    pub(super) fn apply_scroll_offsets(&mut self, root: NodeId) -> BTreeMap<NodeId, [f64; 2]> {
        let mut applied = BTreeMap::new();
        for (id, requested) in self.collect_scrollers(root) {
            let Some(offset) = self.clamp_scroll_offset(id, requested) else {
                continue;
            };
            if offset != [0.0, 0.0] {
                let positioned = establishes_containing_block(self.style(id));
                self.scroll_children(id, -offset[0], -offset[1], positioned);
            }
            applied.insert(id, offset);
        }
        applied
    }

    /// 带保留属性的元素（先序；跳过 `display: none` 子树）。
    fn collect_scrollers(&self, root: NodeId) -> Vec<(NodeId, [f64; 2])> {
        let dom = self.dom;
        let styles = self.styles;
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if !matches!(dom.node(id).kind, NodeKind::Element { .. }) {
                continue;
            }
            if styles.get(&id).map_or(true, |s| s.display == Display::None) {
                continue;
            }
            if let Some(offset) = dom.attr(id, SCROLL_OFFSET_ATTR).and_then(parse_offset) {
                out.push((id, offset));
            }
            stack.extend(dom.node(id).children.iter().rev().copied());
        }
        out
    }

    /// 夹取到可滚动范围；不是滚动容器、没有盒子或不是横排 LTR 时为 `None`。
    fn clamp_scroll_offset(&self, id: NodeId, requested: [f64; 2]) -> Option<[f64; 2]> {
        let style = self.style(id);
        if matches!(style.display, Display::None | Display::Contents)
            || style.direction != Direction::Ltr
            || style.writing_mode != WritingMode::HorizontalTb
        {
            return None;
        }
        let (sx, sy) = (
            axis_scrollable(style.overflow_x),
            axis_scrollable(style.overflow_y),
        );
        if !sx && !sy {
            return None;
        }
        let rect = *self.box_rects.get(&id)?;
        let [bt, br, bb, bl] = style.border_width;
        let client = Rect {
            x: rect.x + bl,
            y: rect.y + bt,
            width: (rect.width - bl - br).max(0.0),
            height: (rect.height - bt - bb).max(0.0),
        };
        let (right, bottom) = self.scrollable_extent(id, client);
        let max_x = (right - (client.x + client.width)).max(0.0);
        let max_y = (bottom - (client.y + client.height)).max(0.0);
        let clamp = |v: f64, max: f64, on: bool| if on { v.max(0.0).min(max) } else { 0.0 };
        Some([
            clamp(requested[0], max_x, sx),
            clamp(requested[1], max_y, sy),
        ])
    }

    /// 可滚动溢出的右、下边（未滚动时的坐标；至少是 padding box）。
    fn scrollable_extent(&self, id: NodeId, client: Rect) -> (f64, f64) {
        let dom = self.dom;
        let styles = self.styles;
        let style = &styles[&id];
        let mut content_r = f64::NEG_INFINITY;
        let mut content_b = f64::NEG_INFINITY;
        let positioned = establishes_containing_block(style);
        // (节点, 容器内是否已有包含块, 是否为流内直接子盒)
        let mut stack: Vec<(NodeId, bool, bool)> = dom
            .node(id)
            .children
            .iter()
            .rev()
            .map(|&c| (c, positioned, true))
            .collect();
        while let Some((n, positioned, direct)) = stack.pop() {
            match &dom.node(n).kind {
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get(&n) {
                        for r in tc.rects.iter().flatten() {
                            content_r = content_r.max(r.x + r.width);
                            content_b = content_b.max(r.y + r.height);
                        }
                    }
                }
                NodeKind::Element { .. } => {
                    let Some(s) = styles.get(&n) else {
                        continue;
                    };
                    if s.display == Display::None || !scrolls_with(s, positioned) {
                        continue;
                    }
                    if s.display != Display::Contents {
                        if let Some(r) = self.box_rects.get(&n) {
                            let (mr, mb) = if direct && !s.position.out_of_flow() {
                                (s.margin[1].max(0.0), s.margin[2].max(0.0))
                            } else {
                                (0.0, 0.0)
                            };
                            content_r = content_r.max(r.x + r.width + mr);
                            content_b = content_b.max(r.y + r.height + mb);
                        }
                        // 嵌套的裁剪容器只贡献自身边框盒。
                        if s.overflow_x.clips() || s.overflow_y.clips() {
                            continue;
                        }
                    }
                    let p = positioned || establishes_containing_block(s);
                    let direct = direct && s.display == Display::Contents;
                    stack.extend(dom.node(n).children.iter().rev().map(|&c| (c, p, direct)));
                }
                _ => {}
            }
        }
        let mut right = client.x + client.width;
        let mut bottom = client.y + client.height;
        if content_r.is_finite() {
            right = right.max(content_r + style.padding[1]);
        }
        if content_b.is_finite() {
            bottom = bottom.max(content_b + style.padding[2]);
        }
        (right, bottom)
    }

    /// 把随容器滚动的后代平移 `(dx, dy)`（只动后代，容器自身的盒、背景与边框不动）。
    fn scroll_children(&mut self, id: NodeId, dx: f64, dy: f64, positioned: bool) {
        let dom = self.dom;
        let styles = self.styles;
        let mut stack: Vec<(NodeId, bool)> = dom
            .node(id)
            .children
            .iter()
            .rev()
            .map(|&c| (c, positioned))
            .collect();
        while let Some((n, positioned)) = stack.pop() {
            match &dom.node(n).kind {
                NodeKind::Text(_) => {
                    self.display_items.transform(n, 1., 1., dx, dy);
                    if let Some(tc) = self.text_clusters.get_mut(&n) {
                        for r in tc.rects.iter_mut().flatten() {
                            r.x = snap_layout_unit(r.x + dx);
                            r.y = snap_layout_unit(r.y + dy);
                        }
                    }
                }
                NodeKind::Element { .. } => {
                    let Some(s) = styles.get(&n) else {
                        continue;
                    };
                    if s.display == Display::None || !scrolls_with(s, positioned) {
                        continue;
                    }
                    self.display_items.transform(n, 1., 1., dx, dy);
                    if s.display != Display::Contents {
                        let shift = |r: &mut Rect| {
                            r.x = snap_layout_unit(r.x + dx);
                            r.y = snap_layout_unit(r.y + dy);
                        };
                        if let Some(parts) = self.tracks.fragments.get_mut(&n) {
                            parts.iter_mut().for_each(shift);
                        }
                        if let Some(r) = self.box_rects.get_mut(&n) {
                            shift(r);
                        }
                        if let Some(r) = self.paint_boxes.get_mut(&n) {
                            shift(r);
                        }
                        if let Some(surface) = self.rotated.get_mut(&n) {
                            surface.transform(1., 1., dx, dy);
                        }
                    }
                    let p = positioned || establishes_containing_block(s);
                    stack.extend(dom.node(n).children.iter().rev().map(|&c| (c, p)));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_parse_strictly() {
        assert_eq!(parse_offset("0 40"), Some([0.0, 40.0]));
        assert_eq!(parse_offset("12.5 3"), Some([12.5, 3.0]));
        assert_eq!(parse_offset("1"), None);
        assert_eq!(parse_offset("1 2 3"), None);
        assert_eq!(parse_offset("NaN 2"), None);
    }
}
