//! 行内格式化上下文的逐行规划：`::first-line` 首行样式、行盒与浮动排除区的逐行避让、首字下沉。
//!
//! 对齐 Blink LayoutNG 的做法：
//! - 首行（`InlineNode` 的 first-line items）用首行样式收集、整形并断行，第二行起用普通样式
//!   从首行断点继续断行（Blink `LineBreaker` 对 `is_first_formatted_line_` 的处理）；
//! - 每一行按其块方向范围在排除空间里取布局机会（`ExclusionSpace::AllLayoutOpportunities`），
//!   行盒与浮动重叠时变窄，越过浮动底边后恢复全宽；放好后若行高使重叠范围变化，按新的
//!   可用宽度重排这一行（`InlineLayoutAlgorithm` 的 opportunity 复测）；
//! - 首字下沉（`initial-letter`）的盒在块布局阶段放置，向本行内格式化上下文提供排除区与
//!   首行下移量（见 initial_letter.rs）。
//!
//! 未命中这些特性的段落仍走一次性断行，行为不变。
use super::floats::Floats;
use super::{
    trim_trailing_spaces, CollapsedMark, ComputedStyle, InlineItem, InlinePayload, LayoutContext,
    LineInfo, NodeId,
};
use crate::dom::NodeKind;
use crate::style::Display;
use std::collections::BTreeMap;

/// 收集完毕、尚未断行的一段行内内容。
pub(super) struct Collected {
    pub(super) items: Vec<InlineItem>,
    pub(super) buf: String,
    pub(super) collapsed: Vec<CollapsedMark>,
}

/// 块布局交给下一个匿名块（行内格式化上下文）的浮动排除区。坐标与 `Floats` 相同：
/// 相对父块内容区，`top` 为该匿名块顶边。
pub(super) struct InlineFloats {
    pub(super) floats: Floats,
    pub(super) top: f64,
    pub(super) width: f64,
}

/// 首行替换：排版首行时按节点替换的样式，以及首行盒自身（背景与装饰线）。
#[derive(Clone)]
pub(super) struct FirstLine {
    pub(super) overlay: BTreeMap<NodeId, ComputedStyle>,
    /// 只有块自身的 `::first-line`（而不是祖先传下来的首行）才绘制首行盒背景。
    pub(super) own_box: bool,
    /// 首行盒样式（`::first-line` 本身），用于背景与装饰线。
    pub(super) pseudo: ComputedStyle,
}

/// 贯穿排版的行级状态。
#[derive(Default)]
pub(super) struct LineState {
    /// 当前生效的样式替换（`LayoutContext::style` 先查这里）。
    pub(super) overlay: BTreeMap<NodeId, ComputedStyle>,
    /// 正在放置首行时的首行盒样式，供装饰线链加入首行盒一层。
    pub(super) paint: Option<(NodeId, ComputedStyle)>,
    /// 下一个行内格式化上下文的浮动排除区（逐行避让）。
    pub(super) inline_floats: Option<InlineFloats>,
    /// 首字下沉使下一个行内格式化上下文的首行下移的量。
    pub(super) initial_letter_adjust: f64,
    /// 首字下沉占据了首行起始处（首行不再另加 text-indent，缩进已含在下沉盒的位置里）。
    pub(super) initial_letter_indent: bool,
}

/// 逐行规划的结果。
pub(super) struct Plan {
    pub(super) collected: Collected,
    pub(super) lines: Vec<LineInfo>,
    /// 每行相对内容区行首的偏移与可用宽度（逻辑方向，LTR 为左偏移）。
    pub(super) slots: Vec<(f64, f64)>,
    pub(super) first_line: Option<FirstLine>,
    /// 首行相对内容区顶边的下移（首字下沉）。
    pub(super) top_shift: f64,
    /// 首行是否计入 text-indent。
    pub(super) indent_first: bool,
}

/// 行内项在不同样式收集结果之间的对应键。
fn item_key(item: &InlineItem) -> (u8, NodeId, usize) {
    match &item.payload {
        InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } => (0, *text_node_id, *cluster_idx),
        InlinePayload::RubyColumn { ruby_elem, .. } => (1, *ruby_elem, 0),
        InlinePayload::TextCombine { elem_id, .. } => (2, *elem_id, 0),
        InlinePayload::ForcedBreak { elem_id, .. } => (3, *elem_id, 0),
        InlinePayload::Atomic { elem_id } => (4, *elem_id, 0),
        InlinePayload::ListMarker { .. } => (5, 0, 0),
    }
}

