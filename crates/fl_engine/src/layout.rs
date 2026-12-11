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
use crate::fonts::{FontMetrics, FontRegistry};
use crate::ruby::{
    compute_ruby_overhang, distribute_ruby_space_around, horizontal_rt_vertical_span,
    shape_text_combine, vertical_rl_rt_horizontal_span,
};
use crate::style::{
    ComputedStyle, Direction, Display, LengthOrAuto, LineHeight, OverflowWrap, RubyPosition,
    TextAlign, TextCombineUpright, TextSpacingTrim, TextTransform, WritingMode,
};
use crate::text::{
    apply_text_transform, bidi_visual_runs, capitalize_cluster, ceil_layout_unit,
    floor_layout_unit, is_vertical_upright, line_break_opportunities, pick_font_for_cluster,
    segment_graphemes, shape_run, snap_layout_unit, GraphemeSlice, ShapeOptions,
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

/// 逻辑行内格式化流里的单个项的载体。
#[derive(Debug, Clone)]
enum InlinePayload {
    /// 普通 DOM 文本字素簇。
    Text {
        text_node_id: NodeId,
        cluster_idx: usize,
        is_space: bool,
        is_soft_hyphen: bool,
    },
    /// 单个 `<ruby>` 内部的一对（基文 + 可选 `<rt>`），作为原子单元参与断行与排版。
    RubyColumn {
        ruby_elem: NodeId,
        is_first_in_ruby: bool,
        is_last_in_ruby: bool,
        base_items: Vec<InlineItem>,
        rt_elem: Option<NodeId>,
        rt_items: Vec<InlineItem>,
    },
    /// 竖排纵中横（`text-combine-upright: all`）原子单元。
    TextCombine {
        elem_id: NodeId,
        children: Vec<InlineItem>,
    },
}

/// 逻辑行内格式化流里的单个可见项（字素簇、Ruby 列或纵中横单元）。
#[derive(Debug, Clone)]
struct InlineItem {
    /// 所属直接父元素（用于行内元素 `getBoundingClientRect` 合并与样式读取）。
    owner_elem: NodeId,
    /// 经过空白折叠与 `text-transform` 处理后用于断行与整形的文本。
    shaped_text: String,
    /// 该项在逻辑行缓冲区里的字节起止位置（用于断行与 bidi）。
    buf_start: usize,
    buf_end: usize,
    payload: InlinePayload,
}

impl InlineItem {
    #[inline]
    fn is_space(&self) -> bool {
        matches!(self.payload, InlinePayload::Text { is_space: true, .. })
    }

    #[inline]
    fn is_soft_hyphen(&self) -> bool {
        matches!(
            self.payload,
            InlinePayload::Text {
                is_soft_hyphen: true,
                ..
            }
        )
    }

    #[inline]
    fn is_plain_text(&self) -> bool {
        matches!(self.payload, InlinePayload::Text { .. })
    }
}

/// 排版上下文（贯穿整棵树的盒几何、文本字素簇矩形与显示列表收集）。
struct LayoutContext<'a> {
    dom: &'a DomTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    fonts: &'a FontRegistry,
    viewport_height: f64,
    box_rects: BTreeMap<NodeId, Rect>,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    display_items: Vec<DisplayItem>,
}

/// 单个水平块盒排版后的外边距折叠摘要。
struct BlockResult {
    /// 不含本盒外边距的 border-box 高度。
    border_height: f64,
    /// 向上传递的顶部折叠外边距。
    margin_top: f64,
    /// 向下传递的底部折叠外边距。
    margin_bottom: f64,
}

