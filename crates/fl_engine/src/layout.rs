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

use std::collections::{BTreeMap, BTreeSet};

use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Rect, Size, TextRun, SCHEMA};

use crate::display_list::{DisplayItem, DisplayList, PositionedGlyph};
use crate::dom::{DomTree, NodeId, NodeKind};
use crate::fonts::{FontMetrics, FontRegistry, LoadedFont};
use crate::hyphenation::HyphenationRegistry;
use crate::ruby::{
    compute_ruby_overhang, distribute_ruby_space_around, fit_text_combine,
    horizontal_rt_vertical_span, vertical_rl_rt_horizontal_span,
};
use crate::style::{
    AlignItems, ComputedStyle, Direction, Display, FlexDirection, Hyphens, JustifyContent,
    LengthOrAuto, LineBreak, LineHeight, OverflowWrap, RubyPosition, TextAlign, TextCombineUpright,
    TextSpacingTrim, TextTransform, WordBreak, WritingMode,
};
use crate::text::{
    apply_text_transform, bidi_visual_runs, capitalize_boundaries, capitalize_cluster,
    ceil_layout_unit, complex_break_tail, floor_layout_unit, is_vertical_upright,
    joins_initial_hyphen, line_break_opportunities_for_lang, pick_font_for_cluster,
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
    scripts: Vec<Option<icu_properties::Script>>,
    rects: Vec<Vec<Rect>>,
}

/// 在逻辑顺序里确定中性簇的文字系统。软换行或 bidi 分段后可能只剩数字和
/// 标点，此时不能仅根据文档语言选字形。每个文本节点只扫描一次。
fn cluster_scripts(slices: &[GraphemeSlice]) -> Vec<Option<icu_properties::Script>> {
    use icu_properties::{maps, Script};
    let scripts = maps::script();
    let strong = |slice: &GraphemeSlice| {
        slice
            .text
            .chars()
            .map(|c| scripts.get(c))
            .find(|s| !matches!(*s, Script::Common | Script::Inherited | Script::Unknown))
    };
    let mut current = None;
    slices
        .iter()
        .enumerate()
        .map(|(idx, slice)| {
            if let Some(script) = strong(slice) {
                current = Some(script);
            } else if slice.text.ends_with('\u{200d}') {
                // 空格后的 ZWJ 会落在前一簇。若与后面的字母分开整形，
                // 下一个文字系统就丢失了决定连接形的前文。
                current = slices.get(idx + 1).and_then(strong).or(current);
            }
            current
        })
        .collect()
}

#[test]
fn neutral_clusters_preserve_script_and_leading_joiner() {
    use icu_properties::Script;
    let latin = Some(Script::Latin);
    let arabic = Some(Script::Arabic);
    assert_eq!(
        cluster_scripts(&segment_graphemes("A 1.9:ب")),
        [latin, latin, latin, latin, latin, latin, arabic]
    );
    assert_eq!(
        cluster_scripts(&segment_graphemes("A \u{200d}ب")),
        [latin, arabic, arabic]
    );
    assert_eq!(cluster_scripts(&segment_graphemes("1.")), [None, None]);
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
    /// 单个 `<ruby>` 内部的一对（基文 + 可选 `<rt>`），宽于行末剩余空间时可按基文与注音同步断行拆分。
    RubyColumn {
        ruby_elem: NodeId,
        is_first_in_ruby: bool,
        is_last_in_ruby: bool,
        base_items: Vec<InlineItem>,
        rt_elem: Option<NodeId>,
        rt_items: Vec<InlineItem>,
        /// 多字注音柱断行拆分时，被裁剪在当前行 `<rt>` 末尾的折叠空格簇（行尾零宽矩形）。
        rt_trailing_spaces: Vec<(NodeId, usize)>,
        /// 多字注音柱断行拆分时，上一行 `<rt>` 尾随折叠空格在续行起点的零宽矩形。
        rt_leading_spaces: Vec<(NodeId, usize)>,
    },
    /// 竖排纵中横（`text-combine-upright: all`）原子单元。
    TextCombine {
        elem_id: NodeId,
        children: Vec<InlineItem>,
    },
    /// `<br>` 强制断行。
    ForcedBreak { elem_id: NodeId },
    /// 原子行内盒（`display: inline-block`）。
    Atomic { elem_id: NodeId },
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
    fn is_forced_break(&self) -> bool {
        matches!(self.payload, InlinePayload::ForcedBreak { .. })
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
    hyphenation: &'a HyphenationRegistry,
    viewport_width: f64,
    viewport_height: f64,
    box_rects: BTreeMap<NodeId, Rect>,
    /// `inline-block` 原子盒的外边距盒尺寸（行内排版前测得）。
    atomic_boxes: BTreeMap<NodeId, AtomicBox>,
    /// 由父级（flex / inline-block 收缩适应）指定的内容区宽度。
    width_override: BTreeMap<NodeId, f64>,
    /// 由父级（flex 交叉轴拉伸 / 主轴尺寸）指定的内容区高度。
    height_override: BTreeMap<NodeId, f64>,
    /// 当前水平行内格式化上下文收集时记下的折叠空白与空行内元素（见 [`CollapsedMark`]）。
    collapse_log: Option<Vec<CollapsedMark>>,
    /// 水平行内字素簇未取整的行内末端（逻辑方向），供折叠空白定位光标。
    cluster_caret_end: BTreeMap<(NodeId, usize), f64>,
    /// 当前水平块级格式化上下文中，前一行或上方外边距留出的可用注解空间（供 `text-emphasis` 吸收上侧溢出）。
    horizontal_annotation_space: f64,
    /// 当前竖排块级格式化上下文中，前一列或块起点外边距留出的可用注解空间。
    vertical_annotation_space: f64,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    display_items: Vec<DisplayItem>,
}

/// 外边距折叠量（CSS 2.1 §8.3.1：相邻外边距中正值取最大、负值取最小，二者相加）。
///
/// 用「正 / 负两路」而不是单个数值累积，保证三个以上外边距（含负值）折叠时满足结合律。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct MarginStrut {
    positive: f64,
    negative: f64,
}

impl MarginStrut {
    fn from_margin(m: f64) -> Self {
        let mut s = Self::default();
        s.append(m);
        s
    }

    fn append(&mut self, m: f64) {
        if m > 0.0 {
            self.positive = self.positive.max(m);
        } else {
            self.negative = self.negative.min(m);
        }
    }

    fn append_strut(&mut self, other: MarginStrut) {
        self.positive = self.positive.max(other.positive);
        self.negative = self.negative.min(other.negative);
    }

    fn joined(mut self, other: MarginStrut) -> Self {
        self.append_strut(other);
        self
    }

    fn value(self) -> f64 {
        self.positive + self.negative
    }
}

/// 单个水平块盒排版后的外边距折叠摘要。
struct BlockResult {
    /// 不含本盒外边距的 border-box 高度。
    border_height: f64,
    /// 向上传递的顶部折叠外边距。
    margin_top: MarginStrut,
    /// 向下传递的底部折叠外边距。
    margin_bottom: MarginStrut,
    /// CSS 2.1 §8.3.1：本盒没有行盒、高度为 0 且上下都没有边框 / 内边距时，
    /// 上下外边距相邻并「穿透」，与前后兄弟的外边距一起折叠。
    collapsed_through: bool,
    /// 最后一个行盒的基线，相对本盒 border-box 顶边（inline-block 基线用）。
    last_baseline: Option<f64>,
}

impl BlockResult {
    fn empty() -> Self {
        Self {
            border_height: 0.0,
            margin_top: MarginStrut::default(),
            margin_bottom: MarginStrut::default(),
            collapsed_through: true,
            last_baseline: None,
        }
    }
}

/// 块容器内一组流内子节点的排版结果。
struct FlowResult {
    box_y: f64,
    content_height: f64,
    margin_top: MarginStrut,
    margin_bottom: MarginStrut,
    /// 没有任何不可穿透的内容（无行盒、子盒全部穿透）。
    content_collapsible: bool,
    /// 最后一个行盒基线的绝对 y。
    last_baseline: Option<f64>,
}

/// 块容器子节点在块格式化上下文中的流内条目。
enum FlowEntry {
    /// 块级子元素。
    Block(NodeId),
    /// 连续的行内级内容（文本、行内元素），包成匿名块盒（CSS 2.1 §9.2.1.1）。
    Anonymous(Vec<NodeId>),
}

/// 行内格式化结果。
struct InlineResult {
    height: f64,
    line_count: usize,
    /// 最后一个行盒基线的绝对 y。
    last_baseline: Option<f64>,
}

/// 原子行内盒（`inline-block`）在行内方向排版前测得的外边距盒尺寸。
#[derive(Debug, Clone, Copy)]
struct AtomicBox {
    margin_width: f64,
    margin_height: f64,
    /// 基线距外边距盒顶边的距离（CSS 2.1 §10.8.1：最后一个行盒基线，没有则取下外边距边）。
    baseline: f64,
}

/// 行盒内某个盒在基线上下占用的高度（含半行距，Blink `FontHeight`）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct VExtent {
    ascent: f64,
    descent: f64,
}

impl VExtent {
    fn unite(&mut self, other: VExtent) {
        self.ascent = self.ascent.max(other.ascent);
        self.descent = self.descent.max(other.descent);
    }
}

/// 单行几何。
#[derive(Debug, Clone, Copy)]
struct LineGeom {
    baseline: f64,
    /// 同行下置注音共享的基线。空注音不单独占用行高。
    under_rt_baseline: Option<f64>,
}

/// 行内收集时没有生成行内项、但 Blink `getClientRects()` 仍给出零宽矩形的对象：
/// 被折叠的空白字素簇（所在文本节点另有可见字符时）与不含可见内容的行内元素。
/// 二者都落在其逻辑位置的光标处（前一个可见项的行内末端；没有时取下一个可见项的起点）。
#[derive(Debug, Clone, Copy)]
enum CollapsedMark {
    Space {
        text_node: NodeId,
        cluster_idx: usize,
        owner: NodeId,
        after_item: Option<usize>,
    },
    EmptyInline {
        elem: NodeId,
        after_item: Option<usize>,
    },
}

/// `hyphens: auto` 的一个断字点。
#[derive(Debug, Clone, Copy)]
struct HyphenPoint {
    /// 连字符取样式的元素（断点前一个字素簇所属元素）。
    owner: NodeId,
    /// 所在词首字节偏移。
    word_start: usize,
    /// 所在词是段落最后一个词，且段落不止一个词（Blink 不在行中断开它）。
    last_word_of_paragraph: bool,
}

