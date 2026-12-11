//! 块格式化上下文、行内格式化上下文、显示列表生成与 `fl-tree/1` 转储导出。
//!
//! 实现特性：
//! - 块级布局：CSS 2.1 垂直外边距折叠（相邻兄弟、父子首尾外边距折叠、根元素 BFC 隔离）、
//!   `width` / `height`（`px` / `em` / `rem` / `%` / `auto`）、`padding`、`border`、
//!   RTL 块级元素右对齐（与 Chromium `dir="rtl"` 一致）；
//! - 行内布局：CSS Text 3 空白折叠、跨行内元素（`<span>` / `<u>` / `<s>` 等）连续断行、
//!   ICU4X 词典断行、UAX #9 双向视觉重排、按字素簇字体回退栈 + `rustybuzz` HarfBuzz 整形、
//!   `text-align: start / end / left / right / center / justify`、`letter-spacing`、`word-spacing`；
//! - 输出：同时产出平台无关 [`DisplayList`] 与符合公共契约的 [`LayoutDump`]（`fl-tree/1`）。

use std::collections::BTreeMap;

use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Rect, Size, TextRun, SCHEMA};

use crate::display_list::{DisplayItem, DisplayList, PositionedGlyph};
use crate::dom::{DomTree, NodeId, NodeKind};
use crate::fonts::FontRegistry;
use crate::style::{
    ComputedStyle, Direction, Display, LengthOrAuto, LineHeight, TextAlign, WritingMode,
};
use crate::text::{
    apply_text_transform, bidi_visual_runs, ceil_layout_unit, floor_layout_unit,
    line_break_opportunities, pick_font_for_cluster, segment_graphemes, shape_run,
    snap_layout_unit, GraphemeSlice,
};

/// 不导出文本字素簇的标签集合（与 `crates/fl_tree` 和 `extract.mjs` 保持一致）。
fn is_skip_text_tag(tag: &str) -> bool {
    matches!(
        tag,
        "head" | "script" | "style" | "title" | "template" | "noscript"
    )
}

/// 视口与矩阵参数。
#[derive(Debug, Clone)]
pub struct LayoutConfig {
    pub case_id: String,
    pub variant: String,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub device_pixel_ratio: f64,
}

/// 排版引擎完整输出：显示列表 + L1 布局树转储。
#[derive(Debug, Clone)]
pub struct LayoutOutput {
    pub display_list: DisplayList,
    pub layout_dump: LayoutDump,
}

/// 记录单个 DOM 文本节点的字素簇及其布局后的矩形列表。
#[derive(Debug, Clone)]
struct TextNodeClusters {
    slices: Vec<GraphemeSlice>,
    rects: Vec<Vec<Rect>>,
}

/// 逻辑行内格式化流里的单个可见字素簇项。
#[derive(Debug, Clone)]
struct InlineItem {
    /// 对应原始 DOM 文本节点 id 与字素簇下标。
    text_node_id: NodeId,
    cluster_idx: usize,
    /// 所属直接父元素（用于行内元素 `getBoundingClientRect` 合并与样式读取）。
    owner_elem: NodeId,
    /// 经过空白折叠与 `text-transform` 处理后用于断行与整形的文本。
    shaped_text: String,
    /// 该项在逻辑行缓冲区里的字节起止位置（用于断行与 bidi）。
    buf_start: usize,
    buf_end: usize,
    /// 是否为空格（用于行首/行尾空白剔除与 justify 拉伸）。
    is_space: bool,
    /// 是否为软连字符（U+00AD，非断行点处不可见）。
    is_soft_hyphen: bool,
}

/// 排版上下文（贯穿整棵树的盒几何、文本字素簇矩形与显示列表收集）。
struct LayoutContext<'a> {
    dom: &'a DomTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    fonts: &'a FontRegistry,
    box_rects: BTreeMap<NodeId, Rect>,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    display_items: Vec<DisplayItem>,
}

/// 单个块盒排版后的外边距折叠摘要。
struct BlockResult {
    /// 不含本盒外边距的 border-box 高度。
    border_height: f64,
    /// 向上传递的顶部折叠外边距。
    margin_top: f64,
    /// 向下传递的底部折叠外边距。
    margin_bottom: f64,
}

/// 对已解析与计算样式的 DOM 树执行布局并导出显示列表与 `fl-tree/1`。
pub fn layout_document(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    cfg: &LayoutConfig,
) -> Result<LayoutOutput, String> {
    let root_id = dom
        .document_element()
        .ok_or_else(|| "文档缺少 <html> 根元素".to_owned())?;

    let mut ctx = LayoutContext {
        dom,
        styles,
        fonts,
        box_rects: BTreeMap::new(),
        text_clusters: BTreeMap::new(),
        display_items: Vec::new(),
    };

    // 预切分文档中所有可见文本节点的原始字素簇（确保即使 display:none 或空白被折叠，
    // fl-tree/1 中的 clusters 文本与 UTF-16 offset 也与 Chromium 完全一致）。
    ctx.init_text_clusters(root_id, false);

    // 布局根 <html>（BFC 根，不向外折叠外边距，宽度等于视口宽度）。
    let root_res = ctx.layout_block(root_id, 0.0, 0.0, cfg.viewport_width, true);
    let doc_height = root_res.border_height;

    let root_box = ctx.build_box_node(root_id, String::new(), false);
    let layout_dump = LayoutDump {
        schema: SCHEMA.to_owned(),
        meta: DumpMeta {
            engine: format!("fushi-layout/{}", env!("CARGO_PKG_VERSION")),
            case_id: cfg.case_id.clone(),
            variant: cfg.variant.clone(),
            viewport: Size {
                width: cfg.viewport_width,
                height: cfg.viewport_height,
            },
            device_pixel_ratio: cfg.device_pixel_ratio,
        },
        root: root_box,
    };
    let display_list = DisplayList {
        width: cfg.viewport_width,
        height: doc_height.max(cfg.viewport_height),
        items: ctx.display_items,
    };

    Ok(LayoutOutput {
        display_list,
        layout_dump,
    })
}