/// 单个竖排（`vertical-rl`）块盒排版后的水平外边距折叠摘要。
struct VerticalBlockResult {
    /// 不含本盒外边距的 border-box 宽度。
    border_width: f64,
    /// 向右侧（block-start）传递的折叠外边距。
    margin_right: f64,
    /// 向左侧（block-end）传递的折叠外边距。
    margin_left: f64,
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
        viewport_height: cfg.viewport_height,
        box_rects: BTreeMap::new(),
        text_clusters: BTreeMap::new(),
        display_items: Vec::new(),
    };

    // 预切分文档中所有可见文本节点的原始字素簇（确保即使 display:none 或空白被折叠，
    // fl-tree/1 中的 clusters 文本与 UTF-16 offset 也与 Chromium 完全一致）。
    ctx.init_text_clusters(root_id, false);

    // CSS Writing Modes §8：若 <html> 为默认 horizontal-tb 而 <body> 为竖排，则将 <body> 的
    // 书写方向传播到初始包含块（<html>）。
    let body_wm = dom.node(root_id).children.iter().copied().find_map(|c| {
        if dom.tag_name(c) == Some("body") {
            styles.get(&c).map(|s| s.writing_mode)
        } else {
            None
        }
    });
    let root_wm = match styles[&root_id].writing_mode {
        WritingMode::HorizontalTb => body_wm.unwrap_or(WritingMode::HorizontalTb),
        other => other,
    };

    let (doc_width, doc_height) = if root_wm == WritingMode::VerticalRl {
        let res = ctx.layout_vertical_rl_block(root_id, 0.0, 0.0, cfg.viewport_height, true, true);
        let dx = cfg.viewport_width - res.border_width;
        if dx.abs() > 1e-6 {
            ctx.shift_subtree_x(root_id, dx);
        }
        (
            res.border_width.max(cfg.viewport_width),
            cfg.viewport_height,
        )
    } else {
        let root_res = ctx.layout_block(root_id, 0.0, 0.0, cfg.viewport_width, true);
        (
            cfg.viewport_width,
            root_res.border_height.max(cfg.viewport_height),
        )
    };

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
        width: doc_width,
        height: doc_height,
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

        // 若本块建立了正交竖排流（水平父级中的 vertical-rl 容器），建立独立竖排 BFC 排版。
        if style.writing_mode == WritingMode::VerticalRl {
            return self.layout_orthogonal_vertical_block(id, avail_x, avail_y, &style);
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
            let inline_h = self.layout_inline_children(id, content_x, content_y, content_width);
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

    /// 水平父容器内的 `writing-mode: vertical-rl` 正交块盒（建立独立竖排 BFC）。
    fn layout_orthogonal_vertical_block(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        style: &ComputedStyle,
    ) -> BlockResult {
        let mt = style.margin[0];
        let mb = style.margin[2];
        let ml = style.margin[3];
        let box_x = avail_x + ml;
        let box_y = avail_y + mt;
        let containing_h = match style.height {
            LengthOrAuto::Px(h) => h,
            LengthOrAuto::Percent(p) => self.viewport_height * p / 100.0,
            LengthOrAuto::Auto => self.viewport_height,
        };
        let _ = self.layout_vertical_rl_block(id, box_x, box_y, containing_h, true, false);
        let rect = self.box_rects[&id];
        BlockResult {
            border_height: rect.height,
            margin_top: mt,
            margin_bottom: mb,
        }
    }

    /// 竖排（`vertical-rl`）块格式化上下文布局：块方向从右向左推进并折叠水平外边距，
    /// 行内方向自上而下排布列。
    fn layout_vertical_rl_block(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        containing_height: f64,
        is_bfc_root: bool,
        is_root_html: bool,
    ) -> VerticalBlockResult {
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
            return VerticalBlockResult {
                border_width: 0.0,
                margin_right: 0.0,
                margin_left: 0.0,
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

        let content_height = if is_root_html {
            (containing_height - bt - bb - pt - pb).max(0.0)
        } else {
            match style.height {
                LengthOrAuto::Px(h) => h,
                LengthOrAuto::Percent(p) => containing_height * p / 100.0,
                LengthOrAuto::Auto => (containing_height - mt - mb - bt - bb - pt - pb).max(0.0),
            }
        };
        let border_height = snap_layout_unit(content_height + bt + bb + pt + pb);
        let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
        let content_y = box_y + bt + pt;

        let has_right_barrier = is_bfc_root || pr > 0.0 || br > 0.0;
        let has_left_barrier = is_bfc_root || pl > 0.0 || bl > 0.0;

        let children = self.dom.node(id).children.clone();
        let has_block_child = children.iter().any(|&c| {
            matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && matches!(self.style(c).display, Display::Block | Display::Flex)
        });

        let explicit_w = match style.width {
            LengthOrAuto::Px(w) => Some(w),
            _ => None,
        };
        let content_x = origin_x + bl + pl;

        let (resolved_content_w, eff_mr, eff_ml) = if has_block_child {
            self.layout_vertical_rl_block_children(
                &children,
                content_x,
                content_y,
                content_height,
                explicit_w,
                mr,
                ml,
                has_right_barrier,
                has_left_barrier,
            )
        } else {
            let natural_w = self.layout_inline_vertical_rl(
                id,
                content_x,
                content_y,
                content_height,
                explicit_w,
            );
            (explicit_w.unwrap_or(natural_w), mr, ml)
        };

        let border_width = snap_layout_unit(resolved_content_w + bl + br + pl + pr);
        let rect = Rect {
            x: snap_layout_unit(origin_x),
            y: snap_layout_unit(box_y),
            width: border_width,
            height: border_height,
        };
        self.box_rects.insert(id, rect);
        self.push_box_paint_items(&style, rect);

        VerticalBlockResult {
            border_width,
            margin_right: eff_mr,
            margin_left: eff_ml,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_vertical_rl_block_children(
        &mut self,
        children: &[NodeId],
        content_x: f64,
        content_y: f64,
        content_height: f64,
        explicit_w: Option<f64>,
        self_mr: f64,
        self_ml: f64,
        has_right_barrier: bool,
        has_left_barrier: bool,
    ) -> (f64, f64, f64) {
        let mut first_child_mr: Option<f64> = None;
        let mut prev_ml: f64 = 0.0;
        let mut cursor_from_right: f64 = 0.0;
        let mut has_flow_child = false;
        let mut placed: Vec<(NodeId, f64, f64)> = Vec::new();

        for &child in children {
            if !matches!(self.dom.node(child).kind, NodeKind::Element { .. }) {
                continue;
            }
            if self.style(child).display == Display::None {
                self.layout_vertical_rl_block(child, 0.0, content_y, content_height, false, false);
                continue;
            }
            let res =
                self.layout_vertical_rl_block(child, 0.0, content_y, content_height, false, false);
            let right_offset = if !has_flow_child {
                first_child_mr = Some(res.margin_right);
                has_flow_child = true;
                let off = if has_right_barrier {
                    res.margin_right
                } else {
                    0.0
                };
                cursor_from_right = off + res.border_width;
                off
            } else {
                let collapsed = collapse_margins(prev_ml, res.margin_right);
                let off = cursor_from_right + collapsed;
                cursor_from_right = off + res.border_width;
                off
            };
            prev_ml = res.margin_left;
            placed.push((child, right_offset, res.border_width));
        }

        let eff_mr = if !has_right_barrier {
            first_child_mr.map_or(self_mr, |cmr| collapse_margins(self_mr, cmr))
        } else {
            self_mr
        };
        let (natural_w, eff_ml) = if has_left_barrier {
            let total = if has_flow_child {
                cursor_from_right + prev_ml
            } else {
                0.0
            };
            (total, self_ml)
        } else if has_flow_child {
            (cursor_from_right, collapse_margins(self_ml, prev_ml))
        } else {
            (0.0, self_ml)
        };

        let resolved_w = explicit_w.unwrap_or(natural_w);
        let content_right_x = content_x + resolved_w;
        for (child, right_offset, child_bw) in placed {
            let desired_x = content_right_x - right_offset - child_bw;
            let actual_x = self.box_rects[&child].x;
            let dx = desired_x - actual_x;
            if dx.abs() > 1e-6 {
                self.shift_subtree_x(child, dx);
            }
        }

        (resolved_w, eff_mr, eff_ml)
    }

    fn push_box_paint_items(&mut self, style: &ComputedStyle, rect: Rect) {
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
    }

    /// 水平平移可见子树（跳过 `display: none` 节点），用于竖排右对齐与水平外边距折叠对齐。
    fn shift_subtree_x(&mut self, root: NodeId, dx: f64) {
        if self.style(root).display == Display::None {
            return;
        }
        if let Some(rect) = self.box_rects.get_mut(&root) {
            rect.x = snap_layout_unit(rect.x + dx);
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.shift_subtree_x(c, dx),
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get_mut(&c) {
                        for rect_list in &mut tc.rects {
                            for r in rect_list {
                                r.x = snap_layout_unit(r.x + dx);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 垂直平移整个可见子树（跳过 `display: none` 节点），用于外边距折叠对齐。
    fn shift_subtree_y(&mut self, root: NodeId, dy: f64) {
        if self.style(root).display == Display::None {
            return;
        }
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
            false,
            &mut items,
            &mut logical_buf,
            &mut prev_was_space,
        );

        // 块尾空白折叠。
        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                logical_buf.truncate(popped.buf_start);
            }
        }
        if items.is_empty() {
            return 0.0;
        }

        // 计算基准行高与字体自身垂直框高（CSS 2.1 §10.8.1 half-leading）。
        let line_height = self.resolve_line_height(&container_style);
        let font_metrics = self.resolve_font_metrics(&container_style);
        let font_box_height = font_metrics.line_height_normal;
        let base_ascent = font_metrics.ascent;
        // 对齐 Blink `FontHeight::AddLeading`：半行距向下取整到整数 CSS px。
        let half_leading = ((line_height - font_box_height) / 2.0).floor();

        let lines =
            self.compute_line_breaks(&items, &logical_buf, &container_style, max_width, false);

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
                font_metrics,
                half_leading,
                base_ascent,
                is_last_line,
                &mut inline_elem_bounds,
            );
            line_edges.push(edges);
        }

        // CSS Text 3 / Blink `Range::getClientRects()`：断行处被折叠的行尾空格在当前行尾
        // 与下一行首个逻辑字素簇的逻辑起点各产出零宽矩形。
        self.emit_wrapped_space_rects(
            &items,
            &lines,
            &line_edges,
            &container_style,
            origin_x,
            origin_y,
            max_width,
            line_height,
            font_box_height,
            half_leading,
        );

        for (elem_id, rect) in inline_elem_bounds {
            if elem_id != container_id {
                self.box_rects.insert(elem_id, rect);
            }
        }

        (line_count as f64) * line_height
    }

    /// 在 `vertical-rl` 行内格式化上下文中排版元素 `container_id` 的所有列，返回自然总宽度。
    fn layout_inline_vertical_rl(
        &mut self,
        container_id: NodeId,
        content_x: f64,
        content_y: f64,
        max_height: f64,
        explicit_width: Option<f64>,
    ) -> f64 {
        let container_style = self.style(container_id).clone();
        let mut items: Vec<InlineItem> = Vec::new();
        let mut logical_buf = String::new();
        let mut prev_was_space = true;

        self.collect_inline_items(
            container_id,
            true,
            &mut items,
            &mut logical_buf,
            &mut prev_was_space,
        );

        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                logical_buf.truncate(popped.buf_start);
            }
        }
        if items.is_empty() {
            return 0.0;
        }

        let line_height = self.resolve_line_height(&container_style);
        let font_metrics = self.resolve_font_metrics(&container_style);
        let font_box_width = font_metrics.line_height_normal;
        // `vertical-rl` 下 block-start 位于右侧、block-end 位于左侧：
        // 右侧分得 floor((lh - h) / 2)，左侧分得 ceil((lh - h) / 2)。
        let left_half_leading = ((line_height - font_box_width) / 2.0).ceil();

        let lines =
            self.compute_line_breaks(&items, &logical_buf, &container_style, max_height, true);
        let col_count = lines.len();
        let natural_w = (col_count as f64) * line_height;
        let total_w = explicit_width.unwrap_or(natural_w);

        let mut inline_elem_bounds: BTreeMap<NodeId, Rect> = BTreeMap::new();
        for (col_idx, range) in lines.iter().enumerate() {
            let col_x = content_x + total_w - ((col_idx + 1) as f64) * line_height;
            let trim_end = trim_trailing_spaces(&items, range.start, range.end);
            let col_items = &items[range.start..trim_end];
            if col_items.is_empty() {
                continue;
            }
            self.place_single_vertical_column(
                col_items,
                &container_style,
                col_x,
                content_y,
                font_box_width,
                left_half_leading,
                &mut inline_elem_bounds,
            );
        }

        for (elem_id, rect) in inline_elem_bounds {
            if elem_id != container_id {
                self.box_rects.insert(elem_id, rect);
            }
        }

        natural_w
    }

    fn resolve_font_metrics(&self, style: &ComputedStyle) -> FontMetrics {
        self.fonts.primary_font(&style.font_family).map_or_else(
            || {
                let asc = (style.font_size * 0.8).round();
                let desc = (style.font_size * 0.2).round();
                FontMetrics {
                    ascent: asc,
                    descent: desc,
                    line_gap: 0.0,
                    line_height_normal: (style.font_size * 1.2).round(),
                    typo_ascent: asc,
                    typo_descent: desc,
                }
            },
            |f| f.metrics(style.font_size),
        )
    }

    /// 通用断行算法（水平/竖排共用 ICU4X 词典断行与真实整形测量）。
    fn compute_line_breaks(
        &self,
        items: &[InlineItem],
        logical_buf: &str,
        container_style: &ComputedStyle,
        max_inline_size: f64,
        vertical: bool,
    ) -> Vec<std::ops::Range<usize>> {
        let break_bytes = line_break_opportunities(
            logical_buf,
            container_style.line_break,
            container_style.word_break,
        );

        let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
        let mut line_start: usize = 0;

        while line_start < items.len() {
            while line_start < items.len() && items[line_start].is_space() {
                line_start += 1;
            }
            if line_start >= items.len() {
                break;
            }

            let mut best_end = line_start + 1;
            let mut idx = line_start;
            while idx < items.len() {
                let next_idx = idx + 1;
                let is_break_after = next_idx == items.len()
                    || break_bytes.contains(&items[idx].buf_end)
                    || items[idx].is_soft_hyphen();
                if is_break_after {
                    let trim_end = trim_trailing_spaces(items, line_start, next_idx);
                    let w = self.measure_line_inline_size(&items[line_start..trim_end], vertical);
                    if w <= max_inline_size + (1.0 / 64.0) {
                        best_end = next_idx;
                    } else if best_end == line_start + 1 && idx == line_start {
                        best_end = next_idx;
                        break;
                    } else {
                        break;
                    }
                }
                idx = next_idx;
            }

            // 若整段第一个可断点就超宽：在 `overflow-wrap: break-word / anywhere` 下于词内按字素簇截断，
            // 否则将完整不可断词放入本行避免死循环。
            if best_end == line_start + 1 && best_end < items.len() {
                let is_legal = break_bytes.contains(&items[best_end - 1].buf_end)
                    || items[best_end - 1].is_soft_hyphen();
                if !is_legal {
                    let allow_midword = matches!(
                        container_style.overflow_wrap,
                        OverflowWrap::BreakWord | OverflowWrap::Anywhere
                    );
                    if allow_midword {
                        let mut fit_end = line_start + 1;
                        while fit_end < items.len() {
                            let w = self
                                .measure_line_inline_size(&items[line_start..=fit_end], vertical);
                            if w <= max_inline_size + (1.0 / 64.0) {
                                fit_end += 1;
                            } else {
                                break;
                            }
                        }
                        best_end = fit_end;
                    } else {
                        let mut forced = best_end;
                        while forced < items.len()
                            && !break_bytes.contains(&items[forced - 1].buf_end)
                            && !items[forced - 1].is_soft_hyphen()
                        {
                            forced += 1;
                        }
                        best_end = forced;
                    }
                }
            }

            lines.push(line_start..best_end);
            line_start = best_end;
        }
        lines
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_wrapped_space_rects(
        &mut self,
        items: &[InlineItem],
        lines: &[std::ops::Range<usize>],
        line_edges: &[(f64, f64)],
        container_style: &ComputedStyle,
        origin_x: f64,
        origin_y: f64,
        max_width: f64,
        line_height: f64,
        font_box_height: f64,
        half_leading: f64,
    ) {
        let line_count = lines.len();
        for (line_idx, range) in lines.iter().enumerate() {
            if line_idx + 1 == line_count {
                continue;
            }
            let trim_end = trim_trailing_spaces(items, range.start, range.end);
            if trim_end >= range.end {
                continue;
            }
            let line_y = origin_y + (line_idx as f64) * line_height;
            let next_line_y = origin_y + ((line_idx + 1) as f64) * line_height;
            let (line_start_x, line_end_x) = line_edges[line_idx];
            let next_start_x = self.next_line_logical_caret_x(
                items,
                &lines[line_idx + 1],
                origin_x,
                max_width,
                container_style.direction,
            );

            for ws in &items[trim_end..range.end] {
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    is_space: true,
                    ..
                } = ws.payload
                {
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        let end_x = match container_style.direction {
                            Direction::Ltr => ceil_layout_unit(line_end_x),
                            Direction::Rtl => floor_layout_unit(line_start_x),
                        };
                        tc.rects[cluster_idx].push(Rect {
                            x: end_x,
                            y: snap_layout_unit(line_y + half_leading),
                            width: 0.0,
                            height: snap_layout_unit(font_box_height),
                        });
                        tc.rects[cluster_idx].push(Rect {
                            x: next_start_x,
                            y: snap_layout_unit(next_line_y + half_leading),
                            width: 0.0,
                            height: snap_layout_unit(font_box_height),
                        });
                    }
                }
            }
        }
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
            .find(|it| !it.is_space() && !it.shaped_text.is_empty())
        else {
            return fallback;
        };
        let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } = first.payload
        else {
            return fallback;
        };
        let Some(rect) = self
            .text_clusters
            .get(&text_node_id)
            .and_then(|tc| tc.rects.get(cluster_idx))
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
        &mut self,
        elem_id: NodeId,
        vertical: bool,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        let style = self.style(elem_id).clone();
        if style.display == Display::None {
            self.box_rects.insert(elem_id, zero_rect());
            return;
        }
        let lang = self.dom.effective_lang(elem_id);
        let children = self.dom.node(elem_id).children.clone();
        for child in children {
            match &self.dom.node(child).kind {
                NodeKind::Element { .. } => {
                    let cstyle = self.style(child).clone();
                    if cstyle.display == Display::None {
                        self.box_rects.insert(child, zero_rect());
                    } else if cstyle.display == Display::Ruby {
                        self.collect_ruby_columns(child, vertical, items, buf, prev_was_space);
                    } else if vertical && cstyle.text_combine_upright == TextCombineUpright::All {
                        self.collect_text_combine(child, items, buf, prev_was_space);
                    } else {
                        self.collect_inline_items(child, vertical, items, buf, prev_was_space);
                    }
                }
                NodeKind::Text(_) => {
                    let slices = match self.text_clusters.get(&child) {
                        Some(tc) => tc.slices.clone(),
                        None => continue,
                    };
                    for (cluster_idx, slice) in slices.iter().enumerate() {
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
                                owner_elem: elem_id,
                                shaped_text: " ".to_owned(),
                                buf_start,
                                buf_end,
                                payload: InlinePayload::Text {
                                    text_node_id: child,
                                    cluster_idx,
                                    is_space: true,
                                    is_soft_hyphen: false,
                                },
                            });
                            continue;
                        }
                        *prev_was_space = false;
                        let is_shy = slice.text == "\u{00AD}";
                        let prev_was_alnum =
                            buf.chars().next_back().is_some_and(char::is_alphanumeric);
                        let transformed = if style.text_transform == TextTransform::Capitalize {
                            capitalize_cluster(&slice.text, prev_was_alnum, lang.as_deref())
                        } else {
                            apply_text_transform(&slice.text, style.text_transform, lang.as_deref())
                        };
                        let buf_start = buf.len();
                        if !is_shy {
                            buf.push_str(&transformed);
                        }
                        let buf_end = buf.len();
                        items.push(InlineItem {
                            owner_elem: elem_id,
                            shaped_text: if is_shy { String::new() } else { transformed },
                            buf_start,
                            buf_end,
                            payload: InlinePayload::Text {
                                text_node_id: child,
                                cluster_idx,
                                is_space: false,
                                is_soft_hyphen: is_shy,
                            },
                        });
                    }
                }
                _ => {}
            }
        }
    }

    /// 将 `<ruby>` 内部子节点成对收集为 `RubyColumn`（基文 + 可选 `<rt>`，跳过 `<rp>`）。
    fn collect_ruby_columns(
        &mut self,
        ruby_id: NodeId,
        vertical: bool,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        let ruby_style = self.style(ruby_id).clone();
        let lang = self.dom.effective_lang(ruby_id);
        let children = self.dom.node(ruby_id).children.clone();

        let mut raw_cols: Vec<(Vec<InlineItem>, Option<NodeId>, Vec<InlineItem>)> = Vec::new();
        let mut cur_base: Vec<InlineItem> = Vec::new();
        let mut base_buf = String::new();
        let mut base_prev_ws = false;

        for child in children {
            match &self.dom.node(child).kind {
                NodeKind::Element { .. } => {
                    let cstyle = self.style(child).clone();
                    if cstyle.display == Display::None {
                        self.box_rects.insert(child, zero_rect());
                    } else if cstyle.display == Display::RubyText {
                        let mut rt_items: Vec<InlineItem> = Vec::new();
                        let mut rt_buf = String::new();
                        let mut rt_prev_ws = true;
                        self.collect_inline_items(
                            child,
                            vertical,
                            &mut rt_items,
                            &mut rt_buf,
                            &mut rt_prev_ws,
                        );
                        while rt_items.last().is_some_and(InlineItem::is_space) {
                            rt_items.pop();
                        }
                        raw_cols.push((std::mem::take(&mut cur_base), Some(child), rt_items));
                        base_buf.clear();
                        base_prev_ws = false;
                    } else {
                        self.collect_inline_items(
                            child,
                            vertical,
                            &mut cur_base,
                            &mut base_buf,
                            &mut base_prev_ws,
                        );
                    }
                }
                NodeKind::Text(_) => {
                    let slices = match self.text_clusters.get(&child) {
                        Some(tc) => tc.slices.clone(),
                        None => continue,
                    };
                    for (cluster_idx, slice) in slices.iter().enumerate() {
                        let is_ws = slice
                            .text
                            .chars()
                            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
                        if is_ws {
                            continue;
                        }
                        let transformed = apply_text_transform(
                            &slice.text,
                            ruby_style.text_transform,
                            lang.as_deref(),
                        );
                        let bs = base_buf.len();
                        base_buf.push_str(&transformed);
                        let be = base_buf.len();
                        cur_base.push(InlineItem {
                            owner_elem: ruby_id,
                            shaped_text: transformed,
                            buf_start: bs,
                            buf_end: be,
                            payload: InlinePayload::Text {
                                text_node_id: child,
                                cluster_idx,
                                is_space: false,
                                is_soft_hyphen: false,
                            },
                        });
                    }
                }
                _ => {}
            }
        }
        if !cur_base.is_empty() {
            raw_cols.push((cur_base, None, Vec::new()));
        }

        let col_total = raw_cols.len();
        for (ci, (base_items, rt_elem, rt_items)) in raw_cols.into_iter().enumerate() {
            let base_text: String = base_items
                .iter()
                .map(|it| it.shaped_text.as_str())
                .collect();
            let buf_start = buf.len();
            if base_text.is_empty() {
                buf.push('\u{FFFC}');
            } else {
                buf.push_str(&base_text);
            }
            let buf_end = buf.len();
            *prev_was_space = false;
            items.push(InlineItem {
                owner_elem: ruby_id,
                shaped_text: base_text,
                buf_start,
                buf_end,
                payload: InlinePayload::RubyColumn {
                    ruby_elem: ruby_id,
                    is_first_in_ruby: ci == 0,
                    is_last_in_ruby: ci + 1 == col_total,
                    base_items,
                    rt_elem,
                    rt_items,
                },
            });
        }
    }

    /// 收集竖排 `text-combine-upright: all`（纵中横）原子单元。
    fn collect_text_combine(
        &mut self,
        tcy_id: NodeId,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        let mut children: Vec<InlineItem> = Vec::new();
        let mut tcy_buf = String::new();
        let mut tcy_ws = true;
        self.collect_inline_items(tcy_id, false, &mut children, &mut tcy_buf, &mut tcy_ws);
        while children.last().is_some_and(InlineItem::is_space) {
            children.pop();
        }
        let buf_start = buf.len();
        buf.push('\u{FFFC}');
        let buf_end = buf.len();
        *prev_was_space = false;
        items.push(InlineItem {
            owner_elem: tcy_id,
            shaped_text: tcy_buf,
            buf_start,
            buf_end,
            payload: InlinePayload::TextCombine {
                elem_id: tcy_id,
                children,
            },
        });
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

    /// 整形测量单行（或单列）候选切片的总行进尺寸（水平为宽，竖排为高）。
    fn measure_line_inline_size(&self, line_items: &[InlineItem], vertical: bool) -> f64 {
        if line_items.is_empty() {
            return 0.0;
        }
        let mut total: f64 = 0.0;
        let mut i: usize = 0;
        while i < line_items.len() {
            match &line_items[i].payload {
                InlinePayload::Text { .. } => {
                    let start = i;
                    while i < line_items.len() && line_items[i].is_plain_text() {
                        i += 1;
                    }
                    let prev_ch = prev_line_char(line_items, start);
                    let next_ch = next_line_char(line_items, i);
                    let indices: Vec<usize> = (start..i).collect();
                    let subruns =
                        self.split_indexed_style_font_runs(line_items, &indices, vertical);
                    for sub in subruns {
                        total += self.measure_subrun(&sub, vertical, prev_ch, next_ch);
                    }
                }
                InlinePayload::RubyColumn { .. } => {
                    let m = self.measure_ruby_column(line_items, i, vertical);
                    total += m.advance;
                    i += 1;
                }
                InlinePayload::TextCombine { elem_id, .. } => {
                    total += self.style(*elem_id).font_size;
                    i += 1;
                }
            }
        }
        total
    }

    fn measure_subrun(
        &self,
        sub: &StyledFontSubrun,
        vertical: bool,
        prev_char: Option<char>,
        next_char: Option<char>,
    ) -> f64 {
        let style = self.style(sub.owner_elem);
        let Some(font) = self.fonts.get(&sub.font_family) else {
            return 0.0;
        };
        let lang = self.dom.effective_lang(sub.owner_elem);
        let shape_vert = vertical && sub.upright;
        let shaped = shape_run(
            &sub.text,
            font,
            ShapeOptions {
                font_size: style.font_size,
                font_weight: style.font_weight,
                rtl: !vertical && style.direction == Direction::Rtl,
                vertical: shape_vert,
                lang: lang.as_deref(),
                letter_spacing: style.letter_spacing,
                word_spacing: style.word_spacing,
                han_kerning: (!vertical || sub.upright)
                    && style.text_spacing_trim == TextSpacingTrim::Normal,
                prev_char,
                next_char,
                extra_features: &[],
            },
        );
        shaped.total_advance
    }

    /// 整形一组纯文本 `InlineItem` 并返回每个 item 的行进尺寸列表。
    fn shape_plain_items_advances(&self, items: &[InlineItem], vertical: bool) -> Vec<f64> {
        let mut out = vec![0.0_f64; items.len()];
        if items.is_empty() {
            return out;
        }
        let indices: Vec<usize> = (0..items.len()).collect();
        let subruns = self.split_indexed_style_font_runs(items, &indices, vertical);
        for sub in subruns {
            let style = self.style(sub.owner_elem);
            let Some(font) = self.fonts.get(&sub.font_family) else {
                continue;
            };
            let lang = self.dom.effective_lang(sub.owner_elem);
            let shape_vert = vertical && sub.upright;
            let shaped = shape_run(
                &sub.text,
                font,
                ShapeOptions {
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    rtl: false,
                    vertical: shape_vert,
                    lang: lang.as_deref(),
                    letter_spacing: style.letter_spacing,
                    word_spacing: style.word_spacing,
                    han_kerning: (!vertical || sub.upright)
                        && style.text_spacing_trim == TextSpacingTrim::Normal,
                    prev_char: None,
                    next_char: None,
                    extra_features: &[],
                },
            );
            let advs =
                distribute_glyph_advances(&shaped.glyphs, &sub.local_ranges, false, shape_vert);
            for (&li, adv) in sub.item_indices.iter().zip(advs) {
                out[li] = adv;
            }
        }
        out
    }

    /// 测量 `line_items[idx]` 对应的 `RubyColumn` 的基文/注音宽度、space-around 分配与探出量。
    fn measure_ruby_column(
        &self,
        line_items: &[InlineItem],
        idx: usize,
        vertical: bool,
    ) -> MeasuredRuby {
        let InlinePayload::RubyColumn {
            ruby_elem,
            is_first_in_ruby,
            is_last_in_ruby,
            base_items,
            rt_elem,
            rt_items,
        } = &line_items[idx].payload
        else {
            return MeasuredRuby::empty();
        };

        let base_nat_advs = self.shape_plain_items_advances(base_items, vertical);
        let rt_nat_advs = self.shape_plain_items_advances(rt_items, vertical);
        let base_nat: f64 = base_nat_advs.iter().sum::<f64>();
        let rt_nat: f64 = rt_nat_advs.iter().sum::<f64>();
        let col_size = base_nat.max(rt_nat);

        let base_texts: Vec<&str> = base_items
            .iter()
            .map(|it| it.shaped_text.as_str())
            .collect();
        let rt_texts: Vec<&str> = rt_items.iter().map(|it| it.shaped_text.as_str()).collect();
        let (base_advs, base_inset) =
            distribute_ruby_space_around(&base_texts, &base_nat_advs, col_size);
        let (rt_advs, _rt_inset) = distribute_ruby_space_around(&rt_texts, &rt_nat_advs, col_size);

        let base_fs = self.style(*ruby_elem).font_size;
        let rt_fs = rt_elem.map_or(base_fs * 0.5, |id| self.style(id).font_size);

        let can_start = *is_first_in_ruby
            && idx > 0
            && line_items[idx - 1].is_plain_text()
            && self.style(line_items[idx - 1].owner_elem).font_size >= rt_fs;
        let can_end = *is_last_in_ruby
            && idx + 1 < line_items.len()
            && line_items[idx + 1].is_plain_text()
            && self.style(line_items[idx + 1].owner_elem).font_size >= rt_fs;
        let (start_overhang, end_overhang) = if rt_nat > base_nat {
            compute_ruby_overhang(base_inset, rt_fs, can_start, can_end)
        } else {
            (0.0, 0.0)
        };

        MeasuredRuby {
            col_size,
            start_overhang,
            advance: (col_size - start_overhang - end_overhang).max(0.0),
            base_advs,
            rt_advs,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place_single_line(
        &mut self,
        line_items: &[InlineItem],
        container_style: &ComputedStyle,
        origin_x: f64,
        line_y: f64,
        max_width: f64,
        font_metrics: FontMetrics,
        half_leading: f64,
        base_ascent: f64,
        is_last_line: bool,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, f64) {
        let has_ruby = line_items
            .iter()
            .any(|it| matches!(it.payload, InlinePayload::RubyColumn { .. }));
        if has_ruby {
            return self.place_single_line_with_ruby(
                line_items,
                container_style,
                origin_x,
                line_y,
                max_width,
                font_metrics,
                half_leading,
                inline_elem_bounds,
            );
        }

        let font_box_height = font_metrics.line_height_normal;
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
            let mut run_indices: Vec<usize> = Vec::new();
            for (idx, &(bs, be)) in item_byte_ranges.iter().enumerate() {
                let in_range = if bs < be {
                    bs >= bidi_run.byte_start && be <= bidi_run.byte_end
                } else {
                    bs >= bidi_run.byte_start && bs < bidi_run.byte_end
                };
                if in_range {
                    run_indices.push(idx);
                }
            }
            if run_indices.is_empty() {
                continue;
            }

            let subruns = self.split_indexed_style_font_runs(line_items, &run_indices, false);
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
                let lang = self.dom.effective_lang(sub.owner_elem);
                let first_li = sub.item_indices[0];
                let last_li = *sub.item_indices.last().expect("非空");
                let shaped = shape_run(
                    &sub.text,
                    font,
                    ShapeOptions {
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        rtl: bidi_run.rtl,
                        vertical: false,
                        lang: lang.as_deref(),
                        letter_spacing: style.letter_spacing,
                        word_spacing: style.word_spacing,
                        han_kerning: style.text_spacing_trim == TextSpacingTrim::Normal,
                        prev_char: prev_line_char(line_items, first_li),
                        next_char: next_line_char(line_items, last_li + 1),
                        extra_features: &[],
                    },
                );

                let item_advs = distribute_glyph_advances(
                    &shaped.glyphs,
                    &sub.local_ranges,
                    bidi_run.rtl,
                    false,
                );

                let mut cluster_advances: Vec<(usize, f64)> =
                    Vec::with_capacity(sub.item_indices.len());
                if bidi_run.rtl {
                    for (&li, &adv) in sub.item_indices.iter().zip(item_advs.iter()).rev() {
                        if line_items[li].is_space() {
                            space_count += 1;
                        }
                        cluster_advances.push((li, adv));
                    }
                } else {
                    for (&li, &adv) in sub.item_indices.iter().zip(item_advs.iter()) {
                        if line_items[li].is_space() {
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

        // 4. 计算水平对齐起始 x 与两端对齐额外词距（支持 `text-align-last`）。
        let effective_align = if is_last_line {
            container_style
                .text_align_last
                .unwrap_or(container_style.text_align)
        } else {
            container_style.text_align
        };
        let should_justify = effective_align == TextAlign::Justify
            && (!is_last_line || container_style.text_align_last == Some(TextAlign::Justify));
        let extra_space_per_gap = if should_justify && space_count > 0 && max_width > line_width {
            (max_width - line_width) / (space_count as f64)
        } else {
            0.0
        };
        let aligned_width = line_width + extra_space_per_gap * (space_count as f64);
        let start_x = compute_horizontal_start_x(
            origin_x,
            max_width,
            aligned_width,
            effective_align,
            container_style.direction,
        );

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
                let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    is_space,
                    is_soft_hyphen,
                } = it.payload
                else {
                    continue;
                };
                if is_soft_hyphen {
                    let rect = Rect {
                        x: floor_layout_unit(local_x),
                        y: text_top_y,
                        width: 0.0,
                        height: snap_layout_unit(font_box_height),
                    };
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                    continue;
                }
                if is_space {
                    piece_spaces += 1;
                }
                let width = adv + if is_space { extra_space_per_gap } else { 0.0 };
                let x0 = floor_layout_unit(local_x);
                let x1 = ceil_layout_unit(local_x + width);
                let rect = Rect {
                    x: x0,
                    y: text_top_y,
                    width: snap_layout_unit((x1 - x0).max(0.0)),
                    height: snap_layout_unit(font_box_height),
                };
                if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                    tc.rects[cluster_idx].push(rect);
                }
                record_inline_bound(inline_elem_bounds, it.owner_elem, rect);
                local_x += width;
            }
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
        }
        (start_x, cursor_x)
    }

    /// 排布包含 `<ruby>` 列的水平行（依次处理普通文本片段与 Ruby 列并支持 overhang）。
    #[allow(clippy::too_many_arguments)]
    fn place_single_line_with_ruby(
        &mut self,
        line_items: &[InlineItem],
        container_style: &ComputedStyle,
        origin_x: f64,
        line_y: f64,
        max_width: f64,
        font_metrics: FontMetrics,
        half_leading: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, f64) {
        let font_box_height = font_metrics.line_height_normal;
        let line_width = self.measure_line_inline_size(line_items, false);
        let start_x = compute_horizontal_start_x(
            origin_x,
            max_width,
            line_width,
            container_style.text_align,
            container_style.direction,
        );
        let text_top_y = snap_layout_unit(line_y + half_leading);

        let mut cursor_x = start_x;
        let mut i: usize = 0;
        while i < line_items.len() {
            match &line_items[i].payload {
                InlinePayload::Text { .. } => {
                    let start = i;
                    while i < line_items.len() && line_items[i].is_plain_text() {
                        i += 1;
                    }
                    let slice = &line_items[start..i];
                    let advs = self.shape_plain_items_advances(slice, false);
                    let mut local_x = cursor_x;
                    for (it, adv) in slice.iter().zip(advs) {
                        if let InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            ..
                        } = it.payload
                        {
                            let x0 = floor_layout_unit(local_x);
                            let x1 = ceil_layout_unit(local_x + adv);
                            let rect = Rect {
                                x: x0,
                                y: text_top_y,
                                width: snap_layout_unit((x1 - x0).max(0.0)),
                                height: snap_layout_unit(font_box_height),
                            };
                            if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                                tc.rects[cluster_idx].push(rect);
                            }
                            record_inline_bound(inline_elem_bounds, it.owner_elem, rect);
                            local_x += adv;
                        }
                    }
                    cursor_x = snap_layout_unit(local_x);
                }
                InlinePayload::RubyColumn { .. } => {
                    let m = self.measure_ruby_column(line_items, i, false);
                    self.place_ruby_column_horizontal(
                        &line_items[i],
                        &m,
                        cursor_x,
                        text_top_y,
                        font_metrics,
                        inline_elem_bounds,
                    );
                    cursor_x = snap_layout_unit(cursor_x + m.advance);
                    i += 1;
                }
                InlinePayload::TextCombine { .. } => {
                    i += 1;
                }
            }
        }
        (start_x, cursor_x)
    }

    fn place_ruby_column_horizontal(
        &mut self,
        item: &InlineItem,
        m: &MeasuredRuby,
        cursor_x: f64,
        text_top_y: f64,
        base_metrics: FontMetrics,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let InlinePayload::RubyColumn {
            ruby_elem,
            base_items,
            rt_elem,
            rt_items,
            ..
        } = &item.payload
        else {
            return;
        };

        let base_h = snap_layout_unit(base_metrics.line_height_normal);
        let col_start_x = cursor_x - m.start_overhang;

        // 放置基文字素簇。
        let mut bx = col_start_x;
        for (bit, &adv) in base_items.iter().zip(m.base_advs.iter()) {
            if let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = bit.payload
            {
                let x0 = floor_layout_unit(bx);
                let x1 = ceil_layout_unit(bx + adv);
                let rect = Rect {
                    x: x0,
                    y: text_top_y,
                    width: snap_layout_unit((x1 - x0).max(0.0)),
                    height: base_h,
                };
                if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                    tc.rects[cluster_idx].push(rect);
                }
                bx += adv;
            }
        }

        // 记录 `<ruby>` 元素的行内占用框（扣除 overhang 后的行内前进跨度）。
        let ruby_x0 = snap_layout_unit(cursor_x);
        let ruby_x1 = snap_layout_unit(cursor_x + m.advance);
        let ruby_rect = Rect {
            x: ruby_x0,
            y: text_top_y,
            width: snap_layout_unit((ruby_x1 - ruby_x0).max(0.0)),
            height: base_h,
        };
        record_inline_bound(inline_elem_bounds, *ruby_elem, ruby_rect);

        // 放置 `<rt>` 盒与其注音字素簇。
        if let Some(rt_id) = rt_elem {
            let rt_style = self.style(*rt_id).clone();
            let rt_metrics = self.resolve_font_metrics(&rt_style);
            let under = self.style(*ruby_elem).ruby_position == RubyPosition::Under;
            let (rt_y, rt_h) = horizontal_rt_vertical_span(
                text_top_y,
                base_metrics,
                rt_metrics,
                rt_items.is_empty(),
                under,
            );
            let rt_y = snap_layout_unit(rt_y);
            let rt_h = snap_layout_unit(rt_h);
            let mut rx = col_start_x;
            for (rit, &adv) in rt_items.iter().zip(m.rt_advs.iter()) {
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = rit.payload
                {
                    let x0 = floor_layout_unit(rx);
                    let x1 = ceil_layout_unit(rx + adv);
                    let rect = Rect {
                        x: x0,
                        y: rt_y,
                        width: snap_layout_unit((x1 - x0).max(0.0)),
                        height: rt_h,
                    };
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                    rx += adv;
                }
            }
            let rt_x0 = snap_layout_unit(col_start_x);
            let rt_x1 = snap_layout_unit(col_start_x + m.col_size);
            self.box_rects.insert(
                *rt_id,
                Rect {
                    x: rt_x0,
                    y: rt_y,
                    width: snap_layout_unit((rt_x1 - rt_x0).max(0.0)),
                    height: rt_h,
                },
            );
        }
    }

    /// 排布 `vertical-rl` 中的单列（支持直立 CJK、侧转拉丁、纵中横 `tcy` 与竖排 `<ruby>`）。
    #[allow(clippy::too_many_arguments)]
    fn place_single_vertical_column(
        &mut self,
        col_items: &[InlineItem],
        container_style: &ComputedStyle,
        col_x: f64,
        origin_y: f64,
        font_box_width: f64,
        half_leading: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let text_x = snap_layout_unit(col_x + half_leading);
        let box_w = snap_layout_unit(font_box_width);
        let mut cursor_y = origin_y;
        let mut i: usize = 0;

        while i < col_items.len() {
            match &col_items[i].payload {
                InlinePayload::Text { .. } => {
                    let start = i;
                    while i < col_items.len() && col_items[i].is_plain_text() {
                        i += 1;
                    }
                    cursor_y = self.place_vertical_text_slice(
                        col_items,
                        start,
                        i,
                        text_x,
                        box_w,
                        cursor_y,
                        inline_elem_bounds,
                    );
                }
                InlinePayload::TextCombine { .. } => {
                    let h = self.place_vertical_text_combine(
                        &col_items[i],
                        text_x,
                        box_w,
                        cursor_y,
                        inline_elem_bounds,
                    );
                    cursor_y += h;
                    i += 1;
                }
                InlinePayload::RubyColumn { .. } => {
                    let m = self.measure_ruby_column(col_items, i, true);
                    self.place_ruby_column_vertical(
                        &col_items[i],
                        &m,
                        container_style.font_size,
                        text_x,
                        box_w,
                        cursor_y,
                        inline_elem_bounds,
                    );
                    cursor_y += m.advance;
                    i += 1;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place_vertical_text_slice(
        &mut self,
        col_items: &[InlineItem],
        start: usize,
        end: usize,
        text_x: f64,
        box_w: f64,
        start_y: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let indices: Vec<usize> = (start..end).collect();
        let subruns = self.split_indexed_style_font_runs(col_items, &indices, true);
        let mut local_y = start_y;
        let mut prev_owner: Option<NodeId> = None;

        for sub in subruns {
            // 不同 DOM 元素片段边界按 LayoutUnit 向上对齐，同一元素内保持浮点累计（对齐 Blink NGTextFragment）。
            if prev_owner.is_some_and(|p| p != sub.owner_elem) {
                local_y = ceil_layout_unit(local_y);
            }
            prev_owner = Some(sub.owner_elem);

            let style = self.style(sub.owner_elem).clone();
            let Some(font) = self.fonts.get(&sub.font_family) else {
                continue;
            };
            let lang = self.dom.effective_lang(sub.owner_elem);
            let first_li = sub.item_indices[0];
            let last_li = *sub.item_indices.last().expect("非空");
            let shape_vert = sub.upright;
            let shaped = shape_run(
                &sub.text,
                font,
                ShapeOptions {
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    rtl: false,
                    vertical: shape_vert,
                    lang: lang.as_deref(),
                    letter_spacing: style.letter_spacing,
                    word_spacing: style.word_spacing,
                    han_kerning: sub.upright && style.text_spacing_trim == TextSpacingTrim::Normal,
                    prev_char: prev_line_char(col_items, first_li),
                    next_char: next_line_char(col_items, last_li + 1),
                    extra_features: &[],
                },
            );
            let advs =
                distribute_glyph_advances(&shaped.glyphs, &sub.local_ranges, false, shape_vert);
            let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(shaped.glyphs.len());
            let mut gy = local_y;
            let baseline_x = snap_layout_unit(text_x + box_w / 2.0);
            for g in &shaped.glyphs {
                let adv = g.inline_advance(shape_vert);
                abs_glyphs.push(PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: snap_layout_unit(baseline_x + g.x_offset),
                    y: snap_layout_unit(gy + g.y_offset),
                    x_advance: g.x_advance,
                    y_advance: g.y_advance,
                });
                gy += adv;
            }
            if !abs_glyphs.is_empty() {
                self.display_items.push(DisplayItem::GlyphRun {
                    font_family: shaped.font_family,
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    color: style.color,
                    baseline_y: baseline_x,
                    glyphs: abs_glyphs,
                });
            }
            for (&li, adv) in sub.item_indices.iter().zip(advs) {
                let it = &col_items[li];
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = it.payload
                {
                    let y0 = floor_layout_unit(local_y);
                    let y1 = ceil_layout_unit(local_y + adv);
                    let rect = Rect {
                        x: text_x,
                        y: y0,
                        width: box_w,
                        height: snap_layout_unit((y1 - y0).max(0.0)),
                    };
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                    record_inline_bound(inline_elem_bounds, it.owner_elem, rect);
                    local_y += adv;
                }
            }
        }
        local_y
    }

    fn place_vertical_text_combine(
        &mut self,
        item: &InlineItem,
        text_x: f64,
        box_w: f64,
        cur_y: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let InlinePayload::TextCombine { elem_id, children } = &item.payload else {
            return 0.0;
        };
        let style = self.style(*elem_id).clone();
        let em = style.font_size;
        let y0 = floor_layout_unit(cur_y);
        let tcy_rect = Rect {
            x: text_x,
            y: y0,
            width: box_w,
            height: snap_layout_unit(em),
        };
        record_inline_bound(inline_elem_bounds, *elem_id, tcy_rect);

        if children.is_empty() {
            return em;
        }
        let mut combined_text = String::new();
        let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(children.len());
        for ch in children {
            let s = combined_text.len();
            combined_text.push_str(&ch.shaped_text);
            let e = combined_text.len();
            ranges.push((s, e));
        }

        let Some(font) = pick_font_for_cluster(self.fonts, &style.font_family, &combined_text)
        else {
            return em;
        };
        let lang = self.dom.effective_lang(*elem_id);
        let comb = shape_text_combine(
            &combined_text,
            &ranges,
            font,
            em,
            style.font_weight,
            lang.as_deref(),
        );

        let mut gx = text_x + (box_w - comb.total_width) / 2.0;
        let baseline_y = snap_layout_unit(y0 + em * 0.85);
        let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(comb.glyphs.len());
        let mut ggx = gx;
        for g in &comb.glyphs {
            abs_glyphs.push(PositionedGlyph {
                glyph_id: g.glyph_id,
                x: snap_layout_unit(ggx + g.x_offset),
                y: snap_layout_unit(baseline_y - g.y_offset),
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            });
            ggx += g.x_advance;
        }
        if !abs_glyphs.is_empty() {
            self.display_items.push(DisplayItem::GlyphRun {
                font_family: font.family.clone(),
                font_size: em,
                font_weight: style.font_weight,
                color: style.color,
                baseline_y,
                glyphs: abs_glyphs,
            });
        }
        for (ch, w) in children.iter().zip(comb.cluster_widths) {
            if let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = ch.payload
            {
                let x0 = floor_layout_unit(gx);
                let x1 = ceil_layout_unit(gx + w);
                let rect = Rect {
                    x: x0,
                    y: y0,
                    width: snap_layout_unit((x1 - x0).max(0.0)),
                    height: snap_layout_unit(em),
                };
                if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                    tc.rects[cluster_idx].push(rect);
                }
                gx += w;
            }
        }
        em
    }

    #[allow(clippy::too_many_arguments)]
    fn place_ruby_column_vertical(
        &mut self,
        item: &InlineItem,
        m: &MeasuredRuby,
        base_font_size: f64,
        text_x: f64,
        box_w: f64,
        cursor_y: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let InlinePayload::RubyColumn {
            ruby_elem,
            base_items,
            rt_elem,
            rt_items,
            ..
        } = &item.payload
        else {
            return;
        };

        let col_start_y = cursor_y - m.start_overhang;
        let mut by = col_start_y;
        for (bit, &adv) in base_items.iter().zip(m.base_advs.iter()) {
            if let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = bit.payload
            {
                let y0 = floor_layout_unit(by);
                let y1 = ceil_layout_unit(by + adv);
                let rect = Rect {
                    x: text_x,
                    y: y0,
                    width: box_w,
                    height: snap_layout_unit((y1 - y0).max(0.0)),
                };
                if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                    tc.rects[cluster_idx].push(rect);
                }
                by += adv;
            }
        }

        let ruby_rect = Rect {
            x: text_x,
            y: snap_layout_unit(cursor_y),
            width: box_w,
            height: snap_layout_unit(m.advance),
        };
        record_inline_bound(inline_elem_bounds, *ruby_elem, ruby_rect);

        if let Some(rt_id) = rt_elem {
            let rt_style = self.style(*rt_id).clone();
            let rt_metrics = self.resolve_font_metrics(&rt_style);
            let under = self.style(*ruby_elem).ruby_position == RubyPosition::Under;
            let (rt_x, rt_w) = vertical_rl_rt_horizontal_span(
                text_x,
                box_w,
                base_font_size,
                rt_style.font_size,
                rt_metrics,
                rt_items.is_empty(),
                under,
            );
            let rt_x = snap_layout_unit(rt_x);
            let rt_w = snap_layout_unit(rt_w);
            let mut ry = col_start_y;
            for (rit, &adv) in rt_items.iter().zip(m.rt_advs.iter()) {
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = rit.payload
                {
                    let y0 = floor_layout_unit(ry);
                    let y1 = ceil_layout_unit(ry + adv);
                    let rect = Rect {
                        x: rt_x,
                        y: y0,
                        width: rt_w,
                        height: snap_layout_unit((y1 - y0).max(0.0)),
                    };
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                    ry += adv;
                }
            }
            self.box_rects.insert(
                *rt_id,
                Rect {
                    x: rt_x,
                    y: snap_layout_unit(col_start_y),
                    width: rt_w,
                    height: snap_layout_unit(m.col_size),
                },
            );
        }
    }

    fn split_indexed_style_font_runs(
        &self,
        line_items: &[InlineItem],
        indices: &[usize],
        vertical: bool,
    ) -> Vec<StyledFontSubrun> {
        let mut out: Vec<StyledFontSubrun> = Vec::new();
        for &li in indices {
            let it = &line_items[li];
            let is_shy = it.is_soft_hyphen();
            if it.shaped_text.is_empty() && !is_shy {
                continue;
            }
            let style = self.style(it.owner_elem);
            let font_family = if is_shy {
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
            let upright = if vertical {
                it.shaped_text
                    .chars()
                    .find(|c| !c.is_control())
                    .is_some_and(is_vertical_upright)
            } else {
                false
            };

            let can_merge = out.last().is_some_and(|prev: &StyledFontSubrun| {
                prev.owner_elem == it.owner_elem
                    && prev.font_family == font_family
                    && prev.upright == upright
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
                    upright,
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
        let rect = self.box_rects.get(&id).copied().unwrap_or_else(zero_rect);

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
    upright: bool,
    text: String,
    item_indices: Vec<usize>,
    local_ranges: Vec<(usize, usize)>,
}

struct MeasuredRuby {
    col_size: f64,
    start_overhang: f64,
    advance: f64,
    base_advs: Vec<f64>,
    rt_advs: Vec<f64>,
}

impl MeasuredRuby {
    fn empty() -> Self {
        Self {
            col_size: 0.0,
            start_overhang: 0.0,
            advance: 0.0,
            base_advs: Vec::new(),
            rt_advs: Vec::new(),
        }
    }
}

fn zero_rect() -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    }
}

fn compute_horizontal_start_x(
    origin_x: f64,
    max_width: f64,
    aligned_width: f64,
    text_align: TextAlign,
    direction: Direction,
) -> f64 {
    match text_align {
        TextAlign::Left => origin_x,
        TextAlign::Right => origin_x + (max_width - aligned_width),
        TextAlign::Center => origin_x + (max_width - aligned_width) / 2.0,
        TextAlign::Start | TextAlign::Justify => match direction {
            Direction::Ltr => origin_x,
            Direction::Rtl => origin_x + (max_width - aligned_width),
        },
        TextAlign::End => match direction {
            Direction::Ltr => origin_x + (max_width - aligned_width),
            Direction::Rtl => origin_x,
        },
    }
}

fn record_inline_bound(bounds: &mut BTreeMap<NodeId, Rect>, elem: NodeId, rect: Rect) {
    bounds
        .entry(elem)
        .and_modify(|b| *b = union_rect(*b, rect))
        .or_insert(rect);
}

fn prev_line_char(items: &[InlineItem], idx: usize) -> Option<char> {
    if idx == 0 {
        return None;
    }
    items[idx - 1].shaped_text.chars().next_back()
}

fn next_line_char(items: &[InlineItem], next_idx: usize) -> Option<char> {
    items.get(next_idx)?.shaped_text.chars().next()
}

/// 将 HarfBuzz 整形字形的前进宽度按 cluster 映射到子段内的每个字素簇；
/// 当单个连字字形覆盖多个连续字素簇（如 `ff`、`fi`）时，均分给所跨非空字素簇。
fn distribute_glyph_advances(
    glyphs: &[crate::text::ShapedGlyph],
    ranges: &[(usize, usize)],
    rtl: bool,
    vertical: bool,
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
        let adv = g.inline_advance(vertical);
        if let Some(last) = groups.last_mut() {
            if last.0 == pos {
                last.1 += adv;
                continue;
            }
        }
        groups.push((pos, adv));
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
    while end > start && items[end - 1].is_space() {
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