/// 断行结果中的一行。
#[derive(Debug, Clone)]
struct LineInfo {
    range: std::ops::Range<usize>,
    /// 行尾因断字（`hyphens: auto` 或软连字符）插入连字符时，取其样式的元素。
    hyphen_owner: Option<NodeId>,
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
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
) -> Result<LayoutOutput, String> {
    let root_id = dom
        .document_element()
        .ok_or_else(|| "文档缺少 <html> 根元素".to_owned())?;

    let mut ctx = LayoutContext {
        dom,
        styles,
        fonts,
        hyphenation,
        viewport_width: cfg.viewport_width,
        viewport_height: cfg.viewport_height,
        box_rects: BTreeMap::new(),
        atomic_boxes: BTreeMap::new(),
        width_override: BTreeMap::new(),
        height_override: BTreeMap::new(),
        collapse_log: None,
        cluster_caret_end: BTreeMap::new(),
        horizontal_annotation_space: 0.0,
        vertical_annotation_space: 0.0,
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

    let (doc_width, doc_height) = if root_wm.is_vertical() {
        let res = ctx.layout_vertical_block(
            root_id,
            0.0,
            0.0,
            cfg.viewport_height,
            true,
            true,
            None,
            root_wm,
        );
        if root_wm == WritingMode::VerticalRl {
            let dx = cfg.viewport_width - res.border_width;
            if dx.abs() > 1e-6 {
                ctx.shift_subtree_x(root_id, dx);
            }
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
                        let scripts = cluster_scripts(&slices);
                        let rects = vec![Vec::new(); slices.len()];
                        self.text_clusters.insert(
                            c,
                            TextNodeClusters {
                                slices,
                                scripts,
                                rects,
                            },
                        );
                    }
                }
                NodeKind::Element { .. } => self.init_text_clusters(c, skip),
                _ => {}
            }
        }
    }

    /// 元素是否为块级盒（参与块格式化，而不是并入匿名块盒做行内格式化）。
    fn is_block_level(&self, id: NodeId) -> bool {
        matches!(self.dom.node(id).kind, NodeKind::Element { .. })
            && matches!(self.style(id).display, Display::Block | Display::Flex)
    }

    /// 按 CSS 2.1 §10.3.3 求块盒内容区宽度（flex / inline-block 可经 `width_override` 指定）。
    fn resolve_content_width(&self, id: NodeId, style: &ComputedStyle, containing: f64) -> f64 {
        if let Some(&w) = self.width_override.get(&id) {
            return w;
        }
        let [_, mr, _, ml] = style.margin;
        let [_, pr, _, pl] = style.padding;
        let [_, br, _, bl] = style.border_width;
        let width = match style.width {
            LengthOrAuto::Px(w) => w,
            LengthOrAuto::Percent(p) => containing * p / 100.0,
            LengthOrAuto::Auto => (containing - ml - mr - bl - br - pl - pr).max(0.0),
        };
        if style.writing_mode == WritingMode::HorizontalTb {
            style.max_inline_size.clamp(width, containing)
        } else {
            width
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
            self.box_rects.insert(id, zero_rect());
            return BlockResult::empty();
        }

        // 若本块建立了正交竖排流（水平父级中的 vertical-rl / vertical-lr 容器），建立独立竖排 BFC 排版。
        if style.writing_mode.is_vertical() {
            return self.layout_orthogonal_vertical_block(
                id,
                avail_x,
                avail_y,
                &style,
                is_bfc_root,
            );
        }
        if style.display == Display::Flex {
            return self.layout_flex_container(id, avail_x, avail_y, containing_width, is_bfc_root);
        }

        let [mt, mr, mb, _] = style.margin;
        let [pt, pr, pb, pl] = style.padding;
        let [bt, br, bb, bl] = style.border_width;

        let content_width = self.resolve_content_width(id, &style, containing_width);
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
            avail_x + style.margin[3]
        };

        let explicit_height = match style.height {
            LengthOrAuto::Px(h) => Some(h),
            _ => self.height_override.get(&id).copied(),
        };
        let no_top_edge = pt == 0.0 && bt == 0.0;
        let no_bottom_edge = pb == 0.0 && bb == 0.0;
        let has_top_barrier = is_bfc_root || !no_top_edge;
        // 末子元素下外边距只在本盒 `height: auto` 时与本盒下外边距折叠。
        let has_bottom_barrier = is_bfc_root || !no_bottom_edge || explicit_height.is_some();

        let content_x = box_x + bl + pl;

        let children = self.dom.node(id).children.clone();
        let has_block_child = children.iter().any(|&c| self.is_block_level(c));

        let flow = if has_block_child {
            self.layout_block_children(
                id,
                &children,
                avail_y,
                content_x,
                content_width,
                mt,
                mb,
                bt + pt,
                has_top_barrier,
                has_bottom_barrier,
                is_bfc_root,
            )
        } else {
            let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
            let content_y = box_y + bt + pt;
            let r = self.layout_inline_children(id, &children, content_x, content_y, content_width);
            FlowResult {
                box_y,
                content_height: r.height,
                margin_top: MarginStrut::from_margin(mt),
                margin_bottom: MarginStrut::from_margin(mb),
                content_collapsible: r.line_count == 0,
                last_baseline: r.last_baseline,
            }
        };

        let resolved_content_h = explicit_height.unwrap_or(flow.content_height);
        let border_height = snap_layout_unit(resolved_content_h + bt + bb + pt + pb);
        let rect = Rect {
            x: snap_layout_unit(box_x),
            y: snap_layout_unit(flow.box_y),
            width: snap_layout_unit(border_width),
            height: border_height,
        };
        self.box_rects.insert(id, rect);
        self.push_box_paint_items(&style, rect);

        let collapsed_through = !is_bfc_root
            && no_top_edge
            && no_bottom_edge
            && explicit_height.is_none_or(|h| h == 0.0)
            && flow.content_collapsible;

        BlockResult {
            border_height,
            margin_top: flow.margin_top,
            margin_bottom: flow.margin_bottom,
            collapsed_through,
            last_baseline: flow.last_baseline.map(|b| b - flow.box_y),
        }
    }

    /// 把子节点切分成流内条目：块级子元素各占一条，其余相邻内容合成匿名块盒。
    fn flow_entries(&self, children: &[NodeId]) -> Vec<FlowEntry> {
        let mut entries: Vec<FlowEntry> = Vec::new();
        let mut run: Vec<NodeId> = Vec::new();
        for &c in children {
            if self.is_block_level(c) {
                if !run.is_empty() {
                    entries.push(FlowEntry::Anonymous(std::mem::take(&mut run)));
                }
                entries.push(FlowEntry::Block(c));
            } else {
                run.push(c);
            }
        }
        if !run.is_empty() {
            entries.push(FlowEntry::Anonymous(run));
        }
        entries
    }

    /// 块格式化上下文：依次排版流内条目并按 CSS 2.1 §8.3.1 折叠外边距
    /// （相邻兄弟、父与首/末子、空块穿透）。
    #[allow(clippy::too_many_arguments)]
    fn layout_block_children(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        avail_y: f64,
        content_x: f64,
        content_width: f64,
        self_mt: f64,
        self_mb: f64,
        top_inset: f64,
        has_top_barrier: bool,
        has_bottom_barrier: bool,
        is_bfc_root: bool,
    ) -> FlowResult {
        // 先在临时原点排版，最后再整体平移到本盒最终的内容区顶边。
        let temp_origin_y = avail_y + top_inset;
        let mut strut = MarginStrut::default();
        let mut top_strut = MarginStrut::default();
        let mut leading = true;
        let mut cursor: f64 = 0.0;
        let mut last_baseline_rel: Option<f64> = None;
        let mut placed_nodes: Vec<NodeId> = Vec::new();
        let outer_annot_space = if is_bfc_root {
            0.0
        } else if has_top_barrier {
            top_inset
        } else {
            self.horizontal_annotation_space.max(self_mt.max(0.0))
        };

        for entry in self.flow_entries(children) {
            if leading {
                self.horizontal_annotation_space = outer_annot_space;
            } else {
                self.horizontal_annotation_space += strut.value().max(0.0);
            }
            let start_guess = temp_origin_y + cursor;
            let (res, actual_top, nodes) = match entry {
                FlowEntry::Block(child) => {
                    let r = self.layout_block(child, content_x, start_guess, content_width, false);
                    let top = self.box_rects[&child].y;
                    (r, top, vec![child])
                }
                FlowEntry::Anonymous(nodes) => {
                    let r = self.layout_anonymous_block(
                        container_id,
                        &nodes,
                        content_x,
                        start_guess,
                        content_width,
                    );
                    (r, start_guess, nodes)
                }
            };

            let pending = strut.joined(res.margin_top);
            let rel_y = if res.collapsed_through {
                // 穿透块的位置：假设它有下边框时上边框边应在的位置。
                let y = if leading && !has_top_barrier {
                    0.0
                } else {
                    cursor + pending.value()
                };
                strut = pending.joined(res.margin_bottom);
                y
            } else {
                let y = if leading && !has_top_barrier {
                    // 首个非空子盒的上外边距与本盒上外边距相邻，并入本盒向上传递。
                    top_strut = pending;
                    0.0
                } else {
                    cursor + pending.value()
                };
                cursor = y + res.border_height;
                strut = res.margin_bottom;
                leading = false;
                if let Some(b) = res.last_baseline {
                    last_baseline_rel = Some(y + b);
                }
                y
            };
            let dy = temp_origin_y + rel_y - actual_top;
            if dy.abs() > 1e-9 {
                self.shift_nodes_y(&nodes, dy);
            }
            placed_nodes.extend(nodes);
        }

        let self_top = MarginStrut::from_margin(self_mt);
        let self_bottom = MarginStrut::from_margin(self_mb);
        let (eff_mt, eff_mb, content_height) = if leading {
            if !has_top_barrier {
                (self_top.joined(strut), self_bottom, 0.0)
            } else if !has_bottom_barrier {
                (self_top, self_bottom.joined(strut), 0.0)
            } else {
                (self_top, self_bottom, strut.value().max(0.0))
            }
        } else {
            let mt = if has_top_barrier {
                self_top
            } else {
                self_top.joined(top_strut)
            };
            if has_bottom_barrier {
                (mt, self_bottom, (cursor + strut.value()).max(0.0))
            } else {
                (mt, self_bottom.joined(strut), cursor)
            }
        };

        let box_y = if is_bfc_root {
            avail_y
        } else {
            avail_y + eff_mt.value()
        };
        let shift_y = (box_y + top_inset) - temp_origin_y;
        if shift_y.abs() > 1e-9 {
            self.shift_nodes_y(&placed_nodes, shift_y);
        }

        FlowResult {
            box_y,
            content_height,
            margin_top: eff_mt,
            margin_bottom: eff_mb,
            content_collapsible: leading,
            last_baseline: last_baseline_rel.map(|b| box_y + top_inset + b),
        }
    }

    /// 匿名块盒：只做行内格式化，没有外边距 / 边框 / 内边距，也不进转储。
    fn layout_anonymous_block(
        &mut self,
        container_id: NodeId,
        nodes: &[NodeId],
        content_x: f64,
        top_y: f64,
        content_width: f64,
    ) -> BlockResult {
        let r = self.layout_inline_children(container_id, nodes, content_x, top_y, content_width);
        BlockResult {
            border_height: snap_layout_unit(r.height),
            margin_top: MarginStrut::default(),
            margin_bottom: MarginStrut::default(),
            collapsed_through: r.line_count == 0,
            last_baseline: r.last_baseline.map(|b| b - top_y),
        }
    }

    /// 垂直平移一组兄弟节点（元素整棵子树，或文本节点自身的字素簇矩形）。
    fn shift_nodes_y(&mut self, nodes: &[NodeId], dy: f64) {
        for &n in nodes {
            match self.dom.node(n).kind {
                NodeKind::Element { .. } => self.shift_subtree_y(n, dy),
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get_mut(&n) {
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

    /// 水平 / 竖直平移一组兄弟节点（元素整棵子树或文本节点的字素簇矩形）。
    fn shift_nodes(&mut self, nodes: &[NodeId], dx: f64, dy: f64) {
        for &n in nodes {
            match self.dom.node(n).kind {
                NodeKind::Element { .. } => {
                    if dx.abs() > 1e-9 {
                        self.shift_subtree_x(n, dx);
                    }
                    if dy.abs() > 1e-9 {
                        self.shift_subtree_y(n, dy);
                    }
                }
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get_mut(&n) {
                        for rect_list in &mut tc.rects {
                            for r in rect_list {
                                r.x = snap_layout_unit(r.x + dx);
                                r.y = snap_layout_unit(r.y + dy);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 收集弹性项目：每个流内子元素一项（块化），连续的非空白文本合成匿名项目（CSS Flexbox §4）。
    fn flex_items(&self, children: &[NodeId]) -> Vec<FlexItem> {
        let mut out: Vec<FlexItem> = Vec::new();
        let mut run: Vec<NodeId> = Vec::new();
        let flush = |run: &mut Vec<NodeId>, out: &mut Vec<FlexItem>, dom: &DomTree| {
            let has_text = run.iter().any(|&n| match &dom.node(n).kind {
                NodeKind::Text(t) => t
                    .chars()
                    .any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')),
                _ => false,
            });
            if has_text {
                out.push(FlexItem::new(FlexItemKind::Anonymous(std::mem::take(run))));
            } else {
                run.clear();
            }
        };
        for &c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => {
                    flush(&mut run, &mut out, self.dom);
                    if self.style(c).display != Display::None {
                        out.push(FlexItem::new(FlexItemKind::Element(c)));
                    }
                }
                NodeKind::Text(_) => run.push(c),
                _ => {}
            }
        }
        flush(&mut run, &mut out, self.dom);
        out
    }

    /// CSS Flexbox 基础子集：`flex-direction`、`flex-wrap`（行方向）、`flex-grow / shrink / basis`
    /// （§9.7 冻结迭代，含自动最小尺寸）、`justify-content`、`align-items / align-self`、`gap`。
    fn layout_flex_container(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        let style = self.style(id).clone();
        let [mt, mr, mb, ml] = style.margin;
        let [pt, pr, pb, pl] = style.padding;
        let [bt, br, bb, bl] = style.border_width;
        let _ = mr;
        let content_width = self.resolve_content_width(id, &style, containing_width);
        let box_x = avail_x + ml;
        let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
        let content_x = box_x + bl + pl;
        let content_y = box_y + bt + pt;
        let explicit_height = match style.height {
            LengthOrAuto::Px(h) => Some(h),
            _ => self.height_override.get(&id).copied(),
        };

        let children = self.dom.node(id).children.clone();
        let mut items = self.flex_items(&children);
        // display:none 子元素仍需零矩形。
        for &c in &children {
            if matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && self.style(c).display == Display::None
            {
                self.box_rects.insert(c, zero_rect());
            }
        }

        let is_row = matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        let reverse = matches!(
            style.flex_direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let content_height = if is_row {
            self.layout_flex_row(
                id,
                &style,
                &mut items,
                content_x,
                content_y,
                content_width,
                explicit_height,
                reverse,
            )
        } else {
            self.layout_flex_column(
                id,
                &style,
                &mut items,
                content_x,
                content_y,
                content_width,
                explicit_height,
                reverse,
            )
        };

        let resolved_h = explicit_height.unwrap_or(content_height);
        let border_width = content_width + pl + pr + bl + br;
        let border_height = snap_layout_unit(resolved_h + pt + pb + bt + bb);
        let rect = Rect {
            x: snap_layout_unit(box_x),
            y: snap_layout_unit(box_y),
            width: snap_layout_unit(border_width),
            height: border_height,
        };
        self.box_rects.insert(id, rect);
        self.push_box_paint_items(&style, rect);
        BlockResult {
            border_height,
            margin_top: MarginStrut::from_margin(mt),
            margin_bottom: MarginStrut::from_margin(mb),
            collapsed_through: false,
            last_baseline: None,
        }
    }

    /// 项目主轴方向（水平）外边距 + 边框 + 内边距。
    fn flex_item_mbp(&self, item: &FlexItem) -> ([f64; 4], f64, f64) {
        match item.kind {
            FlexItemKind::Element(c) => {
                let s = self.style(c);
                let h = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
                let v = s.padding[0] + s.padding[2] + s.border_width[0] + s.border_width[2];
                (s.margin, h, v)
            }
            FlexItemKind::Anonymous(_) => ([0.0; 4], 0.0, 0.0),
        }
    }

    fn flex_item_intrinsic(&mut self, container_id: NodeId, item: &FlexItem) -> (f64, f64) {
        match &item.kind {
            FlexItemKind::Element(c) if self.is_orthogonal_vertical_auto_width(*c) => {
                // 与 `outer_intrinsic_contribution` 同一机制：正交竖排项目的内在宽度取其块尺寸。
                let s = self.style(*c);
                let h = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
                let border_w = self.measure_orthogonal_block(*c).width;
                let content_w = (border_w - h).max(0.0);
                (content_w, content_w)
            }
            FlexItemKind::Element(c) => self.intrinsic_widths(*c),
            FlexItemKind::Anonymous(nodes) => {
                let nodes = nodes.clone();
                self.inline_intrinsic(container_id, &nodes)
            }
        }
    }

    /// 以给定内容宽度把项目排在 (x, y)（外边距盒左上角），返回 border-box 高度。
    fn layout_flex_item_at(
        &mut self,
        container_id: NodeId,
        item: &FlexItem,
        x: f64,
        y: f64,
        content_w: f64,
    ) -> f64 {
        match &item.kind {
            FlexItemKind::Element(c) => {
                let c = *c;
                let (m, hp, _) = self.flex_item_mbp(item);
                self.width_override.insert(c, content_w);
                // 弹性项目建立独立格式化上下文：外边距不与子盒折叠。
                let res = self.layout_block(c, x, y + m[0], content_w + hp + m[1] + m[3], true);
                self.width_override.remove(&c);
                res.border_height
            }
            FlexItemKind::Anonymous(nodes) => {
                let nodes = nodes.clone();
                let r = self.layout_inline_children(container_id, &nodes, x, y, content_w);
                r.height
            }
        }
    }

    /// CSS Flexbox §9.7：解析可伸缩长度（冻结迭代 + 最小尺寸违例修正）。返回各项目内容区主尺寸。
    fn resolve_flexible_lengths(items: &mut [FlexItem], inner_main: f64, gaps: f64) {
        let outer = |it: &FlexItem, size: f64| size + it.main_mbp;
        let used: f64 = items
            .iter()
            .map(|it| outer(it, it.hypothetical))
            .sum::<f64>()
            + gaps;
        let growing = used < inner_main;
        for it in items.iter_mut() {
            it.frozen = false;
            it.target = it.hypothetical;
            let factor = if growing { it.grow } else { it.shrink };
            if factor == 0.0
                || (growing && it.base > it.hypothetical)
                || (!growing && it.base < it.hypothetical)
            {
                it.frozen = true;
            }
        }
        let initial_free: f64 = inner_main
            - gaps
            - items
                .iter()
                .map(|it| {
                    if it.frozen {
                        outer(it, it.target)
                    } else {
                        outer(it, it.base)
                    }
                })
                .sum::<f64>();
        for _ in 0..(items.len() + 1) {
            if items.iter().all(|it| it.frozen) {
                break;
            }
            let mut remaining: f64 = inner_main
                - gaps
                - items
                    .iter()
                    .map(|it| {
                        if it.frozen {
                            outer(it, it.target)
                        } else {
                            outer(it, it.base)
                        }
                    })
                    .sum::<f64>();
            let sum_factors: f64 = items
                .iter()
                .filter(|it| !it.frozen)
                .map(|it| if growing { it.grow } else { it.shrink })
                .sum();
            if sum_factors < 1.0 {
                let scaled = initial_free * sum_factors;
                if scaled.abs() < remaining.abs() {
                    remaining = scaled;
                }
            }
            if growing {
                for it in items.iter_mut().filter(|it| !it.frozen) {
                    it.target = if sum_factors > 0.0 {
                        it.base + remaining * it.grow / sum_factors
                    } else {
                        it.base
                    };
                }
            } else {
                let sum_scaled: f64 = items
                    .iter()
                    .filter(|it| !it.frozen)
                    .map(|it| it.shrink * it.base)
                    .sum();
                for it in items.iter_mut().filter(|it| !it.frozen) {
                    it.target = if sum_scaled > 0.0 {
                        it.base - remaining.abs() * (it.shrink * it.base) / sum_scaled
                    } else {
                        it.base
                    };
                }
            }
            // 最小 / 最大尺寸违例：钳到 [min_main, max_main]，按总违例方向冻结。
            let mut total_violation: f64 = 0.0;
            for it in items.iter_mut().filter(|it| !it.frozen) {
                let clamped = it.target.min(it.max_main).max(it.min_main).max(0.0);
                it.violation = clamped - it.target;
                total_violation += it.violation;
                it.target = clamped;
            }
            if total_violation.abs() < 1e-9 {
                items.iter_mut().for_each(|it| it.frozen = true);
            } else {
                for it in items.iter_mut().filter(|it| !it.frozen) {
                    if (total_violation > 0.0 && it.violation > 0.0)
                        || (total_violation < 0.0 && it.violation < 0.0)
                    {
                        it.frozen = true;
                    }
                }
            }
        }
    }

    /// 主轴剩余空间按 `justify-content` 分配：返回 (起始偏移, 项目间额外间距)。
    fn justify_offsets(justify: JustifyContent, free: f64, count: usize) -> (f64, f64) {
        let n = count as f64;
        match justify {
            JustifyContent::FlexStart => (0.0, 0.0),
            JustifyContent::FlexEnd => (free, 0.0),
            JustifyContent::Center => (free / 2.0, 0.0),
            JustifyContent::SpaceBetween => {
                if free <= 0.0 || count < 2 {
                    (0.0, 0.0)
                } else {
                    (0.0, free / (n - 1.0))
                }
            }
            JustifyContent::SpaceAround => {
                if free <= 0.0 {
                    (free / 2.0, 0.0)
                } else {
                    (free / n / 2.0, free / n)
                }
            }
            JustifyContent::SpaceEvenly => {
                if free <= 0.0 {
                    (free / 2.0, 0.0)
                } else {
                    (free / (n + 1.0), free / (n + 1.0))
                }
            }
        }
    }

    fn item_align(&self, container: &ComputedStyle, item: &FlexItem) -> AlignItems {
        match item.kind {
            FlexItemKind::Element(c) => match self.style(c).align_self {
                AlignItems::Auto => container.align_items,
                a => a,
            },
            FlexItemKind::Anonymous(_) => container.align_items,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_flex_row(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &mut [FlexItem],
        content_x: f64,
        content_y: f64,
        inner_main: f64,
        explicit_height: Option<f64>,
        reverse: bool,
    ) -> f64 {
        // 1. 弹性基准尺寸、自动最小尺寸与假设主尺寸。
        for it in items.iter_mut() {
            let (m, hp, _) = self.flex_item_mbp(it);
            it.main_mbp = m[1] + m[3] + hp;
            let (min_c, max_c) = self.flex_item_intrinsic(id, it);
            let (basis, width, grow, shrink, max_main) = match it.kind {
                FlexItemKind::Element(c) => {
                    let s = self.style(c);
                    let max_main = if s.writing_mode == WritingMode::HorizontalTb {
                        s.max_inline_size.resolve(inner_main)
                    } else {
                        None
                    };
                    (s.flex_basis, s.width, s.flex_grow, s.flex_shrink, max_main)
                }
                FlexItemKind::Anonymous(_) => {
                    (LengthOrAuto::Auto, LengthOrAuto::Auto, 0.0, 1.0, None)
                }
            };
            let specified = match width {
                LengthOrAuto::Px(w) => Some(w),
                LengthOrAuto::Percent(p) => Some(inner_main * p / 100.0),
                LengthOrAuto::Auto => None,
            };
            it.base = match basis {
                LengthOrAuto::Px(b) => b,
                LengthOrAuto::Percent(p) => inner_main * p / 100.0,
                LengthOrAuto::Auto => specified.unwrap_or(max_c),
            };
            it.max_main = max_main.unwrap_or(f64::INFINITY);
            it.min_main = specified.map_or(min_c, |w| w.min(min_c)).min(it.max_main);
            it.hypothetical = it.base.min(it.max_main).max(it.min_main);
            it.grow = grow;
            it.shrink = shrink;
        }

        // 2. 分行（`flex-wrap: wrap` 时按假设外尺寸贪心断行）。
        let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
        if style.flex_wrap {
            let mut start = 0usize;
            while start < items.len() {
                let mut end = start + 1;
                let mut used = items[start].hypothetical + items[start].main_mbp;
                while end < items.len() {
                    let next = items[end].hypothetical + items[end].main_mbp + style.gap;
                    if used + next > inner_main + 1e-9 {
                        break;
                    }
                    used += next;
                    end += 1;
                }
                lines.push(start..end);
                start = end;
            }
        } else if !items.is_empty() {
            lines.push(0..items.len());
        }

        // 3. 每行解析可伸缩长度、排版、交叉轴对齐。
        let mut cursor_y = content_y;
        let single_line = lines.len() == 1 && !style.flex_wrap;
        for (li, range) in lines.iter().enumerate() {
            if li > 0 {
                cursor_y += style.row_gap;
            }
            let line_items = &mut items[range.clone()];
            let gaps = style.gap * line_items.len().saturating_sub(1) as f64;
            Self::resolve_flexible_lengths(line_items, inner_main, gaps);

            let mut cross: f64 = 0.0;
            for it in line_items.iter_mut() {
                let (m, hp, _) = self.flex_item_mbp(it);
                let h = self.layout_flex_item_at(id, it, content_x, cursor_y, it.target);
                let _ = hp;
                it.border_cross = h;
                cross = cross.max(h + m[0] + m[2]);
            }
            if single_line {
                if let Some(h) = explicit_height {
                    cross = h;
                }
            }

            let used: f64 = line_items
                .iter()
                .map(|it| it.target + it.main_mbp)
                .sum::<f64>()
                + gaps;
            let free = inner_main - used;
            let (start_off, between) =
                Self::justify_offsets(style.justify_content, free, line_items.len());
            let mut main_cursor = start_off;
            let order: Vec<usize> = if reverse {
                (0..line_items.len()).rev().collect()
            } else {
                (0..line_items.len()).collect()
            };
            for (k, &i) in order.iter().enumerate() {
                let it = &line_items[i];
                let (m, _, _) = self.flex_item_mbp(it);
                let outer_w = it.target + it.main_mbp;
                // reverse 时从主轴末端（右侧）开始排。
                let margin_x = if reverse {
                    content_x + inner_main - main_cursor - outer_w
                } else {
                    content_x + main_cursor
                };
                let align = self.item_align(style, it);
                let outer_h = it.border_cross + m[0] + m[2];
                let mut dy = match align {
                    AlignItems::FlexEnd => cross - outer_h,
                    AlignItems::Center => (cross - outer_h) / 2.0,
                    _ => 0.0,
                };
                if let FlexItemKind::Element(c) = it.kind {
                    let auto_height = !matches!(self.style(c).height, LengthOrAuto::Px(_));
                    if matches!(align, AlignItems::Stretch | AlignItems::Auto) && auto_height {
                        // 交叉轴拉伸：border-box 高度 = 行交叉尺寸 − 上下外边距。
                        if let Some(r) = self.box_rects.get_mut(&c) {
                            r.height = snap_layout_unit((cross - m[0] - m[2]).max(r.height));
                        }
                        dy = 0.0;
                    }
                }
                let nodes = it.nodes();
                let dx = margin_x - content_x;
                self.shift_nodes(&nodes, dx, dy);
                main_cursor += outer_w + style.gap;
                if k + 1 < order.len() {
                    main_cursor += between;
                }
            }
            cursor_y += cross;
        }
        cursor_y - content_y
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_flex_column(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &mut [FlexItem],
        content_x: f64,
        content_y: f64,
        inner_cross: f64,
        explicit_height: Option<f64>,
        reverse: bool,
    ) -> f64 {
        // 1. 交叉轴（宽度）先定：拉伸取满，其余收缩适应；随后按该宽度排版得到内容高度。
        for it in items.iter_mut() {
            let (m, hp, vp) = self.flex_item_mbp(it);
            it.main_mbp = m[0] + m[2] + vp;
            let align = self.item_align(style, it);
            let avail = (inner_cross - m[1] - m[3] - hp).max(0.0);
            let content_w = match it.kind {
                FlexItemKind::Element(c) => {
                    let cs = self.style(c).clone();
                    let w = match cs.width {
                        LengthOrAuto::Px(w) => w,
                        LengthOrAuto::Percent(p) => inner_cross * p / 100.0,
                        LengthOrAuto::Auto => {
                            if matches!(align, AlignItems::Stretch | AlignItems::Auto) {
                                avail
                            } else {
                                let (mn, mx) = self.flex_item_intrinsic(id, it);
                                mx.min(avail.max(mn))
                            }
                        }
                    };
                    if cs.writing_mode == WritingMode::HorizontalTb {
                        cs.max_inline_size.clamp(w, inner_cross)
                    } else {
                        w
                    }
                }
                FlexItemKind::Anonymous(_) => avail,
            };
            it.cross_content = content_w;
            let h = self.layout_flex_item_at(id, it, content_x, content_y, content_w);
            it.border_cross = h;
            let natural = h - vp;
            let (basis, height, grow, shrink, max_main) = match it.kind {
                FlexItemKind::Element(c) => {
                    let s = self.style(c);
                    let max_main = if s.writing_mode.is_vertical() {
                        s.max_inline_size.resolve_optional(explicit_height)
                    } else {
                        None
                    };
                    (s.flex_basis, s.height, s.flex_grow, s.flex_shrink, max_main)
                }
                FlexItemKind::Anonymous(_) => {
                    (LengthOrAuto::Auto, LengthOrAuto::Auto, 0.0, 1.0, None)
                }
            };
            let specified = match height {
                LengthOrAuto::Px(h) => Some(h),
                _ => None,
            };
            it.base = match basis {
                LengthOrAuto::Px(b) => b,
                LengthOrAuto::Percent(p) => explicit_height.map_or(natural, |h| h * p / 100.0),
                LengthOrAuto::Auto => specified.unwrap_or(natural),
            };
            it.max_main = max_main.unwrap_or(f64::INFINITY);
            it.min_main = specified
                .map_or(natural, |h| h.min(natural))
                .min(it.max_main);
            it.hypothetical = it.base.min(it.max_main).max(it.min_main);
            it.grow = grow;
            it.shrink = shrink;
        }

        let gaps = style.row_gap * items.len().saturating_sub(1) as f64;
        let inner_main = match explicit_height {
            Some(h) => {
                Self::resolve_flexible_lengths(items, h, gaps);
                h
            }
            None => {
                for it in items.iter_mut() {
                    it.target = it.hypothetical;
                }
                items.iter().map(|it| it.target + it.main_mbp).sum::<f64>() + gaps
            }
        };

        let used: f64 = items.iter().map(|it| it.target + it.main_mbp).sum::<f64>() + gaps;
        let free = inner_main - used;
        let (start_off, between) = Self::justify_offsets(style.justify_content, free, items.len());
        let order: Vec<usize> = if reverse {
            (0..items.len()).rev().collect()
        } else {
            (0..items.len()).collect()
        };
        let mut main_cursor = start_off;
        for (k, &i) in order.iter().enumerate() {
            let it = &items[i];
            let (m, hp, vp) = self.flex_item_mbp(it);
            let outer_h = it.target + it.main_mbp;
            let margin_y = if reverse {
                content_y + inner_main - main_cursor - outer_h
            } else {
                content_y + main_cursor
            };
            if let FlexItemKind::Element(c) = it.kind {
                if let Some(r) = self.box_rects.get_mut(&c) {
                    r.height = snap_layout_unit(it.target + vp);
                }
            }
            let align = self.item_align(style, it);
            let outer_w = it.cross_content + hp + m[1] + m[3];
            let dx = match align {
                AlignItems::FlexEnd => inner_cross - outer_w,
                AlignItems::Center => (inner_cross - outer_w) / 2.0,
                _ => 0.0,
            };
            let nodes = it.nodes();
            self.shift_nodes(&nodes, dx, margin_y - content_y);
            main_cursor += outer_h + style.row_gap;
            if k + 1 < order.len() {
                main_cursor += between;
            }
        }
        inner_main
    }
    /// 查询包含块是否具有确定内容高度（CSS Writing Modes 3 §7.3.1）。
    fn containing_block_definite_height(&self, id: NodeId) -> Option<f64> {
        let parent = self.dom.node(id).parent?;
        if let Some(&h) = self.height_override.get(&parent) {
            return Some(h);
        }
        match self.style(parent).height {
            LengthOrAuto::Px(h) => Some(h),
            LengthOrAuto::Percent(p) => self
                .containing_block_definite_height(parent)
                .map(|ph| ph * p / 100.0),
            LengthOrAuto::Auto => None,
        }
    }

    /// 查询包含块是否具有确定内容宽度（CSS Writing Modes 3 §7.3.1）。
    fn containing_block_definite_width(&self, id: NodeId) -> Option<f64> {
        let parent = self.dom.node(id).parent?;
        if let Some(&w) = self.width_override.get(&parent) {
            return Some(w);
        }
        match self.style(parent).width {
            LengthOrAuto::Px(w) => Some(w),
            LengthOrAuto::Percent(p) => self
                .containing_block_definite_width(parent)
                .map(|pw| pw * p / 100.0),
            LengthOrAuto::Auto => None,
        }
    }

    /// 收集子树中所有文本节点的字素簇矩形快照（供正交子盒试排版后无副作用恢复）。
    fn collect_subtree_text_rects(&self, root: NodeId, out: &mut Vec<(NodeId, Vec<Vec<Rect>>)>) {
        let children = &self.dom.node(root).children;
        for &c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.collect_subtree_text_rects(c, out),
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get(&c) {
                        out.push((c, tc.rects.clone()));
                    }
                }
                _ => {}
            }
        }
    }

    /// 按 CSS Writing Modes 3 §7.3.1 与 CSS Sizing 3 §5 解析竖排父盒中正交横排子盒的内容宽度。
    ///
    /// 子盒的行内轴（物理宽度）对应竖排包含块的块轴。包含块宽度确定时直接用它；不确定时按
    /// §7.3.1 以初始包含块（视口）宽度作为可用空间：百分比宽度相对它解析（Chromium 实测
    /// `width: 50%` 在 360px 视口下得 180px），`auto` 时扣除自身水平 margin / border / padding
    /// 后按 `fit-content` 收缩包裹。
    fn resolve_orthogonal_horizontal_content_width(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
    ) -> f64 {
        let avail_space = self
            .containing_block_definite_width(id)
            .unwrap_or(self.viewport_width);
        let width = match style.width {
            LengthOrAuto::Px(w) => w,
            LengthOrAuto::Percent(p) => avail_space * p / 100.0,
            LengthOrAuto::Auto => {
                let hp = style.margin[1]
                    + style.margin[3]
                    + style.padding[1]
                    + style.padding[3]
                    + style.border_width[1]
                    + style.border_width[3];
                let avail_content_w = (avail_space - hp).max(0.0);
                let (min_c, max_c) = self.intrinsic_widths(id);
                max_c.min(min_c.max(avail_content_w))
            }
        };
        style.max_inline_size.clamp(width, avail_space)
    }

    /// 复用实际排版路径测量正交子盒的边框盒。试排时只写临时几何表，
    /// 不复制已经排好的兄弟子树，父级指定的尺寸仍由原来的 override 表提供。
    fn measure_orthogonal_block(&mut self, id: NodeId) -> Rect {
        let style = self.style(id).clone();
        let saved_boxes = std::mem::take(&mut self.box_rects);
        let saved_atomics = std::mem::take(&mut self.atomic_boxes);
        let saved_carets = std::mem::take(&mut self.cluster_caret_end);
        let saved_log = self.collapse_log.take();
        let saved_display_len = self.display_items.len();
        let mut saved_text_rects = Vec::new();
        self.collect_subtree_text_rects(id, &mut saved_text_rects);

        if style.writing_mode == WritingMode::HorizontalTb {
            self.layout_orthogonal_horizontal_block(id, 0.0, 0.0, &style);
        } else {
            self.layout_orthogonal_vertical_block(id, 0.0, 0.0, &style, true);
        }
        let rect = self.box_rects[&id];
        self.collapse_log = saved_log;
        self.box_rects = saved_boxes;
        self.atomic_boxes = saved_atomics;
        self.cluster_caret_end = saved_carets;
        self.display_items.truncate(saved_display_len);
        for (tid, rects) in saved_text_rects {
            if let Some(tc) = self.text_clusters.get_mut(&tid) {
                tc.rects = rects;
            }
        }
        rect
    }

    /// 竖排容器内的 `writing-mode: horizontal-tb` 正交块盒（建立独立横排 BFC）。
    fn layout_orthogonal_horizontal_block(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        style: &ComputedStyle,
    ) -> VerticalBlockResult {
        let [mt, mr, _, ml] = style.margin;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let content_w = self.resolve_orthogonal_horizontal_content_width(id, style);
        let prev_override = self.width_override.insert(id, content_w);
        let _ = self.layout_block(id, origin_x, avail_y + mt, content_w + hp + ml + mr, true);
        match prev_override {
            Some(v) => {
                self.width_override.insert(id, v);
            }
            None => {
                self.width_override.remove(&id);
            }
        }
        let border_w = self.box_rects.get(&id).map_or(0.0, |r| r.width);
        VerticalBlockResult {
            border_width: border_w,
            margin_right: mr,
            margin_left: ml,
        }
    }

    /// 竖排（`vertical-rl`）元素内容区的 `(min-content, max-content)` 行内尺寸（物理高度），
    /// 对应 CSS Sizing 3 §5 与 CSS Writing Modes 3 §7.3.1。
    fn vertical_intrinsic_heights(&mut self, id: NodeId) -> (f64, f64) {
        let style = self.style(id).clone();
        if style.display == Display::None {
            return (0.0, 0.0);
        }
        let children = self.dom.node(id).children.clone();
        let has_block_child = children.iter().any(|&c| {
            matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && matches!(self.style(c).display, Display::Block | Display::Flex)
        });
        if !has_block_child {
            return self.vertical_inline_intrinsic(id, &children);
        }
        let mut min_h: f64 = 0.0;
        let mut max_h: f64 = 0.0;
        for entry in self.flow_entries(&children) {
            let (mn, mx) = match entry {
                FlowEntry::Block(c) => self.vertical_outer_intrinsic_contribution(c),
                FlowEntry::Anonymous(nodes) => self.vertical_inline_intrinsic(id, &nodes),
            };
            min_h = min_h.max(mn);
            max_h = max_h.max(mx);
        }
        (min_h, max_h)
    }

    /// 竖排子盒对父盒行内方向（物理高度）内在尺寸的外边距盒贡献。
    ///
    /// 子盒与竖排父盒正交（`writing-mode: horizontal-tb`）时，按 CSS Writing Modes 3 §7.3 的要求
    /// 先完成子盒的尺寸阶段：按其宽度排版求出块尺寸（物理高度），以它（加上下外边距）作为对
    /// 父盒行内方向 min-content / max-content 的贡献（CSS Sizing 3 §5.1 的内在尺寸贡献），
    /// 而不是把它的文字按竖排行内方向累加。
    fn vertical_outer_intrinsic_contribution(&mut self, c: NodeId) -> (f64, f64) {
        let cs = self.style(c).clone();
        if cs.display == Display::None {
            return (0.0, 0.0);
        }
        let mbp = cs.margin[0]
            + cs.margin[2]
            + cs.padding[0]
            + cs.padding[2]
            + cs.border_width[0]
            + cs.border_width[2];
        match cs.height {
            LengthOrAuto::Px(h) => (h + mbp, h + mbp),
            _ if cs.writing_mode == WritingMode::HorizontalTb => {
                let border_h = self.measure_orthogonal_block(c).height;
                let outer_h = border_h + cs.margin[0] + cs.margin[2];
                (outer_h, outer_h)
            }
            _ => {
                let (mn, mx) = self.vertical_intrinsic_heights(c);
                (mn + mbp, mx + mbp)
            }
        }
    }

    /// 竖排行内内容的 `(min-content, max-content)` 行内尺寸（物理高度）：
    /// 分别在 0 高与无限高下断列取最长列。
    fn vertical_inline_intrinsic(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
    ) -> (f64, f64) {
        let container_style = self.style(container_id).clone();
        let mut items: Vec<InlineItem> = Vec::new();
        let mut buf = String::new();
        let mut prev_ws = true;
        self.collect_inline_children(
            container_id,
            children,
            true,
            &mut items,
            &mut buf,
            &mut prev_ws,
        );
        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                buf.truncate(popped.buf_start);
            }
        }
        if items.is_empty() {
            return (0.0, 0.0);
        }
        let tallest = |use_min: bool| -> f64 {
            let limit = if use_min { 0.0 } else { f64::INFINITY };
            let mut trial_items = items.clone();
            let lines = self.compute_line_breaks(
                container_id,
                &mut trial_items,
                &buf,
                &container_style,
                limit,
                true,
                use_min,
            );
            let mut h: f64 = 0.0;
            for line in &lines {
                let end = trim_trailing_spaces(&trial_items, line.range.start, line.range.end);
                let lh = self.measure_line_inline_size(&trial_items[line.range.start..end], true);
                h = h.max(lh);
            }
            h
        };
        let min_c = tallest(true);
        let max_c = tallest(false);
        (min_c, max_c.max(min_c))
    }

    /// 水平父容器内的竖排（`vertical-rl` / `vertical-lr`）正交块盒（建立独立竖排 BFC）。
    ///
    /// 按 CSS Writing Modes Level 3 §7.3.1 与 CSS Sizing Level 3 §5：当正交块盒的物理高度
    /// （行内尺寸）为 `auto` 时，先求内容区 `(min-content, max-content)`，再以包含块确定高度
    /// （未定时回退到视口高度）减去自身行内方向 margin / border / padding 得到可用空间，
    /// 取 `min(max-content, max(min-content, 可用空间))` 作为确定的内容区高度排版子元素。
    fn layout_orthogonal_vertical_block(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        style: &ComputedStyle,
        is_bfc_root: bool,
    ) -> BlockResult {
        let mt = style.margin[0];
        let mb = style.margin[2];
        let ml = style.margin[3];
        let pt = style.padding[0];
        let pb = style.padding[2];
        let bt = style.border_width[0];
        let bb = style.border_width[2];
        let box_x = avail_x + ml;
        let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
        let definite_cb_h = self.containing_block_definite_height(id);
        let resolved_content_h = match (style.height, definite_cb_h) {
            (LengthOrAuto::Px(h), _) => h,
            (LengthOrAuto::Percent(p), Some(cb_h)) => cb_h * p / 100.0,
            (LengthOrAuto::Percent(_), None) | (LengthOrAuto::Auto, _) => {
                let avail_space = definite_cb_h.unwrap_or(self.viewport_height);
                let avail_content_h = (avail_space - mt - mb - bt - bb - pt - pb).max(0.0);
                let (min_c, max_c) = self.vertical_intrinsic_heights(id);
                max_c.min(min_c.max(avail_content_h))
            }
        };
        let resolved_content_h = style
            .max_inline_size
            .clamp_optional(resolved_content_h, definite_cb_h);
        let _ = self.layout_vertical_block(
            id,
            box_x,
            box_y,
            resolved_content_h,
            true,
            false,
            Some(resolved_content_h),
            style.writing_mode,
        );
        let rect = self.box_rects[&id];
        BlockResult {
            border_height: rect.height,
            margin_top: MarginStrut::from_margin(mt),
            margin_bottom: MarginStrut::from_margin(mb),
            collapsed_through: false,
            last_baseline: None,
        }
    }

    /// 竖排（`vertical-rl` / `vertical-lr`）块格式化上下文布局：
    /// `vertical-rl` 从右向左推进，`vertical-lr` 从左向右推进并折叠水平外边距，行内方向自上而下排布列。
    #[allow(clippy::too_many_arguments)]
    fn layout_vertical_block(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        containing_height: f64,
        is_bfc_root: bool,
        is_root_html: bool,
        content_height_override: Option<f64>,
        parent_wm: WritingMode,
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

        // 若竖排父盒内的子块为正交横排流（horizontal-tb），建立独立横排 BFC 排版。
        if !is_root_html && style.writing_mode == WritingMode::HorizontalTb {
            return self.layout_orthogonal_horizontal_block(id, origin_x, avail_y, &style);
        }

        let effective_wm = if is_root_html {
            parent_wm
        } else {
            style.writing_mode
        };
        let saved_v_annot = if is_bfc_root {
            let prev = self.vertical_annotation_space;
            self.vertical_annotation_space = 0.0;
            Some(prev)
        } else {
            None
        };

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

        let avail_content_h = if let Some(h) = content_height_override {
            h
        } else if is_root_html {
            (containing_height - bt - bb - pt - pb).max(0.0)
        } else {
            let height = match style.height {
                LengthOrAuto::Px(h) => h,
                LengthOrAuto::Percent(p) => containing_height * p / 100.0,
                LengthOrAuto::Auto => (containing_height - mt - mb - bt - bb - pt - pb).max(0.0),
            };
            style.max_inline_size.clamp(height, containing_height)
        };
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
            _ => self.width_override.get(&id).copied(),
        };
        let content_x = origin_x + bl + pl;

        let (resolved_content_w, eff_mr, eff_ml) = if has_block_child {
            self.layout_vertical_block_children(
                &children,
                content_x,
                content_y,
                avail_content_h,
                explicit_w,
                mr,
                ml,
                has_right_barrier,
                has_left_barrier,
                effective_wm,
            )
        } else {
            let natural_w = self.layout_inline_vertical(
                id,
                content_x,
                content_y,
                avail_content_h,
                explicit_w,
                effective_wm,
            );
            (explicit_w.unwrap_or(natural_w), mr, ml)
        };

        if let Some(prev) = saved_v_annot {
            self.vertical_annotation_space = prev;
        }

        let border_height = snap_layout_unit(avail_content_h + bt + bb + pt + pb);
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
    fn layout_vertical_block_children(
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
        writing_mode: WritingMode,
    ) -> (f64, f64, f64) {
        let is_lr = writing_mode == WritingMode::VerticalLr;
        let (self_start, self_end) = order_vertical_sides(is_lr, self_mr, self_ml);
        let (has_start_barrier, has_end_barrier) =
            order_vertical_sides(is_lr, has_right_barrier, has_left_barrier);

        let mut first_child_start: Option<f64> = None;
        let mut prev_end: f64 = 0.0;
        let mut cursor_b: f64 = 0.0;
        let mut placed: Vec<(NodeId, f64, f64)> = Vec::new();

        for &child in children {
            if !matches!(self.dom.node(child).kind, NodeKind::Element { .. }) {
                continue;
            }
            let is_none = self.style(child).display == Display::None;
            if !is_none && placed.is_empty() && !has_start_barrier {
                self.vertical_annotation_space =
                    self.vertical_annotation_space.max(self_start.max(0.0));
            }
            let res = self.layout_vertical_block(
                child,
                0.0,
                content_y,
                content_height,
                false,
                false,
                None,
                writing_mode,
            );
            if is_none {
                continue;
            }
            let (child_start, child_end) =
                order_vertical_sides(is_lr, res.margin_right, res.margin_left);
            let offset = if placed.is_empty() {
                first_child_start = Some(child_start);
                if has_start_barrier {
                    child_start
                } else {
                    0.0
                }
            } else {
                cursor_b + collapse_margins(prev_end, child_start)
            };
            cursor_b = offset + res.border_width;
            prev_end = child_end;
            self.vertical_annotation_space = self.vertical_annotation_space.max(child_end.max(0.0));
            placed.push((child, offset, res.border_width));
        }

        let eff_start = if has_start_barrier {
            self_start
        } else {
            first_child_start.map_or(self_start, |cs| collapse_margins(self_start, cs))
        };
        let (natural_w, eff_end) = resolve_vertical_end_margin(
            !placed.is_empty(),
            has_end_barrier,
            cursor_b,
            prev_end,
            self_end,
        );
        let resolved_w = explicit_w.unwrap_or(natural_w);
        self.align_vertical_block_children(&placed, content_x, resolved_w, is_lr);

        let (eff_mr, eff_ml) = order_vertical_sides(is_lr, eff_start, eff_end);
        (resolved_w, eff_mr, eff_ml)
    }

    fn align_vertical_block_children(
        &mut self,
        placed: &[(NodeId, f64, f64)],
        content_x: f64,
        resolved_w: f64,
        is_lr: bool,
    ) {
        let content_right_x = content_x + resolved_w;
        for &(child, offset, child_bw) in placed {
            let desired_x = if is_lr {
                content_x + offset
            } else {
                content_right_x - offset - child_bw
            };
            let dx = desired_x - self.box_rects[&child].x;
            if dx.abs() > 1e-6 {
                self.shift_subtree_x(child, dx);
            }
        }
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

    /// 在水平行内格式化上下文中排版 `container_id` 的一组子节点（整个块容器或一个匿名块盒）。
    ///
    /// 行盒高度按 CSS 2.1 §10.8 / Blink `InlineBoxState` 逐行计算：支柱（容器自身字体与行高）
    /// 与行内每个行内盒（各自主字体度量 + 半行距；`line-height: normal` 时再并入实际用到的回退字体度量）
    /// 以及原子行内盒的外边距盒按基线对齐后取并集。
    fn layout_inline_children(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        origin_x: f64,
        origin_y: f64,
        max_width: f64,
    ) -> InlineResult {
        let container_style = self.style(container_id).clone();
        let mut items: Vec<InlineItem> = Vec::new();
        let mut logical_buf = String::new();
        let mut prev_was_space = true; // CSS Text 3：块首空白折叠。

        let saved_log = self.collapse_log.replace(Vec::new());
        self.collect_inline_children(
            container_id,
            children,
            false,
            &mut items,
            &mut logical_buf,
            &mut prev_was_space,
        );
        let mut collapsed =
            std::mem::replace(&mut self.collapse_log, saved_log).unwrap_or_default();

        // 块尾空白折叠。
        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                logical_buf.truncate(popped.buf_start);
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
        if items.is_empty() {
            return InlineResult {
                height: 0.0,
                line_count: 0,
                last_baseline: None,
            };
        }

        self.measure_atomics(&items, max_width);
        let lines = self.compute_line_breaks(
            container_id,
            &mut items,
            &logical_buf,
            &container_style,
            max_width,
            false,
            false,
        );

        let font_metrics = self.resolve_font_metrics(&container_style);

        // 1. 逐行求行盒高度、基线与注解溢出（统一着重号与注音，对齐 Blink `ComputeAnnotationOverflow`）。
        let mut geoms: Vec<LineGeom> = Vec::with_capacity(lines.len());
        let mut y = origin_y;
        let mut prev_space_under = if container_style.border_width[0] > 0.0 {
            container_style.padding[0]
        } else {
            self.horizontal_annotation_space
                .max(container_style.margin[0].max(0.0))
                + container_style.padding[0]
        };
        let mut prev_overflow_under = 0.0_f64;
        for line in &lines {
            let trim_end = trim_trailing_spaces(&items, line.range.start, line.range.end);
            let line_items = &items[line.range.start..trim_end];
            let has_ruby = line_items
                .iter()
                .any(|it| matches!(it.payload, InlinePayload::RubyColumn { .. }));
            // 注音列旁边的普通文字也参与行盒计算，尤其是 normal 行高下的回退字体。
            let mut ext = self.line_extent(
                line_items,
                container_id,
                &container_style,
                line.hyphen_owner,
            );
            let under_rt_offset = if has_ruby {
                self.under_ruby_offset(line_items, &mut ext)
            } else {
                None
            };
            let annot = self.horizontal_line_annotation(line_items, ext);
            let gap = annotation_line_gap(
                prev_overflow_under,
                prev_space_under,
                annot.overflow_over,
                annot.space_over,
            );
            y += gap;
            let baseline = y + ext.ascent;
            let under_rt_baseline = under_rt_offset.map(|offset| baseline + offset);
            geoms.push(LineGeom {
                baseline,
                under_rt_baseline,
            });
            y += ext.ascent + ext.descent;
            prev_overflow_under = annot.overflow_under;
            prev_space_under = annot.space_under;
        }
        y += prev_overflow_under;
        self.horizontal_annotation_space = if container_style.border_width[2] > 0.0 {
            0.0
        } else {
            prev_space_under + container_style.padding[2]
        };

        // 2. 逐行排版，再为跨行尾随折叠空格定位下一行首逻辑字符的光标位置（支持混排 bidi）。
        let mut inline_elem_bounds: BTreeMap<NodeId, Rect> = BTreeMap::new();
        let line_count = lines.len();
        let mut line_edges: Vec<(f64, f64)> = Vec::with_capacity(line_count);
        for (line_idx, line) in lines.iter().enumerate() {
            let is_last_line = line_idx + 1 == line_count;
            let trim_end = trim_trailing_spaces(&items, line.range.start, line.range.end);
            let line_items = &items[line.range.start..trim_end];
            if line_items.is_empty() {
                line_edges.push((origin_x, origin_x));
                continue;
            }
            let edges = if line_items
                .iter()
                .any(|it| matches!(it.payload, InlinePayload::RubyColumn { .. }))
            {
                self.place_single_line_with_ruby(
                    line_items,
                    &container_style,
                    origin_x,
                    geoms[line_idx],
                    max_width,
                    font_metrics,
                    &mut inline_elem_bounds,
                )
            } else {
                self.place_single_line(
                    line_items,
                    items.get(line.range.end),
                    container_id,
                    &container_style,
                    origin_x,
                    geoms[line_idx],
                    max_width,
                    is_last_line,
                    line.hyphen_owner,
                    &mut inline_elem_bounds,
                )
            };
            line_edges.push(edges);
        }

        // CSS Text 3 / Blink `Range::getClientRects()`：断行处被折叠的行尾空格在当前行尾
        // 与下一行首个逻辑字素簇的逻辑起点各产出零宽矩形。
        self.emit_wrapped_space_rects(
            &items,
            &lines,
            &line_edges,
            &geoms,
            &container_style,
            origin_x,
            max_width,
        );

        for (elem_id, rect) in inline_elem_bounds {
            if elem_id != container_id {
                self.box_rects.insert(elem_id, rect);
            }
        }
        self.emit_collapsed_marks(&items, &collapsed, container_style.direction);

        InlineResult {
            height: y - origin_y,
            line_count,
            last_baseline: geoms.last().map(|g| g.baseline),
        }
    }

    /// 逻辑位置 `after_item` 之后的光标：前一个已排版文本项的行内末端，否则下一个已排版文本项的起点。
    /// 返回 `(x, 所在字素簇矩形的 y)`。
    fn caret_after_item(
        &self,
        items: &[InlineItem],
        after_item: Option<usize>,
        direction: Direction,
    ) -> Option<(f64, f64)> {
        let cluster_rect = |it: &InlineItem| -> Option<Rect> {
            let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = it.payload
            else {
                return None;
            };
            self.text_clusters
                .get(&text_node_id)?
                .rects
                .get(cluster_idx)?
                .last()
                .copied()
        };
        let next_from = match after_item.map(|i| i.min(items.len().saturating_sub(1))) {
            Some(i) => {
                if let Some(r) = cluster_rect(&items[i]) {
                    let precise_end = match items[i].payload {
                        InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            ..
                        } => self
                            .cluster_caret_end
                            .get(&(text_node_id, cluster_idx))
                            .copied(),
                        _ => None,
                    };
                    let x = match direction {
                        // 光标落在未取整的字前进末端（LayoutUnit 向下截断），而非外扩后的矩形右缘。
                        Direction::Ltr => precise_end.map_or(r.x + r.width, floor_layout_unit),
                        Direction::Rtl => r.x,
                    };
                    return Some((x, r.y));
                }
                i + 1
            }
            None => 0,
        };
        items.iter().skip(next_from).find_map(|it| {
            cluster_rect(it).map(|r| match direction {
                Direction::Ltr => (r.x, r.y),
                Direction::Rtl => (r.x + r.width, r.y),
            })
        })
    }

    /// 为 [`CollapsedMark`] 产出零宽矩形（Blink：折叠空白映射到相邻光标位置；整个文本节点都被折叠时没有矩形）。
    fn emit_collapsed_marks(
        &mut self,
        items: &[InlineItem],
        marks: &[CollapsedMark],
        direction: Direction,
    ) {
        let visible_nodes: BTreeSet<NodeId> = items
            .iter()
            .filter_map(|it| match it.payload {
                InlinePayload::Text { text_node_id, .. } => Some(text_node_id),
                _ => None,
            })
            .filter(|n| {
                self.text_clusters
                    .get(n)
                    .is_some_and(|tc| tc.rects.iter().any(|r| !r.is_empty()))
            })
            .collect();
        for mark in marks {
            match *mark {
                CollapsedMark::Space {
                    text_node,
                    cluster_idx,
                    owner,
                    after_item,
                } => {
                    if !visible_nodes.contains(&text_node) {
                        continue;
                    }
                    let Some((x, y)) = self.caret_after_item(items, after_item, direction) else {
                        continue;
                    };
                    let m = self.resolve_font_metrics(self.style(owner));
                    if let Some(rects) = self
                        .text_clusters
                        .get_mut(&text_node)
                        .and_then(|tc| tc.rects.get_mut(cluster_idx))
                    {
                        if rects.is_empty() {
                            rects.push(Rect {
                                x: snap_layout_unit(x),
                                y: snap_layout_unit(y),
                                width: 0.0,
                                height: snap_layout_unit(m.ascent + m.descent),
                            });
                        }
                    }
                }
                CollapsedMark::EmptyInline { elem, after_item } => {
                    if self.box_rects.contains_key(&elem) {
                        continue;
                    }
                    let Some((x, y)) = self.caret_after_item(items, after_item, direction) else {
                        continue;
                    };
                    let m = self.resolve_font_metrics(self.style(elem));
                    self.box_rects.insert(
                        elem,
                        Rect {
                            x: snap_layout_unit(x),
                            y: snap_layout_unit(y),
                            width: 0.0,
                            height: snap_layout_unit(m.ascent + m.descent),
                        },
                    );
                }
            }
        }
    }

    /// Blink `InlineBoxState::ComputeTextMetrics`：主字体整数 ascent / descent，
    /// 再按 `CalculateLeadingSpace` 把 `line-height` 与字体高度之差拆成上（向下取整）下两半。
    fn box_extent(&self, style: &ComputedStyle) -> VExtent {
        let m = self.resolve_font_metrics(style);
        let line_height = self.resolve_line_height(style);
        let leading = line_height - (m.ascent + m.descent);
        let half = (leading / 2.0).floor();
        VExtent {
            ascent: m.ascent + half,
            descent: m.descent + (leading - half),
        }
    }

    /// Blink `AccumulateUsedFonts`：回退字体按其自身 `line-height: normal` 行距加半行距。
    fn used_font_extent(font: &LoadedFont, font_size: f64) -> VExtent {
        let m = font.metrics(font_size);
        let leading = m.line_height_normal - (m.ascent + m.descent);
        let half = (leading / 2.0).floor();
        VExtent {
            ascent: m.ascent + half,
            descent: m.descent + (leading - half),
        }
    }

    /// 把 `owner` 到容器（不含）之间每个行内盒的度量并入行盒。
    fn unite_inline_ancestors(
        &self,
        owner: NodeId,
        container_id: NodeId,
        seen: &mut BTreeSet<NodeId>,
        ext: &mut VExtent,
    ) {
        let mut cur = Some(owner);
        while let Some(e) = cur {
            if e == container_id {
                break;
            }
            if seen.insert(e) {
                ext.unite(self.box_extent(self.style(e)));
            }
            cur = self.dom.node(e).parent;
        }
    }

    /// 一行的基线上 / 下高度（行盒高度 = ascent + descent）。
    fn line_extent(
        &self,
        line_items: &[InlineItem],
        container_id: NodeId,
        container_style: &ComputedStyle,
        hyphen_owner: Option<NodeId>,
    ) -> VExtent {
        let mut ext = self.box_extent(container_style);
        let mut seen: BTreeSet<NodeId> = BTreeSet::new();
        let mut used: BTreeSet<(NodeId, String)> = BTreeSet::new();
        for it in line_items {
            self.unite_inline_ancestors(it.owner_elem, container_id, &mut seen, &mut ext);
            match &it.payload {
                InlinePayload::RubyColumn {
                    ruby_elem,
                    base_items,
                    ..
                } => {
                    // 基文中的大字号行内盒也参与本行高度。rt 使用独立的注音基线。
                    for base in base_items {
                        self.unite_inline_ancestors(
                            base.owner_elem,
                            *ruby_elem,
                            &mut seen,
                            &mut ext,
                        );
                    }
                }
                InlinePayload::Atomic { elem_id } => {
                    if let Some(a) = self.atomic_boxes.get(elem_id) {
                        ext.unite(VExtent {
                            ascent: a.baseline,
                            descent: a.margin_height - a.baseline,
                        });
                    }
                }
                InlinePayload::Text { is_space, .. } => {
                    let style = self.style(it.owner_elem);
                    if *is_space || it.shaped_text.is_empty() {
                        continue;
                    }
                    if style.line_height != LineHeight::Normal {
                        continue;
                    }
                    let primary = self.fonts.primary_font(&style.font_family);
                    if let Some(f) =
                        pick_font_for_cluster(self.fonts, &style.font_family, &it.shaped_text)
                    {
                        let is_primary = primary.is_some_and(|p| p.family == f.family);
                        if !is_primary && used.insert((it.owner_elem, f.family.clone())) {
                            ext.unite(Self::used_font_extent(f, style.font_size));
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(owner) = hyphen_owner {
            self.unite_inline_ancestors(owner, container_id, &mut seen, &mut ext);
        }
        ext
    }

    /// 先把行内的 `inline-block` 原子盒在原点排版一遍，得到外边距盒尺寸与基线。
    fn measure_atomics(&mut self, items: &[InlineItem], avail_width: f64) {
        for it in items {
            if let InlinePayload::Atomic { elem_id } = it.payload {
                self.layout_atomic(elem_id, avail_width);
            }
        }
    }

    /// 原子行内盒（`inline-block`）：宽度 `auto` 时按 CSS 2.1 §10.3.9 收缩适应
    /// `min(max(min-content, 可用宽), max-content)`，并建立独立块格式化上下文。
    fn layout_atomic(&mut self, elem: NodeId, avail_width: f64) {
        let style = self.style(elem).clone();
        let [mt, mr, mb, ml] = style.margin;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let content_w = match style.width {
            LengthOrAuto::Px(w) => w,
            LengthOrAuto::Percent(p) => avail_width * p / 100.0,
            LengthOrAuto::Auto => {
                let (min_c, max_c) = self.intrinsic_widths(elem);
                let avail_content = (avail_width - ml - mr - hp).max(0.0);
                max_c.min(avail_content.max(min_c))
            }
        };
        let content_w = if style.writing_mode == WritingMode::HorizontalTb {
            style.max_inline_size.clamp(content_w, avail_width)
        } else {
            content_w
        };
        let set_width_override =
            !style.writing_mode.is_vertical() || !matches!(style.width, LengthOrAuto::Auto);
        if set_width_override {
            self.width_override.insert(elem, content_w);
        }
        let res = self.layout_block(elem, 0.0, mt, content_w + hp + ml + mr, true);
        if set_width_override {
            self.width_override.remove(&elem);
        }
        let rect = self.box_rects.get(&elem).copied().unwrap_or_else(zero_rect);
        let margin_height = mt + rect.height + mb;
        let baseline = res.last_baseline.map_or(margin_height, |b| mt + b);
        self.atomic_boxes.insert(
            elem,
            AtomicBox {
                margin_width: ml + rect.width + mr,
                margin_height,
                baseline,
            },
        );
    }

    /// 元素内容区的 (min-content, max-content) 宽度（CSS Sizing 3 §5）。
    fn intrinsic_widths(&mut self, id: NodeId) -> (f64, f64) {
        let style = self.style(id).clone();
        let children = self.dom.node(id).children.clone();
        if style.display == Display::Flex {
            let mut min_sum: f64 = 0.0;
            let mut max_sum: f64 = 0.0;
            let mut min_max: f64 = 0.0;
            let mut max_max: f64 = 0.0;
            let mut count = 0usize;
            for &c in &children {
                if !matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                    || self.style(c).display == Display::None
                {
                    continue;
                }
                let (mn, mx) = self.outer_intrinsic_contribution(c);
                min_sum += mn;
                max_sum += mx;
                min_max = min_max.max(mn);
                max_max = max_max.max(mx);
                count += 1;
            }
            let gaps = style.gap * count.saturating_sub(1) as f64;
            return match style.flex_direction {
                FlexDirection::Row | FlexDirection::RowReverse => {
                    if style.flex_wrap {
                        (min_max, max_sum + gaps)
                    } else {
                        (min_sum + gaps, max_sum + gaps)
                    }
                }
                _ => (min_max, max_max),
            };
        }
        let has_block_child = children.iter().any(|&c| self.is_block_level(c));
        if !has_block_child {
            return self.inline_intrinsic(id, &children);
        }
        let mut min_w: f64 = 0.0;
        let mut max_w: f64 = 0.0;
        for entry in self.flow_entries(&children) {
            let (mn, mx) = match entry {
                FlowEntry::Block(c) => self.outer_intrinsic_contribution(c),
                FlowEntry::Anonymous(nodes) => self.inline_intrinsic(id, &nodes),
            };
            min_w = min_w.max(mn);
            max_w = max_w.max(mx);
        }
        (min_w, max_w)
    }

    /// 是否为水平父盒里 `width` 非定值的竖排正交子盒（其内在宽度要先排版求块尺寸）。
    fn is_orthogonal_vertical_auto_width(&self, c: NodeId) -> bool {
        let cs = self.style(c);
        cs.writing_mode.is_vertical()
            && !matches!(cs.width, LengthOrAuto::Px(_))
            && self
                .dom
                .node(c)
                .parent
                .is_some_and(|p| self.style(p).writing_mode == WritingMode::HorizontalTb)
    }

    /// 子盒对父盒内在宽度的外边距盒贡献。
    fn outer_intrinsic_contribution(&mut self, c: NodeId) -> (f64, f64) {
        let cs = self.style(c).clone();
        if cs.display == Display::None {
            return (0.0, 0.0);
        }
        let mbp = cs.margin[1]
            + cs.margin[3]
            + cs.padding[1]
            + cs.padding[3]
            + cs.border_width[1]
            + cs.border_width[3];
        let clamp_px = |w: f64| {
            if cs.writing_mode == WritingMode::HorizontalTb {
                cs.max_inline_size.clamp_optional(w, None)
            } else {
                w
            }
        };
        match cs.width {
            LengthOrAuto::Px(w) => {
                let w = clamp_px(w);
                (w + mbp, w + mbp)
            }
            _ if self.is_orthogonal_vertical_auto_width(c) => {
                // CSS Writing Modes 3 §7.3：正交竖排子盒先完成尺寸阶段，它排版后的块尺寸（物理宽度）
                // 作为水平父盒行内方向 min-content / max-content 的输入（两者相同）。
                let border_w = self.measure_orthogonal_block(c).width;
                let outer_w = border_w + cs.margin[1] + cs.margin[3];
                (outer_w, outer_w)
            }
            _ => {
                let (mn, mx) = self.intrinsic_widths(c);
                (clamp_px(mn) + mbp, clamp_px(mx) + mbp)
            }
        }
    }

    /// 行内内容的 (min-content, max-content)：分别在 0 宽与无限宽下断行取最宽行。
    fn inline_intrinsic(&mut self, container_id: NodeId, children: &[NodeId]) -> (f64, f64) {
        let container_style = self.style(container_id).clone();
        let mut items: Vec<InlineItem> = Vec::new();
        let mut buf = String::new();
        let mut prev_ws = true;
        self.collect_inline_children(
            container_id,
            children,
            false,
            &mut items,
            &mut buf,
            &mut prev_ws,
        );
        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                buf.truncate(popped.buf_start);
            }
        }
        if items.is_empty() {
            return (0.0, 0.0);
        }
        let atomics: Vec<NodeId> = items
            .iter()
            .filter_map(|it| match it.payload {
                InlinePayload::Atomic { elem_id } => Some(elem_id),
                _ => None,
            })
            .collect();
        let contributions: Vec<(NodeId, (f64, f64))> = atomics
            .iter()
            .map(|&a| (a, self.outer_intrinsic_contribution(a)))
            .collect();

        let widest = |ctx: &mut Self, use_min: bool| -> f64 {
            for &(a, (mn, mx)) in &contributions {
                ctx.atomic_boxes.insert(
                    a,
                    AtomicBox {
                        margin_width: if use_min { mn } else { mx },
                        margin_height: 0.0,
                        baseline: 0.0,
                    },
                );
            }
            let limit = if use_min { 0.0 } else { f64::INFINITY };
            let mut trial_items = items.clone();
            let lines = ctx.compute_line_breaks(
                container_id,
                &mut trial_items,
                &buf,
                &container_style,
                limit,
                false,
                use_min,
            );
            let mut w: f64 = 0.0;
            for line in &lines {
                let end = trim_trailing_spaces(&trial_items, line.range.start, line.range.end);
                let mut lw =
                    ctx.measure_line_inline_size(&trial_items[line.range.start..end], false);
                if let Some(o) = line.hyphen_owner {
                    lw += ctx.hyphen_advance(o);
                }
                w = w.max(lw);
            }
            w
        };
        let min_c = widest(self, true);
        let max_c = widest(self, false);
        (min_c, max_c.max(min_c))
    }
    /// 在 `vertical-rl` 行内格式化上下文中排版元素 `container_id` 的所有列，返回自然总宽度。
    /// 竖排（`vertical-rl` / `vertical-lr`）行内格式化上下文排版，返回内容自然总宽度。
    fn layout_inline_vertical(
        &mut self,
        container_id: NodeId,
        content_x: f64,
        content_y: f64,
        max_height: f64,
        explicit_width: Option<f64>,
        writing_mode: WritingMode,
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
        // CSS Writing Modes 3 §6.1：`vertical-rl` 与 `vertical-lr` 的 line-over 均在物理右侧、
        // line-under 均在物理左侧；右侧半行距向负无穷取整，余量（含小数行高尾差）归左侧。
        let leading = line_height - font_box_width;
        let right_half_leading = (leading / 2.0).floor();
        let left_half_leading = leading - right_half_leading;

        let lines = self.compute_line_breaks(
            container_id,
            &mut items,
            &logical_buf,
            &container_style,
            max_height,
            true,
            false,
        );
        let is_lr = writing_mode == WritingMode::VerticalLr;
        let (start_side, end_side) = if is_lr { (3, 1) } else { (1, 3) };
        let mut col_offsets: Vec<f64> = Vec::with_capacity(lines.len());
        let mut cursor_b = 0.0_f64;
        let mut prev_space_end = if container_style.border_width[start_side] > 0.0 {
            container_style.padding[start_side]
        } else {
            self.vertical_annotation_space
                .max(container_style.margin[start_side].max(0.0))
                + container_style.padding[start_side]
        };
        let mut prev_overflow_end = 0.0_f64;
        for line in &lines {
            let trim_end = trim_trailing_spaces(&items, line.range.start, line.range.end);
            let col_items = &items[line.range.start..trim_end];
            let annot = self.vertical_column_annotation(
                col_items,
                line_height,
                font_box_width,
                left_half_leading,
            );
            // `vertical-rl` 块轴从右(over)向左(under)推进；`vertical-lr` 从左(under)向右(over)推进。
            let (start_overflow, start_space, end_overflow, end_space) = if is_lr {
                (
                    annot.overflow_under,
                    annot.space_under,
                    annot.overflow_over,
                    annot.space_over,
                )
            } else {
                (
                    annot.overflow_over,
                    annot.space_over,
                    annot.overflow_under,
                    annot.space_under,
                )
            };
            cursor_b += annotation_line_gap(
                prev_overflow_end,
                prev_space_end,
                start_overflow,
                start_space,
            );
            col_offsets.push(cursor_b);
            cursor_b += line_height;
            prev_overflow_end = end_overflow;
            prev_space_end = end_space;
        }
        let natural_w = cursor_b + prev_overflow_end;
        self.vertical_annotation_space = if container_style.border_width[end_side] > 0.0 {
            0.0
        } else {
            prev_space_end + container_style.padding[end_side]
        };
        let total_w = explicit_width.unwrap_or(natural_w);

        let mut inline_elem_bounds: BTreeMap<NodeId, Rect> = BTreeMap::new();
        for (col_idx, line) in lines.iter().enumerate() {
            let range = &line.range;
            let col_x = if is_lr {
                content_x + col_offsets[col_idx]
            } else {
                content_x + total_w - col_offsets[col_idx] - line_height
            };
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

    /// 计算横排行内 `text-emphasis` 着重号与 `<ruby>` 注音的综合注解溢出与可用空间
    /// （对齐 Blink `ComputeAnnotationOverflow` 与 `AdjustTextOverUnderOffsetsForEmHeight`）。
    fn horizontal_line_annotation(
        &self,
        line_items: &[InlineItem],
        ext: VExtent,
    ) -> LineAnnotationSpace {
        let line_under = ext.ascent + ext.descent;
        let mut content_over = ext.ascent;
        let mut content_under = ext.ascent;
        let mut has_over = false;
        let mut has_under = false;

        for it in line_items {
            if let InlinePayload::RubyColumn {
                ruby_elem,
                rt_elem,
                rt_items,
                ..
            } = &it.payload
            {
                let (item_over, item_under, ruby_over, ruby_under) =
                    self.ruby_column_annotation_bounds(*ruby_elem, *rt_elem, rt_items, ext.ascent);
                content_over = content_over.min(item_over);
                content_under = content_under.max(item_under);
                has_over |= ruby_over;
                has_under |= ruby_under;
                continue;
            }
            if !it.is_plain_text() || it.shaped_text.is_empty() {
                continue;
            }
            let st = self.style(it.owner_elem);
            let m = self.resolve_font_metrics(st);
            let typo_ratio = self
                .fonts
                .primary_font(&st.font_family)
                .and_then(LoadedFont::typo_ascent_ratio)
                .unwrap_or(0.8);
            let over_diff = (m.ascent - st.font_size * typo_ratio).max(0.0).floor();
            let under_diff = (m.descent - st.font_size * (1.0 - typo_ratio))
                .max(0.0)
                .floor();
            let mut item_over = (ext.ascent - m.ascent) + over_diff;
            let mut item_under = (ext.ascent + m.descent) - under_diff;
            if st.text_emphasis.is_some() {
                let mark_h = (st.font_size * 0.5).round();
                if st.text_emphasis_position.is_over(false) {
                    item_over -= mark_h;
                    has_over = true;
                } else {
                    item_under += mark_h;
                    has_under = true;
                }
            }
            content_over = content_over.min(item_over);
            content_under = content_under.max(item_under);
        }
        finalize_annotation_space(line_under, content_over, content_under, has_over, has_under)
    }

    /// 计算单个水平 `<ruby>` 列在行内坐标系（行顶 `0`，基线 `line_ascent`）下的上下注解边界。
    fn ruby_column_annotation_bounds(
        &self,
        ruby_elem: NodeId,
        rt_elem: Option<NodeId>,
        rt_items: &[InlineItem],
        line_ascent: f64,
    ) -> (f64, f64, bool, bool) {
        let base = self.style(ruby_elem);
        let base_em = self.ruby_em_extent(base);
        let mut item_over = line_ascent - base_em.ascent;
        let mut item_under = line_ascent + base_em.descent;
        let (mut has_over, mut has_under) = (false, false);
        if let Some(rt) = rt_elem {
            if !rt_items.is_empty() {
                let rt_em = self.ruby_em_extent(self.style(rt));
                let rt_h = rt_em.ascent + rt_em.descent;
                if base.ruby_position == RubyPosition::Under {
                    item_under += rt_h;
                    has_under = true;
                } else {
                    item_over -= rt_h;
                    has_over = true;
                }
            }
        }
        (item_over, item_under, has_over, has_under)
    }

    /// 计算竖排列内 `text-emphasis` 着重号与 `<ruby>` 注音的综合注解溢出与可用空间
    /// （坐标系以物理右侧 `over` 为起点 `0`、物理左侧 `under` 为终点 `line_height`）。
    fn vertical_column_annotation(
        &self,
        col_items: &[InlineItem],
        line_height: f64,
        font_box_width: f64,
        left_half_leading: f64,
    ) -> LineAnnotationSpace {
        let right_half_leading = line_height - font_box_width - left_half_leading;
        let primary_half = font_box_width / 2.0;
        let center_from_right = right_half_leading + primary_half;
        let mut content_over = center_from_right;
        let mut content_under = center_from_right;
        let mut has_over = false;
        let mut has_under = false;

        for it in col_items {
            if let InlinePayload::RubyColumn {
                ruby_elem,
                rt_elem,
                rt_items,
                ..
            } = &it.payload
            {
                let (item_over, item_under, ruby_over, ruby_under) = self
                    .vertical_ruby_annotation_bounds(
                        *ruby_elem,
                        *rt_elem,
                        rt_items,
                        center_from_right,
                    );
                content_over = content_over.min(item_over);
                content_under = content_under.max(item_under);
                has_over |= ruby_over;
                has_under |= ruby_under;
                continue;
            }
            if !it.is_plain_text() || it.shaped_text.is_empty() {
                continue;
            }
            let st = self.style(it.owner_elem);
            let norm_half = st.font_size.round() / 2.0;
            let half_diff = (primary_half - norm_half).max(0.0).floor();
            let mut item_over = right_half_leading + half_diff;
            let mut item_under = right_half_leading + font_box_width - half_diff;
            if st.text_emphasis.is_some() {
                let mark_h = (st.font_size * 0.5).round();
                if st.text_emphasis_position.is_over(true) {
                    item_over -= mark_h;
                    has_over = true;
                } else {
                    item_under += mark_h;
                    has_under = true;
                }
            }
            content_over = content_over.min(item_over);
            content_under = content_under.max(item_under);
        }
        finalize_annotation_space(
            line_height,
            content_over,
            content_under,
            has_over,
            has_under,
        )
    }

    /// 计算单个竖排 `<ruby>` 列在列内坐标系（物理右侧 `0`，中央基线 `center_from_right`）下的左右注解边界。
    fn vertical_ruby_annotation_bounds(
        &self,
        ruby_elem: NodeId,
        rt_elem: Option<NodeId>,
        rt_items: &[InlineItem],
        center_from_right: f64,
    ) -> (f64, f64, bool, bool) {
        let base = self.style(ruby_elem);
        let base_em_half = (base.font_size / 2.0).ceil();
        let mut item_over = center_from_right - base_em_half;
        let mut item_under = center_from_right + base_em_half;
        let (mut has_over, mut has_under) = (false, false);
        if let Some(rt) = rt_elem {
            if !rt_items.is_empty() {
                let rt_em = (self.style(rt).font_size / 2.0).ceil() * 2.0;
                if base.ruby_position == RubyPosition::Under {
                    item_under += rt_em;
                    has_under = true;
                } else {
                    item_over -= rt_em;
                    has_over = true;
                }
            }
        }
        (item_over, item_under, has_over, has_under)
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
    ///
    /// 断点来源：UAX #14 断行机会、`<br>` 强制断行、软连字符，以及 `hyphens: auto` 的断字点
    /// （后两者在行尾插入连字符，其宽度计入本行）。贪心取能放下的最后一个断点（与 Blink
    /// `ShapingLineBreaker` 一致：断字点只在溢出的词内才会晚于最后一个空格断点）。
    /// `for_min_content` 为真时只把 `overflow-wrap: anywhere` 视为词内可断（CSS Text 3 §5.5）。
    #[allow(clippy::too_many_arguments)]
    fn compute_line_breaks(
        &self,
        container_id: NodeId,
        items: &mut Vec<InlineItem>,
        logical_buf: &str,
        container_style: &ComputedStyle,
        max_inline_size: f64,
        vertical: bool,
        for_min_content: bool,
    ) -> Vec<LineInfo> {
        let lang = self.dom.effective_lang(container_id);
        let break_bytes = line_break_opportunities_for_lang(
            logical_buf,
            container_style.line_break,
            container_style.word_break,
            lang.as_deref(),
        );
        let hyphen_points = if vertical {
            BTreeMap::new()
        } else {
            self.hyphenation_opportunities(items, logical_buf, &break_bytes)
        };
        // 断在 `idx` 之后时若需插入连字符，返回连字符的样式元素。
        let hyphen_after =
            |items: &[InlineItem], line_start: usize, idx: usize| -> Option<NodeId> {
                if idx + 1 >= items.len() {
                    return None;
                }
                if items[idx].is_soft_hyphen() {
                    return Some(items[idx].owner_elem);
                }
                let point = hyphen_points.get(&items[idx].buf_end)?;
                // Blink `ShouldHyphenate`：段落最后一个词只有在它是行首词（或整段只有这一个词）时才断字。
                if point.last_word_of_paragraph && items[line_start].buf_start < point.word_start {
                    return None;
                }
                Some(point.owner)
            };
        let fits = |w: f64| w <= max_inline_size + (1.0 / 64.0);

        let mut lines: Vec<LineInfo> = Vec::new();
        let mut line_start: usize = 0;

        while line_start < items.len() {
            while line_start < items.len() && items[line_start].is_space() {
                line_start += 1;
            }
            if line_start >= items.len() {
                break;
            }

            let mut best: Option<(usize, Option<NodeId>)> = None;
            let mut first_overflow: Option<(usize, Option<NodeId>)> = None;
            let mut idx = line_start;
            while idx < items.len() {
                let next_idx = idx + 1;
                let forced = items[idx].is_forced_break();
                let hyphen = hyphen_after(items, line_start, idx);
                let initial_hyphen = idx == line_start
                    && container_style.word_break == WordBreak::BreakAll
                    && container_style.line_break != LineBreak::Anywhere
                    && joins_initial_hyphen(
                        &items[idx].shaped_text,
                        &logical_buf[items[idx].buf_end..],
                    );
                let is_break_after = next_idx == items.len()
                    || forced
                    || (!initial_hyphen && break_bytes.contains(&items[idx].buf_end))
                    || hyphen.is_some();
                if is_break_after {
                    let fit_end =
                        hang_trailing_white_space(items, logical_buf, line_start, next_idx);
                    let mut w =
                        self.measure_line_inline_size(&items[line_start..fit_end], vertical);
                    if let Some(owner) = hyphen {
                        w += self.hyphen_advance(owner);
                    }
                    if fits(w) {
                        best = Some((next_idx, hyphen));
                        if forced {
                            break;
                        }
                    } else {
                        if best.is_none() {
                            first_overflow = Some((next_idx, hyphen));
                        }
                        // 对齐 Blink `LineBreaker::HandleRuby`：当行末溢出的下一项是多字 `<ruby>` 柱时，
                        // 尝试在剩余空间内同步拆分其基文与注音，将前半段放入本行、后半段接续到下一行。
                        let cand_idx = best.map_or(line_start, |(e, _)| e);
                        if self.try_split_ruby_column(
                            items,
                            line_start,
                            cand_idx,
                            max_inline_size,
                            container_style,
                            &break_bytes,
                            lang.as_deref(),
                            vertical,
                        ) {
                            best = Some((cand_idx + 1, None));
                        }
                        break;
                    }
                }
                idx = next_idx;
            }

            let (end, hyphen_owner) = match best {
                Some(b) => b,
                None => {
                    // 第一个合法断点就超宽：`overflow-wrap: break-word / anywhere` 时在词内
                    // 按字素簇截断，否则整个不可断词放进本行（溢出）。
                    let allow_midword = match container_style.overflow_wrap {
                        OverflowWrap::Anywhere => true,
                        OverflowWrap::BreakWord => !for_min_content,
                        OverflowWrap::Normal => false,
                    };
                    let (legal_end, legal_hyphen) = first_overflow.unwrap_or((items.len(), None));
                    if allow_midword && legal_end > line_start + 1 {
                        let mut fit_end = line_start + 1;
                        while fit_end < legal_end {
                            let w = self
                                .measure_line_inline_size(&items[line_start..=fit_end], vertical);
                            if fits(w) {
                                fit_end += 1;
                            } else {
                                break;
                            }
                        }
                        if fit_end >= legal_end {
                            (legal_end, legal_hyphen)
                        } else {
                            (fit_end, None)
                        }
                    } else {
                        (legal_end, legal_hyphen)
                    }
                }
            };

            lines.push(LineInfo {
                range: line_start..end,
                hyphen_owner,
            });
            line_start = end;
        }
        lines
    }

    /// 对齐 Blink `LineBreaker::HandleRuby`：当 `items[cand_idx]` 为可断行的多字 `RubyColumn` 时，
    /// 在当前行剩余空间内分别按合法断行点截断基文与注音，将原项拆分为前后两项写回 `items`。
    #[allow(clippy::too_many_arguments)]
    fn try_split_ruby_column(
        &self,
        items: &mut Vec<InlineItem>,
        line_start: usize,
        cand_idx: usize,
        max_inline_size: f64,
        container_style: &ComputedStyle,
        break_bytes: &BTreeSet<usize>,
        lang: Option<&str>,
        vertical: bool,
    ) -> bool {
        if !max_inline_size.is_finite() || max_inline_size <= 0.0 || cand_idx >= items.len() {
            return false;
        }
        let InlinePayload::RubyColumn {
            ruby_elem,
            is_first_in_ruby,
            is_last_in_ruby,
            base_items,
            rt_elem,
            rt_items,
            rt_leading_spaces,
            ..
        } = &items[cand_idx].payload
        else {
            return false;
        };
        if base_items.len() <= 1 && rt_items.len() <= 1 {
            return false;
        }
        let prefix_w = self.measure_line_inline_size(&items[line_start..cand_idx], vertical);
        let avail = max_inline_size - prefix_w;
        if avail <= 0.0 {
            return false;
        }

        let ruby_elem = *ruby_elem;
        let is_first_in_ruby = *is_first_in_ruby;
        let is_last_in_ruby = *is_last_in_ruby;
        let rt_elem = *rt_elem;
        let orig_leading = rt_leading_spaces.clone();

        // 若 `<ruby>` 之后紧跟不可前置标点（如句号 `。`），不能只拆出全部基文而把标点留在下一行首。
        let must_leave_base =
            cand_idx + 1 < items.len() && !break_bytes.contains(&items[cand_idx].buf_end);
        let max_base_split = if must_leave_base {
            base_items.len().saturating_sub(1)
        } else {
            base_items.len()
        };
        let base_split = self.find_ruby_sub_break(
            base_items,
            max_base_split,
            avail,
            container_style,
            lang,
            vertical,
        );
        if base_split == 0 {
            return false;
        }

        let (rt_split, rt_trim) = if rt_items.is_empty() {
            (0, 0)
        } else {
            let rt_style = rt_elem.map_or(container_style, |id| self.style(id));
            let rt_lang = rt_elem.and_then(|id| self.dom.effective_lang(id));
            let s = self.find_ruby_sub_break(
                rt_items,
                rt_items.len(),
                avail,
                rt_style,
                rt_lang.as_deref().or(lang),
                vertical,
            );
            if s == 0 {
                return false;
            }
            let trim = trim_trailing_spaces(rt_items, 0, s);
            (s, trim)
        };

        if base_split >= base_items.len() && rt_split >= rt_items.len() {
            return false;
        }

        let orig = items[cand_idx].clone();
        let InlinePayload::RubyColumn {
            mut base_items,
            mut rt_items,
            rt_trailing_spaces: orig_trailing,
            ..
        } = orig.payload
        else {
            return false;
        };
        let mut rt_next = rt_split;
        while rt_next < rt_items.len() && rt_items[rt_next].is_space() {
            rt_next += 1;
        }
        let wrapped_spaces: Vec<(NodeId, usize)> = rt_items[rt_trim..rt_next]
            .iter()
            .filter_map(|it| match it.payload {
                InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    is_space: true,
                    ..
                } => Some((text_node_id, cluster_idx)),
                _ => None,
            })
            .collect();

        let base_rest = base_items.split_off(base_split);
        let rt_rest = if rt_next <= rt_items.len() {
            rt_items.split_off(rt_next)
        } else {
            Vec::new()
        };
        rt_items.truncate(rt_trim);

        let part1_text: String = base_items
            .iter()
            .map(|it| it.shaped_text.as_str())
            .collect();
        let part2_text: String = base_rest.iter().map(|it| it.shaped_text.as_str()).collect();
        let mid_byte = (orig.buf_start + part1_text.len()).min(orig.buf_end);

        let part1 = InlineItem {
            owner_elem: ruby_elem,
            shaped_text: part1_text,
            buf_start: orig.buf_start,
            buf_end: mid_byte,
            payload: InlinePayload::RubyColumn {
                ruby_elem,
                is_first_in_ruby,
                is_last_in_ruby: false,
                base_items,
                rt_elem,
                rt_items,
                rt_trailing_spaces: wrapped_spaces.clone(),
                rt_leading_spaces: orig_leading,
            },
        };
        let part2 = InlineItem {
            owner_elem: ruby_elem,
            shaped_text: part2_text,
            buf_start: mid_byte,
            buf_end: orig.buf_end,
            payload: InlinePayload::RubyColumn {
                ruby_elem,
                is_first_in_ruby: false,
                is_last_in_ruby,
                base_items: base_rest,
                rt_elem,
                rt_items: rt_rest,
                rt_trailing_spaces: orig_trailing,
                rt_leading_spaces: wrapped_spaces,
            },
        };
        items[cand_idx] = part1;
        items.insert(cand_idx + 1, part2);
        true
    }

    /// 在 `sub_items` 中按 UAX #14 合法断行机会求不超过 `avail`（允许 1/64 px 误差）的最长前缀项数。
    fn find_ruby_sub_break(
        &self,
        sub_items: &[InlineItem],
        max_len: usize,
        avail: f64,
        style: &ComputedStyle,
        lang: Option<&str>,
        vertical: bool,
    ) -> usize {
        let mut text = String::new();
        let mut byte_ends: Vec<usize> = Vec::with_capacity(sub_items.len());
        for it in sub_items {
            text.push_str(&it.shaped_text);
            byte_ends.push(text.len());
        }
        let breaks =
            line_break_opportunities_for_lang(&text, style.line_break, style.word_break, lang);
        let mut best = 0;
        for k in 1..=max_len.min(sub_items.len()) {
            let legal = k == sub_items.len() || breaks.contains(&byte_ends[k - 1]);
            if !legal {
                continue;
            }
            let trim = trim_trailing_spaces(sub_items, 0, k);
            let w: f64 = self
                .shape_plain_items_advances(&sub_items[..trim], vertical)
                .into_iter()
                .sum();
            if w <= avail + (1.0 / 64.0) {
                best = k;
            } else {
                break;
            }
        }
        best
    }

    /// `hyphens: auto` 的断字点：按 UAX #14 断行机会切出「词」，交给对应语言的断字器
    /// （Blink `ShapingLineBreaker::Hyphenate` → `Hyphenation::HyphenLocations`）。
    /// 返回「在该逻辑字节偏移之前可断开」→ 连字符样式元素。
    fn hyphenation_opportunities(
        &self,
        items: &[InlineItem],
        logical_buf: &str,
        break_bytes: &BTreeSet<usize>,
    ) -> BTreeMap<usize, HyphenPoint> {
        let mut out: BTreeMap<usize, HyphenPoint> = BTreeMap::new();
        if !items
            .iter()
            .any(|it| it.is_plain_text() && self.style(it.owner_elem).hyphens == Hyphens::Auto)
        {
            return out;
        }
        let mut bounds: Vec<usize> = vec![0];
        bounds.extend(break_bytes.iter().copied());
        if bounds.last() != Some(&logical_buf.len()) {
            bounds.push(logical_buf.len());
        }
        let starts: BTreeMap<usize, usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.buf_start < it.buf_end)
            .map(|(i, it)| (it.buf_start, i))
            .collect();
        for w in bounds.windows(2) {
            let (s, e) = (w[0], w[1]);
            if s >= e {
                continue;
            }
            let seg_items: Vec<&InlineItem> = items
                .iter()
                .filter(|it| it.buf_start >= s && it.buf_end <= e && it.buf_start < it.buf_end)
                .collect();
            let Some(first) = seg_items.iter().find(|it| !it.is_space()) else {
                continue;
            };
            if !seg_items.iter().all(|it| it.is_plain_text()) {
                continue;
            }
            let owner = first.owner_elem;
            if self.style(owner).hyphens != Hyphens::Auto {
                continue;
            }
            let lang = self.dom.effective_lang(owner);
            let Some(hyphenator) = self.hyphenation.for_lang(lang.as_deref()) else {
                continue;
            };
            let is_space = |c: char| c.is_whitespace();
            let word_start = first.buf_start;
            let last_word_of_paragraph = logical_buf[e..].chars().all(is_space)
                && !logical_buf[..word_start].chars().all(is_space);
            for loc in hyphenator.hyphen_locations(&logical_buf[s..e]) {
                let abs = s + loc;
                let Some(&item_idx) = starts.get(&abs) else {
                    continue;
                };
                if item_idx == 0 {
                    continue;
                }
                let before = &items[item_idx - 1];
                if self.style(before.owner_elem).hyphens == Hyphens::Auto {
                    out.insert(
                        abs,
                        HyphenPoint {
                            owner: before.owner_elem,
                            word_start,
                            last_word_of_paragraph,
                        },
                    );
                }
            }
        }
        out
    }

    /// Blink `ComputedStyle::HyphenString`：主字体有 U+2010 则用它，否则用 U+002D。
    fn hyphen_text(&self, style: &ComputedStyle) -> (&'static str, Option<&LoadedFont>) {
        let primary = self.fonts.primary_font(&style.font_family);
        let has_hyphen = primary.is_some_and(|f| f.has_glyph('\u{2010}'));
        (if has_hyphen { "\u{2010}" } else { "-" }, primary)
    }

    /// 行尾连字符的行进宽度。
    fn hyphen_advance(&self, owner: NodeId) -> f64 {
        let style = self.style(owner);
        let (text, font) = self.hyphen_text(style);
        let Some(font) = font else {
            return 0.0;
        };
        let lang = self.dom.effective_lang(owner);
        shape_run(
            text,
            font,
            ShapeOptions {
                font_size: style.font_size,
                font_weight: style.font_weight,
                rtl: false,
                vertical: false,
                lang: lang.as_deref(),
                letter_spacing: 0.0,
                word_spacing: 0.0,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &[],
            },
        )
        .total_advance
    }
    #[allow(clippy::too_many_arguments)]
    fn emit_wrapped_space_rects(
        &mut self,
        items: &[InlineItem],
        lines: &[LineInfo],
        line_edges: &[(f64, f64)],
        geoms: &[LineGeom],
        container_style: &ComputedStyle,
        origin_x: f64,
        max_width: f64,
    ) {
        let line_count = lines.len();
        for (line_idx, line) in lines.iter().enumerate() {
            if line_idx + 1 == line_count {
                continue;
            }
            let range = &line.range;
            let trim_end = trim_trailing_spaces(items, range.start, range.end);
            if trim_end >= range.end {
                continue;
            }
            let next_range = &lines[line_idx + 1].range;
            let next_trim_end = trim_trailing_spaces(items, next_range.start, next_range.end);
            let end_x = self.cur_line_logical_end_caret_x(
                items,
                range.start..trim_end,
                line_edges[line_idx],
                container_style.direction,
            );
            let next_start_x = self.next_line_logical_caret_x(
                items,
                next_range,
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
                    // Blink `Range::getClientRects()` 仅在该文本节点实际存在文本片段的行上
                    // 为断行尾随折叠空格产出零宽矩形：跨行内元素边界时不再多出另一行的矩形，
                    // 两端都属不同节点的孤立空格文本节点产出空列表。
                    let has_cur_line_text = items[range.start..trim_end].iter().any(|it| {
                        matches!(
                            it.payload,
                            InlinePayload::Text {
                                text_node_id: id,
                                ..
                            } if id == text_node_id
                        )
                    });
                    let has_next_line_text =
                        items[next_range.start..next_trim_end].iter().any(|it| {
                            matches!(
                                it.payload,
                                InlinePayload::Text {
                                    text_node_id: id,
                                    ..
                                } if id == text_node_id
                            )
                        });
                    let m = self.resolve_font_metrics(self.style(ws.owner_elem));
                    let height = snap_layout_unit(m.ascent + m.descent);
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        if has_cur_line_text {
                            tc.rects[cluster_idx].push(Rect {
                                x: end_x,
                                y: snap_layout_unit(geoms[line_idx].baseline - m.ascent),
                                width: 0.0,
                                height,
                            });
                        }
                        if has_next_line_text {
                            tc.rects[cluster_idx].push(Rect {
                                x: next_start_x,
                                y: snap_layout_unit(geoms[line_idx + 1].baseline - m.ascent),
                                width: 0.0,
                                height,
                            });
                        }
                    }
                }
            }
        }
    }

    /// 计算当前行末逻辑非空字素簇的逻辑末端 x（按 UAX #9 解析方向：LTR 取右缘，RTL 取左缘），
    /// 以在嵌入异向 bidi 段（如 RTL 段落中的 LTR `<bdi>`）断行时将尾随空格落在正确段尾。
    fn cur_line_logical_end_caret_x(
        &self,
        items: &[InlineItem],
        cur_range: std::ops::Range<usize>,
        line_edges: (f64, f64),
        base_direction: Direction,
    ) -> f64 {
        let fallback = match base_direction {
            Direction::Ltr => floor_layout_unit(line_edges.1),
            Direction::Rtl => floor_layout_unit(line_edges.0),
        };
        let Some(last) = items[cur_range.clone()]
            .iter()
            .rev()
            .find(|it| !it.is_space() && !it.shaped_text.is_empty())
        else {
            return fallback;
        };
        let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } = last.payload
        else {
            return fallback;
        };
        let Some(rect) = self
            .text_clusters
            .get(&text_node_id)
            .and_then(|tc| tc.rects.get(cluster_idx))
            .and_then(|rs| rs.last())
        else {
            return fallback;
        };
        let mut cur_str = String::new();
        let mut last_byte_start = 0;
        for it in &items[cur_range] {
            let s = cur_str.len();
            cur_str.push_str(&it.shaped_text);
            if std::ptr::eq(it, last) {
                last_byte_start = s;
            }
        }
        let last_rtl = bidi_visual_runs(&cur_str, base_direction)
            .into_iter()
            .find(|r| last_byte_start >= r.byte_start && last_byte_start < r.byte_end)
            .map_or(base_direction == Direction::Rtl, |r| r.rtl);
        if last_rtl {
            snap_layout_unit(rect.x)
        } else {
            self.cluster_caret_end
                .get(&(text_node_id, cluster_idx))
                .copied()
                .map_or_else(|| snap_layout_unit(rect.x + rect.width), floor_layout_unit)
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
            self.cluster_caret_end
                .get(&(text_node_id, cluster_idx))
                .copied()
                .map_or_else(|| snap_layout_unit(rect.x + rect.width), floor_layout_unit)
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
        if self.style(elem_id).display == Display::None {
            self.box_rects.insert(elem_id, zero_rect());
            return;
        }
        let children = self.dom.node(elem_id).children.clone();
        self.collect_inline_children(elem_id, &children, vertical, items, buf, prev_was_space);
    }

    /// 原子盒在断行缓冲区只占一个 U+FFFC，词首判断却需要它的最后一个可见文本字符。
    fn trailing_text_char(&self, id: NodeId) -> Option<char> {
        let node = self.dom.node(id);
        match &node.kind {
            NodeKind::Text(text) => text.chars().next_back(),
            NodeKind::Element { .. } if self.style(id).display == Display::None => None,
            NodeKind::Element { tag, .. } if tag == "br" => Some('\n'),
            NodeKind::Element { .. } => node
                .children
                .iter()
                .rev()
                .find_map(|&child| self.trailing_text_char(child)),
            _ => None,
        }
    }

    /// 把 `elem_id` 的一组子节点收集为逻辑行内项（空白折叠、`text-transform`、原子盒、`<br>`）。
    fn collect_inline_children(
        &mut self,
        elem_id: NodeId,
        children: &[NodeId],
        vertical: bool,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        let style = self.style(elem_id).clone();
        let lang = self.dom.effective_lang(elem_id);
        for &child in children {
            match &self.dom.node(child).kind {
                NodeKind::Element { tag, .. } => {
                    let is_br = tag == "br";
                    let cstyle = self.style(child).clone();
                    if cstyle.display == Display::None {
                        self.box_rects.insert(child, zero_rect());
                    } else if is_br {
                        // `<br>`：强制断行（UAX #14 BK），其后的行首空白照常折叠。
                        let buf_start = buf.len();
                        buf.push('\n');
                        items.push(InlineItem {
                            owner_elem: elem_id,
                            shaped_text: String::new(),
                            buf_start,
                            buf_end: buf.len(),
                            payload: InlinePayload::ForcedBreak { elem_id: child },
                        });
                        *prev_was_space = true;
                    } else if cstyle.display == Display::InlineBlock && !vertical {
                        // 原子行内盒：整体参与断行，按 U+FFFC 参与 UAX #14 / UAX #9。
                        let buf_start = buf.len();
                        buf.push('\u{FFFC}');
                        items.push(InlineItem {
                            owner_elem: elem_id,
                            shaped_text: "\u{FFFC}".to_owned(),
                            buf_start,
                            buf_end: buf.len(),
                            payload: InlinePayload::Atomic { elem_id: child },
                        });
                        *prev_was_space = false;
                    } else if cstyle.display == Display::Ruby {
                        self.collect_ruby_columns(child, vertical, items, buf, prev_was_space);
                    } else if vertical && cstyle.text_combine_upright == TextCombineUpright::All {
                        self.collect_text_combine(child, items, buf, prev_was_space);
                    } else {
                        let before = items.len();
                        self.collect_inline_items(child, vertical, items, buf, prev_was_space);
                        if items.len() == before {
                            if let Some(log) = self.collapse_log.as_mut() {
                                log.push(CollapsedMark::EmptyInline {
                                    elem: child,
                                    after_item: before.checked_sub(1),
                                });
                            }
                        }
                    }
                }
                NodeKind::Text(text) => {
                    let boundaries =
                        (style.text_transform == TextTransform::Capitalize).then(|| {
                            let previous = match items.last().map(|item| &item.payload) {
                                Some(InlinePayload::Atomic { elem_id }) => {
                                    self.trailing_text_char(*elem_id)
                                }
                                _ => buf.chars().next_back(),
                            };
                            capitalize_boundaries(text, previous)
                        });
                    let slices = match self.text_clusters.get_mut(&child) {
                        Some(tc) => {
                            // 每次重新排版前清空上一轮（如内在尺寸测量）留下的矩形。
                            tc.rects.iter_mut().for_each(Vec::clear);
                            tc.slices.clone()
                        }
                        None => continue,
                    };
                    for (cluster_idx, slice) in slices.iter().enumerate() {
                        let is_ws = slice
                            .text
                            .chars()
                            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
                        if is_ws {
                            if *prev_was_space {
                                let after_item = items.len().checked_sub(1);
                                if let Some(log) = self.collapse_log.as_mut() {
                                    log.push(CollapsedMark::Space {
                                        text_node: child,
                                        cluster_idx,
                                        owner: elem_id,
                                        after_item,
                                    });
                                }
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
                        let mut transformed = if let Some(starts) = &boundaries {
                            capitalize_cluster(
                                &slice.text,
                                !starts.contains(&slice.byte_start),
                                lang.as_deref(),
                            )
                        } else {
                            apply_text_transform(&slice.text, style.text_transform, lang.as_deref())
                        };
                        // 两个断行项共享同一 DOM 字素簇。只有实际换行时才产生第二个矩形。
                        let tail = if !vertical
                            && style.word_break == WordBreak::BreakAll
                            && style.line_break != LineBreak::Anywhere
                        {
                            complex_break_tail(&transformed).map(|at| transformed.split_off(at))
                        } else {
                            None
                        };
                        if is_shy {
                            transformed.clear();
                        }
                        for part in std::iter::once(transformed).chain(tail) {
                            let buf_start = buf.len();
                            buf.push_str(&part);
                            items.push(InlineItem {
                                owner_elem: elem_id,
                                shaped_text: part,
                                buf_start,
                                buf_end: buf.len(),
                                payload: InlinePayload::Text {
                                    text_node_id: child,
                                    cluster_idx,
                                    is_space: false,
                                    is_soft_hyphen: is_shy,
                                },
                            });
                        }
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
        // Ruby 列内部有独立的项序列，其折叠空白不进当前行内格式化上下文的记录。
        let saved_log = self.collapse_log.take();
        self.collect_ruby_columns_inner(ruby_id, vertical, items, buf, prev_was_space);
        self.collapse_log = saved_log;
    }

    fn collect_ruby_columns_inner(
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
                    let slices = match self.text_clusters.get_mut(&child) {
                        Some(tc) => {
                            tc.rects.iter_mut().for_each(Vec::clear);
                            tc.slices.clone()
                        }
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
                    rt_trailing_spaces: Vec::new(),
                    rt_leading_spaces: Vec::new(),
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
            // 无单位行高继承倍率。先将当前元素字号就近量化，再截取乘积的布局单位。
            LineHeight::Number(n) => floor_layout_unit(snap_layout_unit(style.font_size) * n),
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
                InlinePayload::ForcedBreak { .. } => i += 1,
                InlinePayload::Atomic { elem_id } => {
                    total += self
                        .atomic_boxes
                        .get(elem_id)
                        .map_or(0.0, |a| a.margin_width);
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
        let shaped = crate::text::shape_with_script(
            sub.script,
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
            let shaped = crate::text::shape_with_script(
                sub.script,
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
            ..
        } = &line_items[idx].payload
        else {
            return MeasuredRuby::empty();
        };

        let base_nat_advs = self.shape_plain_items_advances(base_items, vertical);
        let rt_nat_advs = self.shape_plain_items_advances(rt_items, vertical);
        // 对齐 Blink `LogicalRubyColumn`：列宽按 `LayoutUnit::FromFloatCeil` 向上取整到 1/64 px 网格；
        // 基文按对称向零截断 `inset` 展开后的总宽作为列前进步长（奇数 1/64 px 余量下少 1/64 px）。
        let base_nat: f64 = base_nat_advs.iter().sum::<f64>();
        let rt_nat: f64 = rt_nat_advs.iter().sum::<f64>();
        let col_size = ceil_layout_unit(base_nat.max(rt_nat));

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

        let col_advance_base = if base_advs.is_empty() {
            col_size
        } else {
            snap_layout_unit(base_advs.iter().sum::<f64>())
        };

        MeasuredRuby {
            col_size,
            start_overhang,
            advance: (col_advance_base - start_overhang - end_overhang).max(0.0),
            base_advs,
            rt_advs,
        }
    }

    /// 记录字素簇在本行的矩形：break-all 拆开的同一簇在同一行内合并成 Range 的一个矩形，
    /// 跨行（即使 y 相同，如 `line-height: 0`）保留多个矩形。`clusters_on_line` 每行新建。
    fn push_cluster_rect(
        &mut self,
        clusters_on_line: &mut BTreeSet<(NodeId, usize)>,
        text_node_id: NodeId,
        cluster_idx: usize,
        rect: Rect,
    ) {
        let same_line = !clusters_on_line.insert((text_node_id, cluster_idx));
        if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
            let rects = &mut tc.rects[cluster_idx];
            if let Some(prev) = rects.last_mut().filter(|_| same_line) {
                *prev = union_rect(*prev, rect);
            } else {
                rects.push(rect);
            }
        }
    }

    /// 排布一行（不含注音列）：UAX #9 视觉重排、逐段整形、对齐与两端对齐、原子盒与 `<br>`、
    /// 行尾连字符；每个字素簇的矩形取其所属行内盒主字体的 ascent / descent（Blink 文本片段高度）。
    #[allow(clippy::too_many_arguments)]
    fn place_single_line(
        &mut self,
        line_items: &[InlineItem],
        next_item: Option<&InlineItem>,
        container_id: NodeId,
        container_style: &ComputedStyle,
        origin_x: f64,
        geom: LineGeom,
        max_width: f64,
        is_last_line: bool,
        hyphen_owner: Option<NodeId>,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, f64) {
        // 本行已写入矩形的字素簇（见 [`Self::push_cluster_rect`]）。
        let mut clusters_on_line: BTreeSet<(NodeId, usize)> = BTreeSet::new();
        // 1. 拼出单行逻辑字符串，并建立字符字节偏移 → line_items 下标映射。
        let mut line_str = String::new();
        let mut item_byte_ranges: Vec<(usize, usize)> = Vec::with_capacity(line_items.len());
        for it in line_items {
            let s = line_str.len();
            line_str.push_str(&it.shaped_text);
            let e = line_str.len();
            item_byte_ranges.push((s, e));
        }

        // 2. UAX #9 双向视觉重排（只有零长度项，如单独的 `<br>`，时按基础方向成一段）。
        let mut bidi_runs = bidi_visual_runs(&line_str, container_style.direction);
        if bidi_runs.is_empty() {
            bidi_runs.push(crate::text::VisualBidiRun {
                byte_start: 0,
                byte_end: 0,
                rtl: container_style.direction == Direction::Rtl,
            });
        }
        let line_str_len = line_str.len();

        // 3. 按视觉段 × 样式/字体分段并整形，得到每个可见项的前进宽度与字形。
        enum PieceKind {
            Text {
                font_family: String,
                font_size: f64,
                font_weight: u16,
                color: [u8; 4],
                text_underline: bool,
                text_line_through: bool,
                glyphs: Vec<PositionedGlyph>,
            },
            Atomic(NodeId),
            Break(NodeId, NodeId),
        }
        struct PlacedVisualPiece {
            kind: PieceKind,
            /// 本段内按视觉从左到右排列的 `(line_item_idx, advance_width)`。
            cluster_advances: Vec<(usize, f64)>,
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
                    // 零长度项（`<br>` 等）归入其逻辑位置所在的段；位于行尾时归入以行尾结束的段。
                    bs >= bidi_run.byte_start
                        && (bs < bidi_run.byte_end
                            || (bs == line_str_len && bidi_run.byte_end == line_str_len))
                };
                if in_range {
                    run_indices.push(idx);
                }
            }
            if run_indices.is_empty() {
                continue;
            }

            // 文本项按样式/字体分段；原子盒与 `<br>` 各自成段（逻辑顺序）。
            let mut run_pieces: Vec<PlacedVisualPiece> = Vec::new();
            let mut text_group: Vec<usize> = Vec::new();
            let flush_text =
                |ctx: &mut Self, group: &mut Vec<usize>, out: &mut Vec<PlacedVisualPiece>| {
                    if group.is_empty() {
                        return;
                    }
                    let subruns = ctx.split_indexed_style_font_runs(line_items, group, false);
                    group.clear();
                    for sub in subruns {
                        let style = ctx.style(sub.owner_elem).clone();
                        let Some(font) = ctx.fonts.get(&sub.font_family) else {
                            continue;
                        };
                        let lang = ctx.dom.effective_lang(sub.owner_elem);
                        let first_li = sub.item_indices[0];
                        let last_li = *sub.item_indices.last().expect("非空");
                        let shaped = crate::text::shape_with_script(
                            sub.script,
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
                        // 跨行内元素合并整形后，再按相邻的 `owner_elem` 拆回独立片段，
                        // 既保留跨元素字距调整/连写，也维持各自颜色、装饰线与布局边界量化。
                        let n = sub.item_indices.len();
                        let mut c_start = 0;
                        while c_start < n {
                            let chunk_owner = line_items[sub.item_indices[c_start]].owner_elem;
                            let mut c_end = c_start + 1;
                            while c_end < n
                                && line_items[sub.item_indices[c_end]].owner_elem == chunk_owner
                            {
                                c_end += 1;
                            }
                            let chunk_style = ctx.style(chunk_owner);
                            let mut cluster_advances: Vec<(usize, f64)> = (c_start..c_end)
                                .map(|k| (sub.item_indices[k], item_advs[k]))
                                .collect();
                            if bidi_run.rtl {
                                cluster_advances.reverse();
                            }
                            let is_whole = c_start == 0 && c_end == n;
                            let glyphs: Vec<PositionedGlyph> = shaped
                                .glyphs
                                .iter()
                                .filter(|g| {
                                    is_whole
                                        || find_sub_item_for_byte(&sub.local_ranges, g.cluster_byte)
                                            .is_some_and(|p| p >= c_start && p < c_end)
                                })
                                .map(|g| PositionedGlyph {
                                    glyph_id: g.glyph_id,
                                    x: g.x_offset,
                                    y: g.y_offset,
                                    x_advance: g.x_advance,
                                    y_advance: g.y_advance,
                                })
                                .collect();
                            let total_advance = if is_whole {
                                shaped.total_advance
                            } else {
                                item_advs[c_start..c_end].iter().sum()
                            };
                            out.push(PlacedVisualPiece {
                                kind: PieceKind::Text {
                                    font_family: shaped.font_family.clone(),
                                    font_size: chunk_style.font_size,
                                    font_weight: chunk_style.font_weight,
                                    color: chunk_style.color,
                                    text_underline: chunk_style.text_underline,
                                    text_line_through: chunk_style.text_line_through,
                                    glyphs,
                                },
                                cluster_advances,
                                total_advance,
                            });
                            c_start = c_end;
                        }
                    }
                };
            for &li in &run_indices {
                match line_items[li].payload {
                    InlinePayload::Atomic { elem_id } => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        let w = self
                            .atomic_boxes
                            .get(&elem_id)
                            .map_or(0.0, |a| a.margin_width);
                        run_pieces.push(PlacedVisualPiece {
                            kind: PieceKind::Atomic(elem_id),
                            cluster_advances: Vec::new(),
                            total_advance: w,
                        });
                    }
                    InlinePayload::ForcedBreak { elem_id } => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        run_pieces.push(PlacedVisualPiece {
                            kind: PieceKind::Break(elem_id, line_items[li].owner_elem),
                            cluster_advances: Vec::new(),
                            total_advance: 0.0,
                        });
                    }
                    _ => text_group.push(li),
                }
            }
            flush_text(self, &mut text_group, &mut run_pieces);
            if bidi_run.rtl {
                run_pieces.reverse();
            }
            // 同一行内盒中的字体切换只拆分整形，不产生新的布局边界。
            // 按视觉顺序在最后一个字体片段补齐尾差，使行宽和排版游标使用同一个值。
            let owner = |piece: &PlacedVisualPiece| {
                piece
                    .cluster_advances
                    .first()
                    .map(|&(i, _)| line_items[i].owner_elem)
            };
            for group in run_pieces.chunk_by_mut(|a, b| owner(a) == owner(b)) {
                if let Some((last, prefix)) = group.split_last_mut() {
                    if matches!(last.kind, PieceKind::Text { .. }) {
                        let before: f64 = prefix.iter().map(|p| p.total_advance).sum();
                        last.total_advance = ceil_layout_unit(before + last.total_advance) - before;
                    }
                }
            }
            for p in run_pieces {
                for &(li, _) in &p.cluster_advances {
                    if line_items[li].is_space() {
                        space_count += 1;
                    }
                }
                line_width += p.total_advance;
                pieces.push(p);
            }
        }

        let hyphen = hyphen_owner.map(|o| (o, ceil_layout_unit(self.hyphen_advance(o))));
        if let Some((_, w)) = hyphen {
            line_width += w;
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
        let baseline_y = snap_layout_unit(geom.baseline);
        let mut cursor_x = start_x;

        for piece in pieces {
            let piece_start_x = cursor_x;
            match piece.kind {
                PieceKind::Atomic(elem_id) => {
                    let a = self.atomic_boxes.get(&elem_id).copied();
                    if let Some(a) = a {
                        // 原子盒在 (0, 0) 处按外边距盒排过一次，这里整体平移到行内位置。
                        self.shift_subtree_x(elem_id, piece_start_x);
                        self.shift_subtree_y(elem_id, geom.baseline - a.baseline);
                        let owner = self.dom.node(elem_id).parent.unwrap_or(container_id);
                        self.record_inline_ancestors(
                            inline_elem_bounds,
                            owner,
                            container_id,
                            piece_start_x,
                            piece_start_x + a.margin_width,
                            geom.baseline,
                        );
                    }
                    cursor_x = piece_start_x + piece.total_advance;
                    continue;
                }
                PieceKind::Break(br_id, owner) => {
                    let m = self.resolve_font_metrics(self.style(owner));
                    self.box_rects.insert(
                        br_id,
                        Rect {
                            x: snap_layout_unit(piece_start_x),
                            y: snap_layout_unit(geom.baseline - m.ascent),
                            width: 0.0,
                            height: snap_layout_unit(m.ascent + m.descent),
                        },
                    );
                    continue;
                }
                PieceKind::Text { .. } => {}
            }
            let PieceKind::Text {
                font_family,
                font_size,
                font_weight,
                color,
                text_underline,
                text_line_through,
                glyphs,
            } = piece.kind
            else {
                continue;
            };

            let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(glyphs.len());
            let mut gx = piece_start_x;
            for mut g in glyphs {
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
                let m = self.resolve_font_metrics(self.style(it.owner_elem));
                let text_top_y = snap_layout_unit(geom.baseline - m.ascent);
                let text_h = snap_layout_unit(m.ascent + m.descent);
                if is_soft_hyphen {
                    let rect = Rect {
                        x: floor_layout_unit(local_x),
                        y: text_top_y,
                        width: 0.0,
                        height: text_h,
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
                    height: text_h,
                };
                self.push_cluster_rect(&mut clusters_on_line, text_node_id, cluster_idx, rect);
                self.cluster_caret_end
                    .insert((text_node_id, cluster_idx), local_x + width);
                self.record_inline_ancestors(
                    inline_elem_bounds,
                    it.owner_elem,
                    container_id,
                    x0,
                    x1,
                    geom.baseline,
                );
                local_x += width;
            }
            cursor_x =
                piece_start_x + piece.total_advance + extra_space_per_gap * (piece_spaces as f64);

            if !abs_glyphs.is_empty() {
                self.display_items.push(DisplayItem::GlyphRun {
                    font_family,
                    font_size,
                    font_weight,
                    color,
                    baseline_y,
                    glyphs: abs_glyphs,
                });
            }
            let piece_w = cursor_x - piece_start_x;
            let fm_top = baseline_y - self.resolve_font_metrics(container_style).ascent;
            if text_underline && piece_w > 0.0 {
                self.display_items.push(DisplayItem::TextDecoration {
                    x: snap_layout_unit(piece_start_x),
                    y: snap_layout_unit(baseline_y + 2.0),
                    width: snap_layout_unit(piece_w),
                    thickness: 1.0,
                    color,
                });
            }
            if text_line_through && piece_w > 0.0 {
                let m = self.resolve_font_metrics(container_style);
                self.display_items.push(DisplayItem::TextDecoration {
                    x: snap_layout_unit(piece_start_x),
                    y: snap_layout_unit(fm_top + (m.ascent + m.descent) * 0.5),
                    width: snap_layout_unit(piece_w),
                    thickness: 1.0,
                    color,
                });
            }
        }

        // 6. 行尾连字符：Blink 把它作为生成的文本片段放在断点处；
        //    断点前后两个字素簇的 `Range.getClientRects()` 都会包含它。
        if let Some((owner, w)) = hyphen {
            let m = self.resolve_font_metrics(self.style(owner));
            let rect = Rect {
                x: snap_layout_unit(cursor_x),
                y: snap_layout_unit(geom.baseline - m.ascent),
                width: snap_layout_unit(self.hyphen_advance(owner)),
                height: snap_layout_unit(m.ascent + m.descent),
            };
            let targets = [line_items.last(), next_item];
            for it in targets.into_iter().flatten() {
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = it.payload
                {
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                }
            }
            self.record_inline_ancestors(
                inline_elem_bounds,
                owner,
                container_id,
                cursor_x,
                cursor_x + w,
                geom.baseline,
            );
            cursor_x += w;
        }
        (start_x, cursor_x)
    }

    /// 行内元素 `getBoundingClientRect`：从 `owner` 到容器（不含）的每个行内盒，
    /// 水平取所含内容的范围，竖直取该盒自身主字体的 ascent / descent。
    fn record_inline_ancestors(
        &self,
        bounds: &mut BTreeMap<NodeId, Rect>,
        owner: NodeId,
        container_id: NodeId,
        x0: f64,
        x1: f64,
        baseline: f64,
    ) {
        let mut cur = Some(owner);
        while let Some(e) = cur {
            if e == container_id {
                break;
            }
            let m = self.resolve_font_metrics(self.style(e));
            let rect = Rect {
                x: snap_layout_unit(x0),
                y: snap_layout_unit(baseline - m.ascent),
                width: snap_layout_unit((x1 - x0).max(0.0)),
                height: snap_layout_unit(m.ascent + m.descent),
            };
            record_inline_bound(bounds, e, rect);
            cur = self.dom.node(e).parent;
        }
    }

    /// 对齐 Blink 的 ComputeEmHeight。先把上下度量归一为 1em，再分别向上取整，
    /// 且不超过主字体行框的上下沿。不能直接用已截断为整像素的 typo 度量。
    fn ruby_em_extent(&self, style: &ComputedStyle) -> VExtent {
        let metrics = self.resolve_font_metrics(style);
        let ratio = self
            .fonts
            .primary_font(&style.font_family)
            .and_then(LoadedFont::typo_ascent_ratio)
            .unwrap_or_else(|| metrics.ascent / (metrics.ascent + metrics.descent).max(1.0));
        let ascent = snap_layout_unit(style.font_size * ratio);
        let descent = snap_layout_unit(style.font_size) - ascent;
        VExtent {
            ascent: ascent.ceil().min(metrics.ascent),
            descent: descent.ceil().min(metrics.descent),
        }
    }

    /// 由实际排字的行内片段决定 em 边界，避免把仅用来包裹小字的外层字号也计入。
    fn ruby_run_extent(&self, items: &[InlineItem], fallback: NodeId) -> VExtent {
        let mut owners = items
            .iter()
            .filter(|it| it.is_plain_text())
            .map(|it| it.owner_elem);
        let mut last = owners.next().unwrap_or(fallback);
        let mut extent = self.ruby_em_extent(self.style(last));
        for owner in owners {
            if owner != last {
                extent.unite(self.ruby_em_extent(self.style(owner)));
                last = owner;
            }
        }
        extent
    }

    /// 基文的 em 下沿紧贴下置注音的 em 上沿。同行多列共用一条注音基线，
    /// 只扩展原有下行距容不下的部分，基文本身的基线不动。
    fn under_ruby_offset(&self, items: &[InlineItem], line: &mut VExtent) -> Option<f64> {
        let mut base_descent = 0.0_f64;
        let mut annotations: Option<VExtent> = None;
        for item in items {
            let InlinePayload::RubyColumn {
                ruby_elem,
                rt_elem: Some(rt),
                base_items,
                rt_items,
                ..
            } = &item.payload
            else {
                continue;
            };
            let base = self.style(*ruby_elem);
            if rt_items.is_empty() || base.ruby_position != RubyPosition::Under {
                continue;
            }
            base_descent = base_descent.max(self.ruby_run_extent(base_items, *ruby_elem).descent);
            let rt_extent = self.ruby_run_extent(rt_items, *rt);
            if let Some(extent) = &mut annotations {
                extent.unite(rt_extent);
            } else {
                annotations = Some(rt_extent);
            }
        }
        let rt = annotations?;
        let offset = base_descent + rt.ascent;
        line.descent = line.descent.max(offset + rt.descent);
        Some(offset)
    }

    /// 排布包含 `<ruby>` 列的水平行（依次处理普通文本片段与 Ruby 列并支持 overhang）。
    #[allow(clippy::too_many_arguments)]
    fn place_single_line_with_ruby(
        &mut self,
        line_items: &[InlineItem],
        container_style: &ComputedStyle,
        origin_x: f64,
        geom: LineGeom,
        max_width: f64,
        font_metrics: FontMetrics,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, f64) {
        let mut clusters_on_line: BTreeSet<(NodeId, usize)> = BTreeSet::new();
        let font_box_height = font_metrics.line_height_normal;
        let line_width = self.measure_line_inline_size(line_items, false);
        let start_x = compute_horizontal_start_x(
            origin_x,
            max_width,
            line_width,
            container_style.text_align,
            container_style.direction,
        );
        let text_top_y = snap_layout_unit(geom.baseline - font_metrics.ascent);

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
                            self.push_cluster_rect(
                                &mut clusters_on_line,
                                text_node_id,
                                cluster_idx,
                                rect,
                            );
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
                        geom,
                        font_metrics,
                        inline_elem_bounds,
                    );
                    cursor_x = snap_layout_unit(cursor_x + m.advance);
                    i += 1;
                }
                InlinePayload::TextCombine { .. }
                | InlinePayload::ForcedBreak { .. }
                | InlinePayload::Atomic { .. } => {
                    i += 1;
                }
            }
        }
        (start_x, cursor_x)
    }

    /// Ruby 列单独排布，不经过普通行内片段的祖先盒收集。基文和注音各用
    /// 自己的基线，遇到 ruby 或 rt 本身就停止，避免把探出计入外层盒。
    fn place_ruby_text(
        &mut self,
        bounds: &mut BTreeMap<NodeId, Rect>,
        item: &InlineItem,
        container: NodeId,
        fragment: Rect,
        baseline: RubyBaseline,
    ) {
        let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } = item.payload
        else {
            return;
        };
        let mut text_rect = fragment;
        let mut current = Some(item.owner_elem);
        while let Some(id) = current {
            if id == container {
                break;
            }
            let metrics = self.resolve_font_metrics(self.style(id));
            let size = metrics.ascent + metrics.descent;
            let rect = match baseline {
                RubyBaseline::Horizontal(y) => Rect {
                    y: snap_layout_unit(y - metrics.ascent),
                    height: size,
                    ..fragment
                },
                RubyBaseline::Vertical(x) => Rect {
                    x: snap_layout_unit(x - size / 2.0),
                    width: size,
                    ..fragment
                },
            };
            if id == item.owner_elem {
                text_rect = rect;
            }
            record_inline_bound(bounds, id, rect);
            current = self.dom.node(id).parent;
        }
        if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
            tc.rects[cluster_idx].push(text_rect);
        }
    }

    fn place_ruby_column_horizontal(
        &mut self,
        item: &InlineItem,
        m: &MeasuredRuby,
        cursor_x: f64,
        geom: LineGeom,
        base_metrics: FontMetrics,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let InlinePayload::RubyColumn {
            ruby_elem,
            base_items,
            rt_elem,
            rt_items,
            rt_trailing_spaces,
            rt_leading_spaces,
            ..
        } = &item.payload
        else {
            return;
        };

        let text_top_y = snap_layout_unit(geom.baseline - base_metrics.ascent);
        let base_h = snap_layout_unit(base_metrics.line_height_normal);
        let col_start_x = cursor_x - m.start_overhang;

        // 放置基文字素簇。
        let mut bx = col_start_x;
        for (bit, &adv) in base_items.iter().zip(m.base_advs.iter()) {
            if bit.is_plain_text() {
                let x0 = floor_layout_unit(bx);
                let x1 = ceil_layout_unit(bx + adv);
                let rect = Rect {
                    x: x0,
                    y: text_top_y,
                    width: snap_layout_unit((x1 - x0).max(0.0)),
                    height: base_h,
                };
                self.place_ruby_text(
                    inline_elem_bounds,
                    bit,
                    *ruby_elem,
                    rect,
                    RubyBaseline::Horizontal(geom.baseline),
                );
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
            let (rt_y, rt_h) = if let Some(baseline) = geom.under_rt_baseline.filter(|_| under) {
                if rt_items.is_empty() {
                    (baseline, 0.0)
                } else {
                    (baseline - rt_metrics.ascent, rt_metrics.line_height_normal)
                }
            } else if !under
                && !rt_items.is_empty()
                && (base_items.iter().any(|it| it.owner_elem != *ruby_elem)
                    || rt_items.iter().any(|it| it.owner_elem != *rt_id))
            {
                let base = self.ruby_run_extent(base_items, *ruby_elem);
                let rt = self.ruby_run_extent(rt_items, *rt_id);
                let baseline = geom.baseline - base.ascent - rt.descent;
                (baseline - rt_metrics.ascent, rt_metrics.line_height_normal)
            } else {
                horizontal_rt_vertical_span(
                    text_top_y,
                    base_metrics,
                    rt_metrics,
                    rt_items.is_empty(),
                    under,
                )
            };
            let rt_y = snap_layout_unit(rt_y);
            let rt_h = snap_layout_unit(rt_h);
            self.emit_ruby_rt_zero_width_spaces(
                rt_leading_spaces,
                floor_layout_unit(col_start_x),
                rt_y,
                rt_h,
            );
            let mut rx = col_start_x;
            for (rit, &adv) in rt_items.iter().zip(m.rt_advs.iter()) {
                if rit.is_plain_text() {
                    let x0 = floor_layout_unit(rx);
                    let x1 = ceil_layout_unit(rx + adv);
                    let rect = Rect {
                        x: x0,
                        y: rt_y,
                        width: snap_layout_unit((x1 - x0).max(0.0)),
                        height: rt_h,
                    };
                    self.place_ruby_text(
                        inline_elem_bounds,
                        rit,
                        *rt_id,
                        rect,
                        RubyBaseline::Horizontal(rt_y + rt_metrics.ascent),
                    );
                    rx += adv;
                }
            }
            self.emit_ruby_rt_zero_width_spaces(
                rt_trailing_spaces,
                floor_layout_unit(rx),
                rt_y,
                rt_h,
            );
            let rt_x0 = snap_layout_unit(col_start_x);
            let rt_x1 = snap_layout_unit(col_start_x + m.col_size);
            record_inline_bound(
                inline_elem_bounds,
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

    /// 为跨行拆分 `<rt>` 处被折叠的空格字素簇写入零宽矩形。
    fn emit_ruby_rt_zero_width_spaces(
        &mut self,
        spaces: &[(NodeId, usize)],
        x: f64,
        y: f64,
        height: f64,
    ) {
        for &(text_node_id, cluster_idx) in spaces {
            if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                tc.rects[cluster_idx].push(Rect {
                    x,
                    y,
                    width: 0.0,
                    height,
                });
            }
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
                InlinePayload::ForcedBreak { .. } | InlinePayload::Atomic { .. } => i += 1,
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
            let style = self.style(sub.owner_elem).clone();
            let Some(font) = self.fonts.get(&sub.font_family) else {
                continue;
            };
            let lang = self.dom.effective_lang(sub.owner_elem);
            let first_li = sub.item_indices[0];
            let last_li = *sub.item_indices.last().expect("非空");
            let shape_vert = sub.upright;
            let shaped = crate::text::shape_with_script(
                sub.script,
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
            let baseline_x = snap_layout_unit(text_x + box_w / 2.0);
            let n = sub.item_indices.len();
            let mut c_start = 0;
            while c_start < n {
                let chunk_owner = col_items[sub.item_indices[c_start]].owner_elem;
                let mut c_end = c_start + 1;
                while c_end < n && col_items[sub.item_indices[c_end]].owner_elem == chunk_owner {
                    c_end += 1;
                }
                // 不同 DOM 元素片段边界按 LayoutUnit 向上对齐，同一元素内保持浮点累计（对齐 Blink NGTextFragment）。
                if prev_owner.is_some_and(|p| p != chunk_owner) {
                    local_y = ceil_layout_unit(local_y);
                }
                prev_owner = Some(chunk_owner);
                local_y = self.place_vertical_owner_chunk(
                    col_items,
                    &sub,
                    &shaped,
                    &advs,
                    c_start..c_end,
                    chunk_owner,
                    shape_vert,
                    text_x,
                    box_w,
                    baseline_x,
                    local_y,
                    inline_elem_bounds,
                );
                c_start = c_end;
            }
        }
        local_y
    }

    #[allow(clippy::too_many_arguments)]
    fn place_vertical_owner_chunk(
        &mut self,
        col_items: &[InlineItem],
        sub: &StyledFontSubrun,
        shaped: &crate::text::ShapedRun,
        advs: &[f64],
        chunk: std::ops::Range<usize>,
        chunk_owner: NodeId,
        shape_vert: bool,
        text_x: f64,
        box_w: f64,
        baseline_x: f64,
        mut local_y: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let chunk_style = self.style(chunk_owner).clone();
        let is_whole = chunk.start == 0 && chunk.end == sub.item_indices.len();
        let mut abs_glyphs: Vec<PositionedGlyph> = Vec::new();
        let mut gy = local_y;
        for g in &shaped.glyphs {
            if !is_whole
                && !find_sub_item_for_byte(&sub.local_ranges, g.cluster_byte)
                    .is_some_and(|p| chunk.contains(&p))
            {
                continue;
            }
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
                font_family: shaped.font_family.clone(),
                font_size: chunk_style.font_size,
                font_weight: chunk_style.font_weight,
                color: chunk_style.color,
                baseline_y: baseline_x,
                glyphs: abs_glyphs,
            });
        }
        for (&li, &adv) in sub.item_indices[chunk.clone()]
            .iter()
            .zip(advs[chunk].iter())
        {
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
        // 没有生效的上、下划线时 Blink 允许两侧各多用 0.05em。
        let decorated = crate::style::has_text_combine_decoration(self.dom, self.styles, *elem_id);
        let limit = if decorated { em } else { em * 1.1 };
        let (comb, scale) = fit_text_combine(
            &combined_text,
            &ranges,
            font,
            em,
            style.font_weight,
            lang.as_deref(),
            limit,
        );

        let inset = (box_w - comb.total_width * scale) / 2.0;
        let baseline_y = snap_layout_unit(y0 + em * 0.85);
        let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(comb.glyphs.len());
        let mut ggx = text_x + inset;
        for g in &comb.glyphs {
            abs_glyphs.push(PositionedGlyph {
                glyph_id: g.glyph_id,
                x: snap_layout_unit(ggx + g.x_offset * scale),
                y: snap_layout_unit(baseline_y - g.y_offset),
                x_advance: g.x_advance * scale,
                y_advance: g.y_advance,
            });
            ggx += g.x_advance * scale;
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
        let mut local_x = 0.0;
        for (ch, w) in children.iter().zip(comb.cluster_widths) {
            let left = floor_layout_unit(local_x);
            local_x += w;
            let width = (ceil_layout_unit(local_x) - left).max(0.0);
            if let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = ch.payload
            {
                // 局部矩形的位置和尺寸分别缩放，避免对压缩后的每个字素再向外扩一格。
                let rect = Rect {
                    x: text_x + floor_layout_unit(inset + left * scale),
                    y: y0,
                    width: floor_layout_unit(width * scale),
                    height: snap_layout_unit(em),
                };
                if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                    tc.rects[cluster_idx].push(rect);
                }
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
            if bit.is_plain_text() {
                let y0 = floor_layout_unit(by);
                let y1 = ceil_layout_unit(by + adv);
                let rect = Rect {
                    x: text_x,
                    y: y0,
                    width: box_w,
                    height: snap_layout_unit((y1 - y0).max(0.0)),
                };
                self.place_ruby_text(
                    inline_elem_bounds,
                    bit,
                    *ruby_elem,
                    rect,
                    RubyBaseline::Vertical(text_x + box_w / 2.0),
                );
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
                if rit.is_plain_text() {
                    let y0 = floor_layout_unit(ry);
                    let y1 = ceil_layout_unit(ry + adv);
                    let rect = Rect {
                        x: rt_x,
                        y: y0,
                        width: rt_w,
                        height: snap_layout_unit((y1 - y0).max(0.0)),
                    };
                    self.place_ruby_text(
                        inline_elem_bounds,
                        rit,
                        *rt_id,
                        rect,
                        RubyBaseline::Vertical(rt_x + rt_w / 2.0),
                    );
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
                let prev_owner = prev
                    .item_indices
                    .last()
                    .map_or(prev.owner_elem, |&pi| line_items[pi].owner_elem);
                prev.font_family == font_family
                    && prev.upright == upright
                    && self.can_merge_shaping_owners(prev_owner, it.owner_elem, vertical)
            });
            // 同一字体的不同文字系统可以使用不同的 GPOS/GSUB 表项。整形器只为
            // 一段选一次 script，不能把后面的泰文按行首的拉丁文整形，反之亦然。
            let script = match it.payload {
                InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } => self.text_clusters[&text_node_id].scripts[cluster_idx],
                _ => None,
            };
            let run_script = out.last().and_then(|sub| sub.script);
            if can_merge && (script.is_none() || run_script.is_none() || script == run_script) {
                let last = out.last_mut().expect("非空");
                last.script = run_script.or(script);
                let start = last.text.len();
                last.text.push_str(&it.shaped_text);
                let end = last.text.len();
                last.item_indices.push(li);
                last.local_ranges.push((start, end));
            } else {
                let end = it.shaped_text.len();
                out.push(StyledFontSubrun {
                    script,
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

    /// 判断两个不同行内所有者元素是否可合入同一 HarfBuzz 整形段（对齐 Blink `InlineNode::ShapeText`）：
    /// 仅当影响整形的字体/间距/语言/方向属性完全一致，且从两个所有者分别上溯至最近公共祖先（LCA）
    /// 路径上的所有行内盒均无行内轴边距、边框或内边距隔断时合并，
    /// 使仅改 `color`、`text-decoration` 等绘制属性的 `<span>` / `<u>` 保留跨边界字距调整与连写。
    fn can_merge_shaping_owners(&self, a: NodeId, b: NodeId, vertical: bool) -> bool {
        if a == b {
            return true;
        }
        if self.crosses_inline_box_spacing(a, b, vertical) {
            return false;
        }
        let sa = self.style(a);
        let sb = self.style(b);
        sa.font_size.to_bits() == sb.font_size.to_bits()
            && sa.font_weight == sb.font_weight
            && sa.direction == sb.direction
            && sa.letter_spacing.to_bits() == sb.letter_spacing.to_bits()
            && sa.word_spacing.to_bits() == sb.word_spacing.to_bits()
            && sa.text_spacing_trim == sb.text_spacing_trim
            && self.dom.effective_lang(a) == self.dom.effective_lang(b)
    }

    /// 检查从 `a` 与 `b` 各自走到最近公共祖先（不含 LCA 本身）的路径上，
    /// 是否经过任意带有行内轴 margin / padding / border 的行内盒（起止两侧均检查）。
    fn crosses_inline_box_spacing(&self, a: NodeId, b: NodeId, vertical: bool) -> bool {
        let mut anc_a = Vec::new();
        let mut cur = Some(a);
        while let Some(id) = cur {
            anc_a.push(id);
            cur = self.dom.node(id).parent;
        }
        let mut cur = Some(b);
        let mut lca = None;
        while let Some(id) = cur {
            if anc_a.contains(&id) {
                lca = Some(id);
                break;
            }
            if has_inline_box_spacing(self.style(id), vertical) {
                return true;
            }
            cur = self.dom.node(id).parent;
        }
        for id in anc_a {
            if Some(id) == lca {
                break;
            }
            if has_inline_box_spacing(self.style(id), vertical) {
                return true;
            }
        }
        false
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

#[derive(Debug, Clone, Copy, Default)]
struct LineAnnotationSpace {
    overflow_over: f64,
    overflow_under: f64,
    space_over: f64,
    space_under: f64,
}

fn finalize_annotation_space(
    line_size: f64,
    mut content_over: f64,
    mut content_under: f64,
    has_over: bool,
    has_under: bool,
) -> LineAnnotationSpace {
    if content_over < 0.0 && !has_over {
        content_over = 0.0;
    }
    if content_under > line_size && !has_under {
        content_under = line_size;
    }
    LineAnnotationSpace {
        overflow_over: (-content_over).max(0.0),
        overflow_under: (content_under - line_size).max(0.0),
        space_over: content_over.max(0.0),
        space_under: (line_size - content_under).max(0.0),
    }
}

fn annotation_line_gap(
    prev_overflow_under: f64,
    prev_space_under: f64,
    cur_overflow_over: f64,
    cur_space_over: f64,
) -> f64 {
    let from_prev = if prev_overflow_under > 0.0 {
        (prev_overflow_under - cur_space_over).max(0.0)
    } else {
        0.0
    };
    let from_cur = if cur_overflow_over > 0.0 {
        (cur_overflow_over - prev_space_under).max(0.0)
    } else {
        0.0
    };
    from_prev + from_cur
}

struct StyledFontSubrun {
    script: Option<icu_properties::Script>,
    owner_elem: NodeId,
    font_family: String,
    upright: bool,
    text: String,
    item_indices: Vec<usize>,
    local_ranges: Vec<(usize, usize)>,
}

#[derive(Clone, Copy)]
enum RubyBaseline {
    Horizontal(f64),
    Vertical(f64),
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

/// 弹性项目的来源。
#[derive(Debug, Clone)]
enum FlexItemKind {
    Element(NodeId),
    /// 连续文本合成的匿名弹性项目。
    Anonymous(Vec<NodeId>),
}

/// 弹性项目在 §9.7 解析过程中的状态（尺寸均为内容区主尺寸）。
#[derive(Debug, Clone)]
struct FlexItem {
    kind: FlexItemKind,
    /// 主轴方向外边距 + 边框 + 内边距之和。
    main_mbp: f64,
    base: f64,
    hypothetical: f64,
    min_main: f64,
    max_main: f64,
    grow: f64,
    shrink: f64,
    target: f64,
    frozen: bool,
    violation: f64,
    /// 排版后的 border-box 交叉尺寸（行方向）或高度（列方向）。
    border_cross: f64,
    /// 列方向时的内容区宽度。
    cross_content: f64,
}

impl FlexItem {
    fn new(kind: FlexItemKind) -> Self {
        Self {
            kind,
            main_mbp: 0.0,
            base: 0.0,
            hypothetical: 0.0,
            min_main: 0.0,
            max_main: f64::INFINITY,
            grow: 0.0,
            shrink: 1.0,
            target: 0.0,
            frozen: false,
            violation: 0.0,
            border_cross: 0.0,
            cross_content: 0.0,
        }
    }

    fn nodes(&self) -> Vec<NodeId> {
        match &self.kind {
            FlexItemKind::Element(c) => vec![*c],
            FlexItemKind::Anonymous(n) => n.clone(),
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
        // 对齐 Blink `LayoutUnit` 居中整除：半余量向零截断到 1/64 px。
        TextAlign::Center => origin_x + (((max_width - aligned_width) * 0.5) * 64.0).trunc() / 64.0,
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

fn has_inline_box_spacing(s: &ComputedStyle, vertical: bool) -> bool {
    if s.display != Display::Inline {
        return false;
    }
    let (i0, i1) = if vertical { (0, 2) } else { (1, 3) };
    s.margin[i0] != 0.0
        || s.margin[i1] != 0.0
        || s.padding[i0] != 0.0
        || s.padding[i1] != 0.0
        || s.border_width[i0] != 0.0
        || s.border_width[i1] != 0.0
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

/// 断行时判断「能否放下」所用的行尾：在 [`trim_trailing_spaces`] 的基础上，再让行尾的
/// U+3000 悬挂（CSS Text 3 §4.1.3 第 4 步：行尾的其他空格分隔符悬挂；Blink
/// `IsOtherSpaceSeparator` 只认 U+3000）。悬挂的 U+3000 仍留在行内正常排布，只是不计入
/// 行宽判断；其后若还有可折叠空白，一并跳过。
fn hang_trailing_white_space(items: &[InlineItem], buf: &str, start: usize, end: usize) -> usize {
    let mut end = trim_trailing_spaces(items, start, end);
    while end > start
        && buf.get(items[end - 1].buf_start..items[end - 1].buf_end) == Some("\u{3000}")
    {
        end = trim_trailing_spaces(items, start, end - 1);
    }
    end
}

fn order_vertical_sides<T>(is_lr: bool, right: T, left: T) -> (T, T) {
    if is_lr {
        (left, right)
    } else {
        (right, left)
    }
}

fn resolve_vertical_end_margin(
    has_flow_child: bool,
    has_end_barrier: bool,
    cursor_b: f64,
    prev_end: f64,
    self_end: f64,
) -> (f64, f64) {
    if !has_flow_child {
        (0.0, self_end)
    } else if has_end_barrier {
        (cursor_b + prev_end, self_end)
    } else {
        (cursor_b, collapse_margins(self_end, prev_end))
    }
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