impl<'a> LayoutContext<'a> {
    fn style(&self, id: NodeId) -> &ComputedStyle {
        &self.styles[&id]
    }

    fn init_text_clusters(&mut self, id: NodeId, skip_text: bool) {
        let tag = self.dom.tag_name(id).unwrap_or("");
        let skip = skip_text || is_skip_text_tag(tag);
        let children = self.dom.node(id).children.clone();
        for c in children {
            match &self.dom.node(c).kind {
                NodeKind::Text(data) => {
                    if !skip && !data.is_empty() {
                        let slices = segment_graphemes(data);
                        let rects = vec![Vec::new(); slices.len()];
                        self.text_clusters
                            .insert(c, TextNodeClusters { slices, rects });
                    }
                }
                NodeKind::Element { .. } => self.init_text_clusters(c, skip),
                _ => {}
            }
        }
    }

    /// 布局块级元素，返回其 border-box 高度与向上/下暴露的折叠外边距。
    fn layout_block(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        let style = self.style(id).clone();
        if style.display == Display::None {
            self.box_rects.insert(
                id,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                },
            );
            return BlockResult {
                border_height: 0.0,
                margin_top: 0.0,
                margin_bottom: 0.0,
            };
        }

        let mt = style.margin[0];
        let mr = style.margin[1];
        let mb = style.margin[2];
        let ml = style.margin[3];
        let pt = style.padding[0];
        let pr = style.padding[1];
        let pb = style.padding[2];
        let pl = style.padding[3];
        let bt = style.border_width[0];
        let br = style.border_width[1];
        let bb = style.border_width[2];
        let bl = style.border_width[3];

        // 计算内容区宽度与 border-box 宽度。
        let content_width = match style.width {
            LengthOrAuto::Px(w) => w,
            LengthOrAuto::Percent(p) => containing_width * p / 100.0,
            LengthOrAuto::Auto => (containing_width - ml - mr - bl - br - pl - pr).max(0.0),
        };
        let border_width = content_width + bl + br + pl + pr;

        // RTL 容器下显式宽度的块盒靠右对齐（对齐 Chromium dir="rtl"）。
        let parent_dir = self
            .dom
            .node(id)
            .parent
            .and_then(|p| self.styles.get(&p))
            .map_or(style.direction, |s| s.direction);
        let box_x = if !is_bfc_root
            && parent_dir == Direction::Rtl
            && !matches!(style.width, LengthOrAuto::Auto)
        {
            avail_x + (containing_width - border_width - mr)
        } else {
            avail_x + ml
        };

        let has_top_barrier = is_bfc_root || pt > 0.0 || bt > 0.0;
        let has_bottom_barrier = is_bfc_root || pb > 0.0 || bb > 0.0;

        let content_x = box_x + bl + pl;

        // 判断子节点是块级格式化流还是行内格式化流。
        let children = self.dom.node(id).children.clone();
        let has_block_child = children.iter().any(|&c| {
            matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && matches!(self.style(c).display, Display::Block | Display::Flex)
        });

        let (box_y, content_height, eff_mt, eff_mb) = if has_block_child {
            self.layout_block_children(
                &children,
                avail_y,
                content_x,
                content_width,
                mt,
                mb,
                bt + pt,
                bb + pb,
                has_top_barrier,
                has_bottom_barrier,
                is_bfc_root,
            )
        } else {
            let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
            let content_y = box_y + bt + pt;
            let inline_h = if style.writing_mode == WritingMode::HorizontalTb {
                self.layout_inline_children(id, content_x, content_y, content_width)
            } else {
                // 竖排起步占位：暂按垂直流累积基本高度（将在竖排专项 PR 补全）。
                self.layout_inline_children(id, content_x, content_y, content_width)
            };
            (box_y, inline_h, mt, mb)
        };

        let resolved_content_h = match style.height {
            LengthOrAuto::Px(h) => h,
            _ => content_height,
        };
        let border_height = snap_layout_unit(resolved_content_h + bt + bb + pt + pb);
        let rect = Rect {
            x: snap_layout_unit(box_x),
            y: snap_layout_unit(box_y),
            width: snap_layout_unit(border_width),
            height: border_height,
        };
        self.box_rects.insert(id, rect);

        if style.background_color[3] > 0 {
            self.display_items.push(DisplayItem::FillRect {
                rect,
                color: style.background_color,
            });
        }
        if style.border_width.iter().any(|&w| w > 0.0) {
            self.display_items.push(DisplayItem::BorderRect {
                rect,
                widths: style.border_width,
                color: style.border_color,
            });
        }