fn mark_after(mark: &CollapsedMark) -> Option<usize> {
    match mark {
        CollapsedMark::Space { after_item, .. } | CollapsedMark::EmptyInline { after_item, .. } => {
            *after_item
        }
    }
}

fn set_mark_after(mark: &mut CollapsedMark, value: Option<usize>) {
    match mark {
        CollapsedMark::Space { after_item, .. } | CollapsedMark::EmptyInline { after_item, .. } => {
            *after_item = value
        }
    }
}

impl Collected {
    /// 从第 `k` 项起的后缀，缓冲区与折叠标记一并改为相对后缀起点。
    fn suffix(&self, k: usize) -> Collected {
        let base = self.items.get(k).map_or(self.buf.len(), |it| it.buf_start);
        let items = self.items[k..]
            .iter()
            .cloned()
            .map(|mut it| {
                it.buf_start -= base;
                it.buf_end -= base;
                it
            })
            .collect();
        // 落在第 k 项之前的折叠标记（含恰在其前、属于上一行行尾的）留在前缀。
        let collapsed = self
            .collapsed
            .iter()
            .filter(|m| match mark_after(m) {
                Some(a) => a >= k,
                None => k == 0,
            })
            .map(|m| {
                let mut m = *m;
                let after = mark_after(&m).map(|a| a - k);
                set_mark_after(&mut m, after);
                m
            })
            .collect();
        Collected {
            items,
            buf: self.buf[base..].to_owned(),
            collapsed,
        }
    }

    /// 把 `part` 的前 `end` 项（及属于它们的折叠标记）接到末尾。
    fn append(&mut self, part: &Collected, end: usize) {
        let offset = self.items.len();
        let shift = self.buf.len();
        let end_byte = part
            .items
            .get(end)
            .map_or(part.buf.len(), |it| it.buf_start);
        self.buf.push_str(&part.buf[..end_byte]);
        for it in &part.items[..end] {
            let mut it = it.clone();
            it.buf_start += shift;
            it.buf_end += shift;
            self.items.push(it);
        }
        for mark in &part.collapsed {
            let after = mark_after(mark);
            let belongs = match after {
                None => true,
                Some(a) => a < end,
            };
            if belongs {
                let mut m = *mark;
                set_mark_after(
                    &mut m,
                    match after {
                        Some(a) => Some(a + offset),
                        None => offset.checked_sub(1),
                    },
                );
                self.collapsed.push(m);
            }
        }
    }
}