        BlockResult {
            border_height,
            margin_top: eff_mt,
            margin_bottom: eff_mb,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_block_children(
        &mut self,
        children: &[NodeId],
        avail_y: f64,
        content_x: f64,
        content_width: f64,
        self_mt: f64,
        self_mb: f64,
        top_inset: f64,
        bottom_inset: f64,
        has_top_barrier: bool,
        has_bottom_barrier: bool,
        is_bfc_root: bool,
    ) -> (f64, f64, f64, f64) {
        let mut first_child_mt: Option<f64> = None;
        let mut prev_mb: f64 = 0.0;
        let mut cursor_y: f64 = 0.0;
        let mut child_records: Vec<(NodeId, f64)> = Vec::new();
        let mut has_flow_child = false;

        // 先按相对 y=0 排版每个块子节点以获得其折叠外边距，然后统一确定本盒 y 与平移量。
        let temp_origin_y = if is_bfc_root {
            avail_y + top_inset
        } else {
            avail_y + self_mt + top_inset
        };

        for &child in children {
            if let NodeKind::Element { .. } = self.dom.node(child).kind {
                if self.style(child).display == Display::None {
                    self.layout_block(child, content_x, temp_origin_y, content_width, false);
                    continue;
                }
                let child_mt = self.style(child).margin[0];
                // 计算该子元素紧接上一个兄弟时的折叠间距。
                let start_rel_y = if !has_flow_child {
                    0.0
                } else {
                    cursor_y + collapse_margins(prev_mb, child_mt) - child_mt
                };
                let res = self.layout_block(
                    child,
                    content_x,
                    temp_origin_y + start_rel_y,
                    content_width,
                    false,
                );
                if !has_flow_child {
                    first_child_mt = Some(res.margin_top);
                    has_flow_child = true;
                    // 若首子元素发生自身顶部折叠导致实际 box_y 与预估 child_mt 不同，按实测修正。
                    let actual_box_y = self.box_rects[&child].y;
                    let desired_box_y = if has_top_barrier {
                        temp_origin_y + res.margin_top
                    } else {
                        temp_origin_y
                    };
                    let dy = desired_box_y - actual_box_y;
                    if dy.abs() > 1e-6 {
                        self.shift_subtree_y(child, dy);
                    }
                    cursor_y = if has_top_barrier {
                        res.margin_top + res.border_height
                    } else {
                        res.border_height
                    };
                } else {
                    let collapsed = collapse_margins(prev_mb, res.margin_top);
                    let desired_box_y = temp_origin_y + cursor_y + collapsed;
                    let actual_box_y = self.box_rects[&child].y;
                    let dy = desired_box_y - actual_box_y;
                    if dy.abs() > 1e-6 {
                        self.shift_subtree_y(child, dy);
                    }
                    cursor_y += collapsed + res.border_height;
                }
                prev_mb = res.margin_bottom;
                child_records.push((child, res.border_height));
            }
        }

        // 若本盒顶部无边框/内边距且非 BFC 根，则首子元素顶部外边距与本盒顶部外边距折叠。
        let eff_mt = if !has_top_barrier {
            if let Some(cmt) = first_child_mt {
                collapse_margins(self_mt, cmt)
            } else {
                self_mt
            }
        } else {
            self_mt
        };

        let box_y = if is_bfc_root {
            avail_y
        } else {
            avail_y + eff_mt
        };
        let shift_y = (box_y + top_inset) - temp_origin_y;
        if shift_y.abs() > 1e-6 {
            for (child, _) in &child_records {
                self.shift_subtree_y(*child, shift_y);
            }
        }

        let (content_height, eff_mb) = if has_bottom_barrier {
            let total_h = if has_flow_child {
                cursor_y + prev_mb
            } else {
                0.0
            };
            (total_h, self_mb)
        } else if has_flow_child {
            (cursor_y, collapse_margins(self_mb, prev_mb))
        } else {
            (0.0, self_mb)
        };
        let _ = bottom_inset;

        (box_y, content_height, eff_mt, eff_mb)
    }

    /// 垂直平移整个子树（盒矩形、文本字素簇矩形与显示列表项），用于外边距折叠对齐。
    fn shift_subtree_y(&mut self, root: NodeId, dy: f64) {
        if let Some(rect) = self.box_rects.get_mut(&root) {
            rect.y = snap_layout_unit(rect.y + dy);
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.shift_subtree_y(c, dy),
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get_mut(&c) {
                        for rect_list in &mut tc.rects {
                            for r in rect_list {
                                r.y = snap_layout_unit(r.y + dy);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 在水平行内格式化上下文中排版元素 `container_id` 的全部行内内容，返回总高度。
    fn layout_inline_children(
        &mut self,
        container_id: NodeId,
        origin_x: f64,
        origin_y: f64,
        max_width: f64,
    ) -> f64 {
        let container_style = self.style(container_id).clone();
        let mut items: Vec<InlineItem> = Vec::new();
        let mut logical_buf = String::new();
        let mut prev_was_space = true; // CSS Text 3：块首空白折叠。

        self.collect_inline_items(
            container_id,
            &mut items,
            &mut logical_buf,
            &mut prev_was_space,
        );

        // 块尾空白折叠。
        while items.last().is_some_and(|it| it.is_space) {
            if let Some(popped) = items.pop() {
                logical_buf.truncate(popped.buf_start);
            }
        }
        if items.is_empty() {
            return 0.0;
        }

        // 计算基准行高与字体自身垂直框高（CSS 2.1 §10.8.1 half-leading）。
        let line_height = self.resolve_line_height(&container_style);
        let font_metrics = self
            .fonts
            .primary_font(&container_style.font_family)
            .map(|f| f.metrics(container_style.font_size));
        let font_box_height = font_metrics.map_or((container_style.font_size * 1.2).round(), |m| {
            m.line_height_normal
        });
        let base_ascent =
            font_metrics.map_or((container_style.font_size * 0.8).round(), |m| m.ascent);
        // 对齐 Blink `FontHeight::AddLeading`：半行距向下取整到整数 CSS px。
        let half_leading = ((line_height - font_box_height) / 2.0).floor();

        // ICU4X 词典断行点（含泰文 ICU 词典）。
        let break_bytes = line_break_opportunities(
            &logical_buf,
            container_style.line_break,
            container_style.word_break,
        );

        // 预先将允许断行点转为 item 索引边界，并测量每个相邻不可断词段的近似宽度。
        let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
        let mut line_start: usize = 0;

        while line_start < items.len() {
            // 跳过行首被折叠的空格。
            while line_start < items.len() && items[line_start].is_space {
                line_start += 1;
            }
            if line_start >= items.len() {
                break;
            }

            // 收集从 line_start 开始的所有候选断行结束下标。
            let mut best_end = line_start + 1;
            let mut idx = line_start;
            while idx < items.len() {
                let next_idx = idx + 1;
                let is_break_after = next_idx == items.len()
                    || break_bytes.contains(&items[idx].buf_end)
                    || items[idx].is_soft_hyphen;
                if is_break_after {
                    let trim_end = trim_trailing_spaces(&items, line_start, next_idx);
                    let w = self.measure_line_width(&items[line_start..trim_end]);
                    if w <= max_width + (1.0 / 64.0) {
                        best_end = next_idx;
                    } else if best_end == line_start + 1 && idx == line_start {
                        // 单个不可断词超过容器宽度时强制放进当前行避免死循环。
                        best_end = next_idx;
                        break;
                    } else {
                        break;
                    }
                }
                idx = next_idx;
            }

            // 若整段第一个可断点就超宽，把该完整不可断词放入本行。
            if best_end == line_start + 1 && best_end < items.len() {
                let is_legal = break_bytes.contains(&items[best_end - 1].buf_end)
                    || items[best_end - 1].is_soft_hyphen;
                if !is_legal {
                    let mut forced = best_end;
                    while forced < items.len()
                        && !break_bytes.contains(&items[forced - 1].buf_end)
                        && !items[forced - 1].is_soft_hyphen
                    {
                        forced += 1;
                    }
                    best_end = forced;
                }
            }

            lines.push(line_start..best_end);
            line_start = best_end;
        }

        // 记录行内子元素的边界框（合并其所有可见字素簇的矩形）。
        let mut inline_elem_bounds: BTreeMap<NodeId, Rect> = BTreeMap::new();
        let line_count = lines.len();

        // 逐行先排版，再为跨行尾随折叠空格定位下一行首逻辑字符的光标位置（支持混排 bidi）。
        let mut line_edges: Vec<(f64, f64)> = Vec::with_capacity(line_count);
        for (line_idx, range) in lines.iter().enumerate() {
            let line_y = origin_y + (line_idx as f64) * line_height;
            let is_last_line = line_idx + 1 == line_count;
            let trim_end = trim_trailing_spaces(&items, range.start, range.end);
            let line_items = &items[range.start..trim_end];
            if line_items.is_empty() {
                line_edges.push((origin_x, origin_x));
                continue;
            }

            let edges = self.place_single_line(
                line_items,
                &container_style,
                origin_x,
                line_y,
                max_width,
                font_box_height,
                half_leading,
                base_ascent,
                is_last_line,
                &mut inline_elem_bounds,
            );
            line_edges.push(edges);
        }

        // CSS Text 3 / Blink `Range::getClientRects()`：断行处被折叠的行尾空格在当前行尾
        // 与下一行首个逻辑字素簇的逻辑起点各产出零宽矩形。
        for (line_idx, range) in lines.iter().enumerate() {
            let is_last_line = line_idx + 1 == line_count;
            if is_last_line {
                continue;
            }
            let trim_end = trim_trailing_spaces(&items, range.start, range.end);
            if trim_end >= range.end {
                continue;
            }
            let line_y = origin_y + (line_idx as f64) * line_height;
            let next_line_y = origin_y + ((line_idx + 1) as f64) * line_height;
            let (line_start_x, line_end_x) = line_edges[line_idx];
            let next_start_x = self.next_line_logical_caret_x(
                &items,
                &lines[line_idx + 1],
                origin_x,
                max_width,
                container_style.direction,
            );

            for ws in &items[trim_end..range.end] {
                if ws.is_space {
                    if let Some(tc) = self.text_clusters.get_mut(&ws.text_node_id) {
                        let end_x = match container_style.direction {
                            Direction::Ltr => ceil_layout_unit(line_end_x),
                            Direction::Rtl => floor_layout_unit(line_start_x),
                        };
                        tc.rects[ws.cluster_idx].push(Rect {
                            x: end_x,
                            y: snap_layout_unit(line_y + half_leading),
                            width: 0.0,
                            height: snap_layout_unit(font_box_height),
                        });
                        tc.rects[ws.cluster_idx].push(Rect {
                            x: next_start_x,
                            y: snap_layout_unit(next_line_y + half_leading),
                            width: 0.0,
                            height: snap_layout_unit(font_box_height),
                        });
                    }
                }
            }
        }

        for (elem_id, rect) in inline_elem_bounds {
            if elem_id != container_id {
                self.box_rects.insert(elem_id, rect);
            }
        }

        (line_count as f64) * line_height
    }

    /// 计算下一行首个逻辑非空字素簇的逻辑起点 x（LTR 取左边界，RTL 取右边界）。
    fn next_line_logical_caret_x(
        &self,
        items: &[InlineItem],
        next_range: &std::ops::Range<usize>,
        origin_x: f64,
        max_width: f64,
        base_direction: Direction,
    ) -> f64 {
        let fallback = match base_direction {
            Direction::Ltr => snap_layout_unit(origin_x),
            Direction::Rtl => snap_layout_unit(origin_x + max_width),
        };
        let Some(first) = items[next_range.clone()]
            .iter()
            .find(|it| !it.is_space && !it.shaped_text.is_empty())
        else {
            return fallback;
        };
        let Some(rect) = self
            .text_clusters
            .get(&first.text_node_id)
            .and_then(|tc| tc.rects.get(first.cluster_idx))
            .and_then(|rs| rs.first())
        else {
            return fallback;
        };
        // 按下一行文本运行 UAX #9 判断首个字符的解析方向。
        let trim_end = trim_trailing_spaces(items, next_range.start, next_range.end);
        let next_str: String = items[next_range.start..trim_end]
            .iter()
            .map(|it| it.shaped_text.as_str())
            .collect();
        let first_rtl = bidi_visual_runs(&next_str, base_direction)
            .into_iter()
            .find(|r| r.byte_start == 0)
            .map_or(base_direction == Direction::Rtl, |r| r.rtl);
        if first_rtl {
            snap_layout_unit(rect.x + rect.width)
        } else {
            snap_layout_unit(rect.x)
        }
    }

    fn collect_inline_items(
        &self,
        elem_id: NodeId,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        let style = self.style(elem_id);
        if style.display == Display::None {
            return;
        }
        let lang = self.dom.effective_lang(elem_id);
        let children = &self.dom.node(elem_id).children;
        for &child in children {
            match &self.dom.node(child).kind {
                NodeKind::Element { .. } => {
                    if self.style(child).display != Display::None {
                        self.collect_inline_items(child, items, buf, prev_was_space);
                    }
                }
                NodeKind::Text(_) => {
                    let Some(tc) = self.text_clusters.get(&child) else {
                        continue;
                    };
                    for (cluster_idx, slice) in tc.slices.iter().enumerate() {
                        let is_ws = slice
                            .text
                            .chars()
                            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
                        if is_ws {
                            if *prev_was_space {
                                continue;
                            }
                            *prev_was_space = true;
                            let buf_start = buf.len();
                            buf.push(' ');
                            let buf_end = buf.len();
                            items.push(InlineItem {
                                text_node_id: child,
                                cluster_idx,
                                owner_elem: elem_id,
                                shaped_text: " ".to_owned(),
                                buf_start,
                                buf_end,
                                is_space: true,
                                is_soft_hyphen: false,
                            });
                            continue;
                        }
                        *prev_was_space = false;
                        let is_shy = slice.text == "\u{00AD}";
                        let transformed = apply_text_transform(
                            &slice.text,
                            style.text_transform,
                            lang.as_deref(),
                        );
                        let buf_start = buf.len();
                        if !is_shy {
                            buf.push_str(&transformed);
                        }
                        let buf_end = buf.len();
                        items.push(InlineItem {
                            text_node_id: child,
                            cluster_idx,
                            owner_elem: elem_id,
                            shaped_text: if is_shy { String::new() } else { transformed },
                            buf_start,
                            buf_end,
                            is_space: false,
                            is_soft_hyphen: is_shy,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_line_height(&self, style: &ComputedStyle) -> f64 {
        match style.line_height {
            LineHeight::Normal => self
                .fonts
                .primary_font(&style.font_family)
                .map_or((style.font_size * 1.2).round(), |f| {
                    f.metrics(style.font_size).line_height_normal
                }),
            LineHeight::Number(n) => snap_layout_unit(style.font_size * n),
            LineHeight::LengthPx(px) => snap_layout_unit(px),
        }
    }

    /// 整形测量单行候选切片的总宽度（与真实排版使用同一整形路径，保证断行点一致）。
    fn measure_line_width(&self, line_items: &[InlineItem]) -> f64 {
        if line_items.is_empty() {
            return 0.0;
        }
        let segments = self.split_style_font_runs(line_items);
        let mut total: f64 = 0.0;
        for seg in segments {
            let style = self.style(seg.owner_elem);
            let Some(font) = self.fonts.get(&seg.font_family) else {
                continue;
            };
            let shaped = shape_run(
                &seg.text,
                font,
                style.font_size,
                style.font_weight,
                style.direction == Direction::Rtl,
                style.letter_spacing,
                style.word_spacing,
            );
            total += shaped.total_advance;
        }
        total
    }

    #[allow(clippy::too_many_arguments)]
    fn place_single_line(
        &mut self,
        line_items: &[InlineItem],
        container_style: &ComputedStyle,
        origin_x: f64,
        line_y: f64,
        max_width: f64,
        font_box_height: f64,
        half_leading: f64,
        base_ascent: f64,
        is_last_line: bool,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, f64) {
        // 1. 拼出单行逻辑字符串，并建立字符字节偏移 → line_items 下标映射。
        let mut line_str = String::new();
        let mut item_byte_ranges: Vec<(usize, usize)> = Vec::with_capacity(line_items.len());
        for it in line_items {
            let s = line_str.len();
            line_str.push_str(&it.shaped_text);
            let e = line_str.len();
            item_byte_ranges.push((s, e));
        }

        // 2. UAX #9 双向视觉重排。
        let bidi_runs = bidi_visual_runs(&line_str, container_style.direction);

        // 3. 按视觉段 × 样式/字体分段并整形，得到每个可见项的前进宽度与字形。
        struct PlacedVisualPiece {
            font_family: String,
            font_size: f64,
            font_weight: u16,
            color: [u8; 4],
            text_underline: bool,
            text_line_through: bool,
            /// 本段内按视觉从左到右排列的 `(line_item_idx, advance_width)`。
            cluster_advances: Vec<(usize, f64)>,
            glyphs: Vec<PositionedGlyph>,
            total_advance: f64,
        }

        let mut pieces: Vec<PlacedVisualPiece> = Vec::new();
        let mut line_width: f64 = 0.0;
        let mut space_count: usize = 0;

        for bidi_run in bidi_runs {
            // 若为软连字符等零长项也保留占位，以便产出零宽光标矩形。
            let mut run_indices: Vec<usize> = Vec::new();
            for (idx, &(bs, be)) in item_byte_ranges.iter().enumerate() {
                let in_range = if bs < be {
                    bs >= bidi_run.byte_start && be <= bidi_run.byte_end
                } else {
                    // 零宽项（如未断行的软连字符 \u{00AD}）归属包含其位置的视觉段。
                    bs >= bidi_run.byte_start && bs < bidi_run.byte_end
                };
                if in_range {
                    run_indices.push(idx);
                }
            }
            if run_indices.is_empty() {
                continue;
            }

            // 按样式与字体回退切分连续子段。
            let subruns = self.split_indexed_style_font_runs(line_items, &run_indices);
            // 若该 bidi 段是 RTL，子段在视觉上也需从右到左翻转（即后一个逻辑子段在视觉左侧）。
            let ordered_subruns: Vec<_> = if bidi_run.rtl {
                subruns.into_iter().rev().collect()
            } else {
                subruns
            };

            for sub in ordered_subruns {
                let style = self.style(sub.owner_elem).clone();
                let Some(font) = self.fonts.get(&sub.font_family) else {
                    continue;
                };
                let shaped = shape_run(
                    &sub.text,
                    font,
                    style.font_size,
                    style.font_weight,
                    bidi_run.rtl,
                    style.letter_spacing,
                    style.word_spacing,
                );

                // 将 HarfBuzz 输出的字形按 cluster_byte 汇总回每个 line_item 的前进宽度；
                // 若单个连字字形（如 ff / fi）跨越多个字素簇，则按 Blink ShapeResult 规则均分给所跨字素簇。
                let item_advs =
                    distribute_glyph_advances(&shaped.glyphs, &sub.local_ranges, bidi_run.rtl);

                let mut cluster_advances: Vec<(usize, f64)> =
                    Vec::with_capacity(sub.item_indices.len());
                if bidi_run.rtl {
                    for (&li, &adv) in sub.item_indices.iter().zip(item_advs.iter()).rev() {
                        if line_items[li].is_space {
                            space_count += 1;
                        }
                        cluster_advances.push((li, adv));
                    }
                } else {
                    for (&li, &adv) in sub.item_indices.iter().zip(item_advs.iter()) {
                        if line_items[li].is_space {
                            space_count += 1;
                        }
                        cluster_advances.push((li, adv));
                    }
                }

                let positioned_glyphs: Vec<PositionedGlyph> = shaped
                    .glyphs
                    .into_iter()
                    .map(|g| PositionedGlyph {
                        glyph_id: g.glyph_id,
                        x: g.x_offset,
                        y: g.y_offset,
                        x_advance: g.x_advance,
                        y_advance: g.y_advance,
                    })
                    .collect();

                let snapped_piece_w = ceil_layout_unit(shaped.total_advance);
                line_width += snapped_piece_w;
                pieces.push(PlacedVisualPiece {
                    font_family: shaped.font_family,
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    color: style.color,
                    text_underline: style.text_underline,
                    text_line_through: style.text_line_through,
                    cluster_advances,
                    glyphs: positioned_glyphs,
                    total_advance: snapped_piece_w,
                });
            }
        }

        // 4. 计算水平对齐起始 x 与两端对齐额外词距。
        let extra_space_per_gap = if container_style.text_align == TextAlign::Justify
            && !is_last_line
            && space_count > 0
            && max_width > line_width
        {
            (max_width - line_width) / (space_count as f64)
        } else {
            0.0
        };
        let aligned_width = line_width + extra_space_per_gap * (space_count as f64);

        let start_x = match container_style.text_align {
            TextAlign::Left => origin_x,
            TextAlign::Right => origin_x + (max_width - aligned_width),
            TextAlign::Center => origin_x + (max_width - aligned_width) / 2.0,
            TextAlign::Start | TextAlign::Justify => match container_style.direction {
                Direction::Ltr => origin_x,
                Direction::Rtl => origin_x + (max_width - aligned_width),
            },
            TextAlign::End => match container_style.direction {
                Direction::Ltr => origin_x + (max_width - aligned_width),
                Direction::Rtl => origin_x,
            },
        };

        // 5. 写入每个字素簇的矩形、行内元素包围盒及显示列表字形 run。
        let mut cursor_x = start_x;
        let text_top_y = snap_layout_unit(line_y + half_leading);
        let baseline_y = snap_layout_unit(text_top_y + base_ascent);

        for piece in pieces {
            let piece_start_x = cursor_x;
            let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(piece.glyphs.len());
            let mut gx = piece_start_x;
            for mut g in piece.glyphs {
                g.x = snap_layout_unit(gx + g.x);
                g.y = snap_layout_unit(baseline_y - g.y);
                gx += g.x_advance;
                abs_glyphs.push(g);
            }

            let mut local_x = piece_start_x;
            let mut piece_spaces: usize = 0;
            for (li, adv) in piece.cluster_advances {
                let it = &line_items[li];
                if it.is_soft_hyphen {
                    let x0 = floor_layout_unit(local_x);
                    let rect = Rect {
                        x: x0,
                        y: text_top_y,
                        width: 0.0,
                        height: snap_layout_unit(font_box_height),
                    };
                    if let Some(tc) = self.text_clusters.get_mut(&it.text_node_id) {
                        tc.rects[it.cluster_idx].push(rect);
                    }
                    continue;
                }
                if it.is_space {
                    piece_spaces += 1;
                }
                let width = adv
                    + if it.is_space {
                        extra_space_per_gap
                    } else {
                        0.0
                    };
                let x0 = floor_layout_unit(local_x);
                let x1 = ceil_layout_unit(local_x + width);
                let rect = Rect {
                    x: x0,
                    y: text_top_y,
                    width: snap_layout_unit((x1 - x0).max(0.0)),
                    height: snap_layout_unit(font_box_height),
                };
                if let Some(tc) = self.text_clusters.get_mut(&it.text_node_id) {
                    tc.rects[it.cluster_idx].push(rect);
                }
                inline_elem_bounds
                    .entry(it.owner_elem)
                    .and_modify(|b| *b = union_rect(*b, rect))
                    .or_insert(rect);
                local_x += width;
            }
            // 对齐 Blink NGInlineLayoutAlgorithm：每段内联片段推进量按 LayoutUnit 取整后再接下一段。
            cursor_x =
                piece_start_x + piece.total_advance + extra_space_per_gap * (piece_spaces as f64);

            if !abs_glyphs.is_empty() {
                self.display_items.push(DisplayItem::GlyphRun {
                    font_family: piece.font_family,
                    font_size: piece.font_size,
                    font_weight: piece.font_weight,
                    color: piece.color,
                    baseline_y,
                    glyphs: abs_glyphs,
                });
            }
            let piece_w = cursor_x - piece_start_x;
            if piece.text_underline && piece_w > 0.0 {
                self.display_items.push(DisplayItem::TextDecoration {
                    x: snap_layout_unit(piece_start_x),
                    y: snap_layout_unit(baseline_y + 2.0),
                    width: snap_layout_unit(piece_w),
                    thickness: 1.0,
                    color: piece.color,
                });
            }
            if piece.text_line_through && piece_w > 0.0 {
                self.display_items.push(DisplayItem::TextDecoration {
                    x: snap_layout_unit(piece_start_x),
                    y: snap_layout_unit(text_top_y + font_box_height * 0.5),
                    width: snap_layout_unit(piece_w),
                    thickness: 1.0,
                    color: piece.color,
                });
            }
            let _ = piece.total_advance;
        }
        (start_x, cursor_x)
    }

    fn split_style_font_runs(&self, line_items: &[InlineItem]) -> Vec<StyledFontSubrun> {
        let all_indices: Vec<usize> = (0..line_items.len()).collect();
        self.split_indexed_style_font_runs(line_items, &all_indices)
    }

    fn split_indexed_style_font_runs(
        &self,
        line_items: &[InlineItem],
        indices: &[usize],
    ) -> Vec<StyledFontSubrun> {
        let mut out: Vec<StyledFontSubrun> = Vec::new();
        for &li in indices {
            let it = &line_items[li];
            if it.shaped_text.is_empty() && !it.is_soft_hyphen {
                continue;
            }
            let style = self.style(it.owner_elem);
            let font_family = if it.is_soft_hyphen {
                out.last()
                    .map(|prev| prev.font_family.clone())
                    .or_else(|| {
                        self.fonts
                            .primary_font(&style.font_family)
                            .map(|f| f.family.clone())
                    })
                    .unwrap_or_default()
            } else {
                pick_font_for_cluster(self.fonts, &style.font_family, &it.shaped_text)
                    .map(|f| f.family.clone())
                    .unwrap_or_default()
            };

            let can_merge = out.last().is_some_and(|prev: &StyledFontSubrun| {
                prev.owner_elem == it.owner_elem && prev.font_family == font_family
            });
            if can_merge {
                let last = out.last_mut().expect("非空");
                let start = last.text.len();
                last.text.push_str(&it.shaped_text);
                let end = last.text.len();
                last.item_indices.push(li);
                last.local_ranges.push((start, end));
            } else {
                let end = it.shaped_text.len();
                out.push(StyledFontSubrun {
                    owner_elem: it.owner_elem,
                    font_family,
                    text: it.shaped_text.clone(),
                    item_indices: vec![li],
                    local_ranges: vec![(0, end)],
                });
            }
        }
        out
    }

    fn build_box_node(&self, id: NodeId, path: String, skip_text: bool) -> BoxNode {
        let tag = self.dom.tag_name(id).unwrap_or("").to_owned();
        let skip = skip_text || is_skip_text_tag(&tag);
        let rect = self.box_rects.get(&id).copied().unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        });

        let mut texts: Vec<TextRun> = Vec::new();
        let mut children: Vec<BoxNode> = Vec::new();
        let mut elem_idx: usize = 0;

        for (node_index, &c) in self.dom.node(id).children.iter().enumerate() {
            match &self.dom.node(c).kind {
                NodeKind::Text(data) => {
                    if skip || data.is_empty() {
                        continue;
                    }
                    if let Some(tc) = self.text_clusters.get(&c) {
                        let clusters: Vec<Cluster> = tc
                            .slices
                            .iter()
                            .zip(tc.rects.iter())
                            .map(|(s, r)| Cluster {
                                offset: s.utf16_offset,
                                text: s.text.clone(),
                                rects: r.clone(),
                            })
                            .collect();
                        texts.push(TextRun {
                            node_index: node_index as u32,
                            clusters,
                        });
                    }
                }
                NodeKind::Element { .. } => {
                    let child_path = if path.is_empty() {
                        elem_idx.to_string()
                    } else {
                        format!("{path}/{elem_idx}")
                    };
                    children.push(self.build_box_node(c, child_path, skip));
                    elem_idx += 1;
                }
                _ => {}
            }
        }

        BoxNode {
            path,
            tag,
            rect,
            texts,
            children,
        }
    }
}

struct StyledFontSubrun {
    owner_elem: NodeId,
    font_family: String,
    text: String,
    item_indices: Vec<usize>,
    local_ranges: Vec<(usize, usize)>,
}

/// 将 HarfBuzz 整形字形的前进宽度按 cluster 映射到子段内的每个字素簇；
/// 当单个连字字形覆盖多个连续字素簇（如 `ff`、`fi`）时，均分给所跨非空字素簇。
fn distribute_glyph_advances(
    glyphs: &[crate::text::ShapedGlyph],
    ranges: &[(usize, usize)],
    rtl: bool,
) -> Vec<f64> {
    let n = ranges.len();
    let mut advs = vec![0.0_f64; n];
    if n == 0 || glyphs.is_empty() {
        return advs;
    }

    // 按逻辑顺序收集每个 HarfBuzz cluster 组对应的 `(起始 item 下标, 组总前进宽度)`。
    let mut groups: Vec<(usize, f64)> = Vec::new();
    let iter: Box<dyn Iterator<Item = &crate::text::ShapedGlyph>> = if rtl {
        Box::new(glyphs.iter().rev())
    } else {
        Box::new(glyphs.iter())
    };
    for g in iter {
        let Some(pos) = find_sub_item_for_byte(ranges, g.cluster_byte) else {
            continue;
        };
        if let Some(last) = groups.last_mut() {
            if last.0 == pos {
                last.1 += g.x_advance;
                continue;
            }
        }
        groups.push((pos, g.x_advance));
    }

    for (gi, &(start_pos, total_adv)) in groups.iter().enumerate() {
        let end_pos = groups.get(gi + 1).map_or(n, |&(next_pos, _)| next_pos);
        // 仅向真实含字节的非空字素簇（跳过零宽软连字符）均分连字宽度。
        let spanned: Vec<usize> = (start_pos..end_pos.max(start_pos + 1).min(n))
            .filter(|&p| ranges[p].0 < ranges[p].1)
            .collect();
        if spanned.is_empty() {
            advs[start_pos] += total_adv;
        } else {
            let share = total_adv / (spanned.len() as f64);
            for p in spanned {
                advs[p] += share;
            }
        }
    }
    advs
}

fn find_sub_item_for_byte(ranges: &[(usize, usize)], byte: usize) -> Option<usize> {
    ranges
        .iter()
        .position(|&(s, e)| s < e && byte >= s && byte < e)
        .or_else(|| ranges.iter().rposition(|&(s, e)| s < e))
}

fn trim_trailing_spaces(items: &[InlineItem], start: usize, mut end: usize) -> usize {
    while end > start && items[end - 1].is_space {
        end -= 1;
    }
    end
}

fn collapse_margins(a: f64, b: f64) -> f64 {
    if a >= 0.0 && b >= 0.0 {
        a.max(b)
    } else if a <= 0.0 && b <= 0.0 {
        a.min(b)
    } else {
        a + b
    }
}

fn union_rect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    Rect {
        x: x0,
        y: y0,
        width: snap_layout_unit(x1 - x0),
        height: snap_layout_unit(y1 - y0),
    }
}