impl LayoutContext<'_> {
    /// 收集行内项并折叠块首尾空白（`layout_inline_children_with_marker` 的第一步）。
    pub(super) fn collect_line_items(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        marker_width: Option<f64>,
    ) -> Collected {
        let mut items: Vec<InlineItem> = Vec::new();
        let mut buf = String::new();
        let mut prev_was_space = true; // CSS Text 3：块首空白折叠。
        if let Some(width) = marker_width {
            buf.push('\u{FFFC}');
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: container_id,
                shaped_text: "\u{FFFC}".to_owned(),
                buf_start: 0,
                buf_end: buf.len(),
                payload: InlinePayload::ListMarker { width },
            });
        }
        let saved_log = self.collapse_log.replace(Vec::new());
        self.collect_inline_children(
            container_id,
            children,
            false,
            &mut items,
            &mut buf,
            &mut prev_was_space,
        );
        let mut collapsed =
            std::mem::replace(&mut self.collapse_log, saved_log).unwrap_or_default();
        // 块尾空白折叠。
        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                buf.truncate(popped.buf_start);
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = popped.payload
                {
                    collapsed.push(CollapsedMark::Space {
                        text_node: text_node_id,
                        cluster_idx,
                        owner: popped.owner_elem,
                        after_item: items.len().checked_sub(1),
                    });
                }
            }
        }
        Collected {
            items,
            buf,
            collapsed,
        }
    }

    /// 首个流内子节点（跳过浮动、绝对定位、display:none 与只含空白的文本）。
    fn first_in_flow(&self, parent: NodeId) -> Option<NodeId> {
        self.dom.node(parent).children.iter().copied().find(|&c| {
            self.participates_in_flow(c)
                && !(matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                    && self.style(c).float != crate::style::FloatSide::None)
        })
    }

    /// CSS Pseudo 4 §2.2 首个格式化行：本行内格式化上下文的首行是否为某个带 `::first-line`
    /// 的祖先块（或自身）的首个格式化行。沿首个流内子盒链向上查找，返回首行替换。
    fn first_line_for(&self, container_id: NodeId, children: &[NodeId]) -> Option<FirstLine> {
        let normal = self.styles.get(&container_id)?;
        // 匿名块只有从容器的首个流内子节点开始时才包含容器的首行。
        let lead = children.iter().copied().find(|&c| {
            self.participates_in_flow(c)
                && !(matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                    && self.style(c).float != crate::style::FloatSide::None)
        });
        if lead.is_some() && lead != self.first_in_flow(container_id) {
            return None;
        }
        let mut node = container_id;
        let owner_line = loop {
            let style = self.styles.get(&node)?;
            if let Some(line) = style.first_line_style() {
                break line;
            }
            // 只有流内块级盒把首行交给父块；行内块、浮动与定位盒自成首行。
            if !matches!(style.display, Display::Block | Display::ListItem)
                || style.float != crate::style::FloatSide::None
                || style.position.out_of_flow()
            {
                return None;
            }
            let parent = self.dom.node(node).parent?;
            let parent_style = self.styles.get(&parent)?;
            if self.first_in_flow(parent) != Some(node)
                || !crate::style::first_letter::can_have_first_line_or_letter(
                    parent_style,
                    self.dom.tag_name(parent),
                )
            {
                return None;
            }
            node = parent;
        };
        let own_box = node == container_id;
        let mut overlay = BTreeMap::new();
        let container_line = if own_box {
            normal.with_first_line(owner_line)
        } else {
            let mut variant = normal.first_line_inherited()?.clone();
            variant.marker_ordinal = normal.marker_ordinal;
            variant
        };
        overlay.insert(container_id, container_line);
        // 首行上的行内后代（含生成内容与首字母盒）换成以首行为继承来源的样式。
        let mut stack: Vec<NodeId> = children.to_vec();
        while let Some(n) = stack.pop() {
            if !matches!(self.dom.node(n).kind, NodeKind::Element { .. }) {
                continue;
            }
            let Some(style) = self.styles.get(&n) else {
                continue;
            };
            if let Some(variant) = style.first_line_inherited() {
                overlay.insert(n, variant.clone());
            }
            if matches!(
                style.display,
                Display::Inline | Display::Contents | Display::Ruby | Display::RubyText
            ) {
                stack.extend(self.dom.node(n).children.iter().copied());
            }
        }
        Some(FirstLine {
            overlay,
            own_box,
            pseudo: owner_line.clone(),
        })
    }

    /// 以 `overlay` 为样式替换执行 `f`，结束后恢复原有替换（嵌套行内格式化上下文各自保存）。
    pub(super) fn with_overlay<R>(
        &mut self,
        overlay: BTreeMap<NodeId, ComputedStyle>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let saved = std::mem::replace(&mut self.lines.overlay, overlay);
        let result = f(self);
        self.lines.overlay = saved;
        result
    }

    /// 非首行断行：容器的 text-indent 不适用。
    fn without_indent(&self, container_id: NodeId) -> BTreeMap<NodeId, ComputedStyle> {
        let mut style = self.style(container_id).clone();
        style.text_indent = crate::style::LengthPercentage::Px(0.);
        let mut overlay = self.lines.overlay.clone();
        overlay.insert(container_id, style);
        overlay
    }

    /// 只断出一行：返回该行（相对 `part` 的下标）与断行后可能被拆分 ruby 柱改写的 `part`。
    fn break_one(
        &mut self,
        container_id: NodeId,
        part: &mut Collected,
        width: f64,
        first: bool,
        overlay: Option<BTreeMap<NodeId, ComputedStyle>>,
    ) -> Option<LineInfo> {
        let overlay = match overlay {
            Some(o) => o,
            None if first => self.lines.overlay.clone(),
            None => self.without_indent(container_id),
        };
        let lines = self.with_overlay(overlay, |ctx| {
            ctx.break_ruby_lines(
                container_id,
                &mut part.items,
                &part.buf,
                width,
                &mut part.collapsed,
            )
        });
        lines.into_iter().next()
    }

    /// 一行的块方向高度（与正式放置时的行高求法相同，不含 ruby 注解空白）。
    fn planned_height(&self, container_id: NodeId, part: &Collected, line: &LineInfo) -> f64 {
        let trim_end = trim_trailing_spaces(&part.items, line.range.start, line.range.end);
        let merged = super::rejoin_cluster_fragments(&part.items[line.range.start..trim_end]);
        let style = self.style(container_id).clone();
        let ext = self.line_extent(merged.as_ref(), container_id, &style, line.hyphen_owner);
        ext.ascent + ext.descent
    }

    /// 规划全部行：返回合并后的行内项、行区间与逐行可用区间。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan_lines(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        marker_width: Option<f64>,
        mut normal: Collected,
        max_width: f64,
    ) -> Plan {
        let floats = self.lines.inline_floats.take();
        let top_shift = std::mem::take(&mut self.lines.initial_letter_adjust);
        let indent_first = !std::mem::take(&mut self.lines.initial_letter_indent);
        let first_line = self.first_line_for(container_id, children);
        let floats = floats.filter(|f| !f.floats.is_empty());
        if floats.is_none() && first_line.is_none() && indent_first {
            self.measure_atomics(&normal.items, max_width);
            let lines = self.break_ruby_lines(
                container_id,
                &mut normal.items,
                &normal.buf,
                max_width,
                &mut normal.collapsed,
            );
            let slots = vec![(0., max_width); lines.len()];
            return Plan {
                collected: normal,
                lines,
                slots,
                first_line: None,
                top_shift,
                indent_first,
            };
        }
        // 行在排除空间里的可用区间：[top, top + height) 与浮动重叠时让开。
        let band = |y: f64, height: f64| -> (f64, f64) {
            match &floats {
                Some(f) => {
                    let (left, right) =
                        f.floats
                            .line_band(f.top + y, f.top + y + height, f.width.min(max_width));
                    (left, (right - left).max(0.))
                }
                None => (0., max_width),
            }
        };
        let below_floats = |y: f64| {
            floats
                .as_ref()
                .is_none_or(|f| f.top + y >= f.floats.lowest())
        };
        let strut = {
            let style = self.style(container_id).clone();
            self.resolve_line_height(&style)
        };
        let mut out = Collected {
            items: Vec::new(),
            buf: String::new(),
            collapsed: Vec::new(),
        };
        let mut lines: Vec<LineInfo> = Vec::new();
        let mut slots: Vec<(f64, f64)> = Vec::new();
        let mut y = top_shift;
        self.measure_atomics(&normal.items, max_width);
        let mut rest = normal;
        let mut first_line = first_line;

        // 首行：用首行样式重新收集、整形并断行。
        if let Some(line_style) = first_line.clone() {
            let mut overlay = line_style.overlay.clone();
            if !indent_first {
                if let Some(c) = overlay.get_mut(&container_id) {
                    c.text_indent = crate::style::LengthPercentage::Px(0.);
                }
            }
            let collect = |ctx: &mut Self| {
                ctx.with_overlay(overlay.clone(), |ctx| {
                    let collected = ctx.collect_line_items(container_id, children, marker_width);
                    ctx.measure_atomics(&collected.items, max_width);
                    collected
                })
            };
            let mut first = collect(self);
            let (_, width) = band(y, strut);
            let mut line0 =
                self.break_one(container_id, &mut first, width, true, Some(overlay.clone()));
            if let Some(line) = line0.clone() {
                let height = self.with_overlay(overlay.clone(), |ctx| {
                    ctx.planned_height(container_id, &first, &line)
                });
                let (_, width2) = band(y, height);
                if (width2 - width).abs() > 1e-9 {
                    first = collect(self);
                    line0 = self.break_one(
                        container_id,
                        &mut first,
                        width2,
                        true,
                        Some(overlay.clone()),
                    );
                }
            }
            match line0 {
                Some(line) if !first.items.is_empty() => {
                    let height = self.with_overlay(overlay.clone(), |ctx| {
                        ctx.planned_height(container_id, &first, &line)
                    });
                    let end = line.range.end.max(1).min(first.items.len());
                    out.append(&first, end);
                    lines.push(LineInfo {
                        range: 0..end,
                        hyphen_owner: line.hyphen_owner,
                    });
                    slots.push(band(y, height));
                    y += height;
                    if end >= first.items.len() {
                        rest = Collected {
                            items: Vec::new(),
                            buf: String::new(),
                            collapsed: Vec::new(),
                        };
                    } else {
                        let key = item_key(&first.items[end]);
                        match rest.items.iter().position(|it| item_key(it) == key) {
                            Some(k) => rest = rest.suffix(k),
                            None => {
                                // 首行样式改变了无法对应的结构（例如 ruby 柱在不同位置拆开）：
                                // 退回普通样式排版全部行。
                                out = Collected {
                                    items: Vec::new(),
                                    buf: String::new(),
                                    collapsed: Vec::new(),
                                };
                                lines.clear();
                                slots.clear();
                                y = top_shift;
                                first_line = None;
                            }
                        }
                    }
                }
                _ => first_line = None,
            }
        }

        // 其余各行：与浮动重叠时逐行断，越过所有浮动后一次断完。
        while !rest.items.is_empty() {
            let first = lines.is_empty();
            if below_floats(y) && !first {
                let mut tail = rest;
                let overlay = self.without_indent(container_id);
                let all = self.with_overlay(overlay, |ctx| {
                    ctx.break_ruby_lines(
                        container_id,
                        &mut tail.items,
                        &tail.buf,
                        max_width,
                        &mut tail.collapsed,
                    )
                });
                let base = out.items.len();
                out.append(&tail, tail.items.len());
                for line in all {
                    slots.push((0., max_width));
                    lines.push(LineInfo {
                        range: line.range.start + base..line.range.end + base,
                        hyphen_owner: line.hyphen_owner,
                    });
                }
                break;
            }
            let indent_here = first && indent_first;
            let (_, width) = band(y, strut);
            let mut part = rest;
            let Some(mut line) = self.break_one(container_id, &mut part, width, indent_here, None)
            else {
                break;
            };
            let height = self.planned_height(container_id, &part, &line);
            let (_, width2) = band(y, height);
            if (width2 - width).abs() > 1e-9 {
                if let Some(again) =
                    self.break_one(container_id, &mut part, width2, indent_here, None)
                {
                    line = again;
                }
            }
            let height = self.planned_height(container_id, &part, &line);
            let end = line.range.end.max(1).min(part.items.len());
            let base = out.items.len();
            out.append(&part, end);
            lines.push(LineInfo {
                range: base..base + end,
                hyphen_owner: line.hyphen_owner,
            });
            slots.push(band(y, height));
            y += height;
            rest = part.suffix(end);
        }
        Plan {
            collected: out,
            lines,
            slots,
            first_line,
            top_shift,
            indent_first,
        }
    }

    /// 首行盒背景（Blink `LineBoxFragmentPainter::PaintBackgroundBorderShadow`）：横向取行盒，
    /// 纵向取首行字体的 ascent + descent，顶边在基线上方首行字体的 ascent 处。
    pub(super) fn paint_first_line_box(
        &mut self,
        line: &FirstLine,
        owner: NodeId,
        x: f64,
        width: f64,
        baseline: f64,
    ) {
        let color = line.pseudo.background_color;
        if !line.own_box || color[3] == 0 || width <= 0. {
            return;
        }
        let metrics = self.resolve_font_metrics(&line.pseudo);
        self.display_items.push((
            owner,
            crate::display_list::DisplayItem::FillRect {
                rect: crate::fragments::Rect {
                    x,
                    y: baseline - metrics.ascent,
                    width,
                    height: metrics.ascent + metrics.descent,
                }
                .into(),
                color,
            },
        ));
    }

    /// 装饰线来源链：从文字所属元素到容器；首行上在容器之前插入首行盒。
    pub(super) fn decoration_chain(
        &self,
        owner: NodeId,
        container_id: NodeId,
    ) -> Vec<(NodeId, &ComputedStyle)> {
        let mut chain = Vec::new();
        let mut node = owner;
        while let Some(source) = self.styles.get(&node) {
            if node == container_id {
                if let Some((owner_block, line)) = &self.lines.paint {
                    if *owner_block == container_id {
                        chain.push((container_id, line));
                    }
                }
                chain.push((node, source));
                break;
            }
            chain.push((node, source));
            let Some(parent) = self.dom.node(node).parent else {
                break;
            };
            node = parent;
        }
        chain
    }
}
