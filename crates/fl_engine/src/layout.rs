//! 块格式化上下文、行内格式化上下文、显示列表生成与 `fl-tree/2` 转储导出。
//!
//! 实现特性：
//! - 块级布局：CSS 2.1 垂直外边距折叠（相邻兄弟、父子首尾外边距折叠、根元素 BFC 隔离）、
//!   `width` / `height`（`px` / `em` / `rem` / `%` / `auto`）、`padding`、`border`、
//!   RTL 块级元素右对齐（与 Chromium `dir="rtl"` 一致）；
//! - 行内布局：CSS Text 3 空白折叠、跨行内元素（`<span>` / `<u>` / `<s>` 等）连续断行、
//!   ICU4X 词典断行、UAX #9 双向视觉重排、按字素簇字体回退栈 + `rustybuzz` HarfBuzz 整形、
//!   `text-align: start / end / left / right / center / justify`、`letter-spacing`、`word-spacing`；
//! - 输出：同时产出平台无关 [`DisplayList`] 与符合公共契约的 L1 转储（`fl-tree/2`）。

#[path = "decoration_geometry.rs"]
pub(crate) mod decoration_geometry;
#[path = "decoration_paint.rs"]
pub(crate) mod decoration_paint;
#[path = "decoration_scope.rs"]
pub(crate) mod decoration_scope;
#[path = "replaced_paint.rs"]
mod replaced_paint;
#[path = "text_stroke.rs"]
mod text_stroke;
#[path = "vertical_decoration.rs"]
mod vertical_decoration;

use std::collections::{BTreeMap, BTreeSet};

#[path = "aspect_ratio.rs"]
mod aspect_ratio;
use aspect_ratio::InlineSpace;
#[path = "cjk_spacing_layout.rs"]
mod cjk_spacing_layout;
#[path = "column_layout.rs"]
mod column_layout;
#[path = "inline_clone.rs"]
mod inline_clone;
#[path = "page_margin_layout.rs"]
mod page_margin_layout;
#[path = "page_reflow.rs"]
mod page_reflow;
#[path = "transform_layout.rs"]
mod transform_layout;
use page_reflow::line_start_offset;
#[path = "transform_paint.rs"]
mod transform_paint;
use line_height_quirk::StrutSource;
use transform_paint::BoxScale;

#[path = "fieldset_layout.rs"]
mod fieldset_layout;
#[path = "form_layout.rs"]
mod form_layout;
#[path = "overflow_layout.rs"]
mod overflow_layout;
#[path = "vertical_line_box.rs"]
mod vertical_line_box;
use vertical_line_box::vertical_pass_sides;
#[path = "position_layout.rs"]
mod position_layout;
#[path = "stacking.rs"]
mod stacking;

#[path = "client_rects.rs"]
mod client_rects;
pub use overflow_layout::ScrollbarTheme;
#[path = "scroll_offset.rs"]
pub(crate) mod scroll_offset;

use crate::export;
pub use crate::export::{LayoutOutput, ScriptGeometry};
use crate::fragments::{FragmentTree, Rect, TextNodeClusters};

use crate::case_map::transform_text_node;
use crate::display_list::{DisplayItem, DisplayList, PositionedGlyph};
use crate::dom::{DomTree, NodeId, NodeKind};
use crate::fonts::{FontMetrics, FontRegistry, LoadedFont};
use crate::frame::{Clip, Command, PaintRuns, Scene, IDENTITY};
use crate::hyphenation::HyphenationRegistry;
use crate::ruby::{
    horizontal_rt_vertical_span, ruby_expansion_gap, shape_combined_glyphs,
    vertical_rl_rt_horizontal_span,
};
#[path = "annotation_overflow.rs"]
mod annotation_overflow;
#[path = "emphasis.rs"]
mod emphasis;
#[path = "flex_layout.rs"]
mod flex_layout;
#[path = "floats.rs"]
mod floats;
#[path = "grid.rs"]
mod grid;
#[path = "initial_letter.rs"]
mod initial_letter;
#[path = "inline_lines.rs"]
mod inline_lines;
#[path = "line_height_quirk.rs"]
mod line_height_quirk;
#[path = "marker.rs"]
mod marker;
#[path = "quirky_sizing.rs"]
mod quirky_sizing;
#[path = "ruby_overhang.rs"]
mod ruby_overhang;
#[path = "shapes.rs"]
mod shapes;
#[path = "sticky_images.rs"]
mod sticky_images;
#[path = "tab_stops.rs"]
mod tab_stops;
#[path = "table_algo.rs"]
mod table_algo;
#[path = "table_anon.rs"]
mod table_anon;
#[path = "table_borders.rs"]
mod table_borders;
#[path = "table_collapse.rs"]
mod table_collapse;
#[path = "table_columns.rs"]
mod table_columns;
#[path = "table_grid.rs"]
mod table_grid;
#[path = "table_layout.rs"]
mod table_layout;
#[path = "table_paint.rs"]
mod table_paint;
#[path = "table_rows.rs"]
mod table_rows;
#[path = "table_vertical.rs"]
mod table_vertical;
#[path = "text_wrap.rs"]
mod text_wrap;
#[path = "vertical_baseline.rs"]
mod vertical_baseline;
#[path = "vertical_floats.rs"]
mod vertical_floats;
#[path = "visibility_paint.rs"]
mod visibility_paint;
use crate::style::FloatSide;
use crate::style::{
    AlignItems, BoxSizing, ComputedStyle, Direction, Display, FlexDirection, Hyphens,
    JustifyContent, LengthOrAuto, LineHeight, ListStylePosition, ListStyleType, MaxSize, MinSize,
    OverflowWrap, RubyPosition, TextAlign, TextCombineUpright, TextTransform, TransformOp,
    WhiteSpace, WritingMode,
};
use crate::text::cjk_spacing::{should_trim_adjacent, should_trim_end};
use crate::text::{
    bidi_visual_runs, capitalize_boundaries, capitalize_cluster, ceil_layout_unit,
    floor_layout_unit, is_vertical_upright, line_break_opportunities_with_white_space,
    pick_font_for_cluster, segment_graphemes, shape_run, snap_layout_unit, ShapeOptions,
};
use text_wrap::BreakProbe;

/// 不参与正文排版的标签集合（`noscript` 另看文档是否启用脚本，见 `init_text_clusters`）。
fn is_skip_text_tag(tag: &str) -> bool {
    matches!(tag, "head" | "script" | "style" | "title" | "template")
}

/// 视口与矩阵参数。
#[derive(Debug, Clone)]
pub struct LayoutConfig {
    pub case_id: String,
    pub variant: String,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub device_pixel_ratio: f64,
    /// 滚动条主题。参考端为经典主题加 `--hide-scrollbars`（默认值）。
    pub scrollbar_theme: ScrollbarTheme,
    /// 文档模式（HTML DOCTYPE 判定），决定表格、行高等 quirk 是否生效。
    pub mode: crate::document_mode::DocumentMode,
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
    /// 单个 `<ruby>` 内部的一对（基文 + 可选 `<rt>`）。先作为整体参与断行，放不下时可在基文与注音
    /// 内同步拆成前后两列（见 `break_ruby_lines`）。
    RubyColumn {
        ruby_elem: NodeId,
        is_first_in_ruby: bool,
        is_last_in_ruby: bool,
        base_items: Vec<InlineItem>,
        rt_elem: Option<NodeId>,
        rt_items: Vec<InlineItem>,
        /// 该列是在 ruby 柱内断开后的前半列：Blink 在柱内断行后结束当前行（`LineBreakState::kDone`）。
        ends_line: bool,
    },
    /// 竖排纵中横（`text-combine-upright: all`）原子单元：同一父元素下相邻文本节点的一段
    /// （Blink 为每个这样的 `LayoutText` 段包一个 `LayoutTextCombine`）。
    TextCombine {
        /// 文本段的父元素（取字号与装饰）。
        elem_id: NodeId,
        /// 声明纵中横的最外层元素；`elem_id` 到它之间的行内盒都包含这个组合盒。
        root: NodeId,
        children: Vec<InlineItem>,
    },
    /// `<br>` 强制断行。
    ForcedBreak {
        elem_id: NodeId,
        cluster: Option<usize>,
    },
    /// 原子行内盒（`display: inline-block` / `inline-flex` / `<svg>`）。
    Atomic { elem_id: NodeId },
    /// 行内列表标记（`display: list-item` + `list-style-position: inside` 的 disclosure marker）。
    ListMarker { width: f64 },
}

/// 逻辑行内格式化流里的单个可见项（字素簇、Ruby 列或纵中横单元）。
#[derive(Debug, Clone)]
struct InlineItem {
    /// 附着在首尾可见项上的水平盒边。断成多行后只在元素的真正首尾占宽。
    edges: Vec<InlineEdge>,
    /// 所属直接父元素（用于行内元素 `getBoundingClientRect` 合并与样式读取）。
    owner_elem: NodeId,
    /// 经过空白折叠与 `text-transform` 处理后用于断行与整形的文本。
    shaped_text: String,
    /// 该项在逻辑行缓冲区里的字节起止位置（用于断行与 bidi）。
    buf_start: usize,
    buf_end: usize,
    payload: InlinePayload,
}

/// 收集行内项（含 ruby 基文 / 注音与纵中横内部）引用的文本节点。
fn collect_item_text_nodes(items: &[InlineItem], out: &mut BTreeSet<NodeId>) {
    for it in items {
        match &it.payload {
            InlinePayload::Text { text_node_id, .. } => {
                out.insert(*text_node_id);
            }
            InlinePayload::RubyColumn {
                base_items,
                rt_items,
                ..
            } => {
                collect_item_text_nodes(base_items, out);
                collect_item_text_nodes(rt_items, out);
            }
            InlinePayload::TextCombine { children, .. } => collect_item_text_nodes(children, out),
            _ => {}
        }
    }
}

/// 断点选定后，同一行内属于相同 DOM 字素簇的片段必须先合并再整形、分配字宽。
/// 跨行片段则保留相同的簇下标，分别追加 rect。
fn rejoin_cluster_fragments(items: &[InlineItem]) -> std::borrow::Cow<'_, [InlineItem]> {
    fn same_cluster(a: &InlineItem, b: &InlineItem) -> bool {
        matches!((&a.payload,&b.payload),
            (InlinePayload::Text{text_node_id:x,cluster_idx:i,..},InlinePayload::Text{text_node_id:y,cluster_idx:j,..})
             if x==y && i==j)
    }
    if !items.windows(2).any(|w| same_cluster(&w[0], &w[1])) {
        return std::borrow::Cow::Borrowed(items);
    }
    let mut out: Vec<InlineItem> = Vec::with_capacity(items.len());
    for item in items {
        if let Some(prev) = out.last_mut().filter(|prev| same_cluster(prev, item)) {
            prev.shaped_text.push_str(&item.shaped_text);
            prev.buf_end = item.buf_end;
            prev.edges.extend_from_slice(&item.edges);
        } else {
            out.push(item.clone());
        }
    }
    std::borrow::Cow::Owned(out)
}

#[derive(Debug, Clone, Copy)]
struct InlineEdge {
    elem: NodeId,
    side: usize,
    advance: f64,
}

impl InlineItem {
    fn edge_width(&self, side: usize) -> f64 {
        self.edges
            .iter()
            .filter(|e| e.side == side)
            .map(|e| e.advance)
            .sum()
    }

    // 匿名块、行内兄弟和弹性项目会分别平移，字形必须跟随实际文本节点。
    fn paint_owner(&self) -> NodeId {
        match self.payload {
            InlinePayload::Text { text_node_id, .. } => text_node_id,
            _ => self.owner_elem,
        }
    }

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

    /// 是否为在 ruby 柱内断开后的前半列（其后必须断行）。
    #[inline]
    fn ends_line_in_ruby(&self) -> bool {
        matches!(
            self.payload,
            InlinePayload::RubyColumn {
                ends_line: true,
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
    ink: decoration_paint::InkSource,
    dom: &'a DomTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    fonts: &'a FontRegistry,
    hyphenation: &'a HyphenationRegistry,
    viewport_width: f64,
    viewport_height: f64,
    /// 设备像素比。Blink 以 zoom-for-DSF 排版，少数按设备像素取整的量（如日期 / 时间编辑区宽度）需要它。
    dpr: f64,
    /// 正在为行内块求基线（Blink `BaselineAlgorithmType::kInlineBlock`）：行内块的块流后代沿用，
    /// 弹性 / 网格 / 表格容器为其内部恢复默认。
    inline_block_baseline: bool,
    /// 当前最近的 `container-type: inline-size` 容器内联宽度（供 `cqw` 单位解析）。
    container_inline_width: f64,
    box_rects: BTreeMap<NodeId, Rect>,
    /// 变换子树独立保留绘制盒。L1 使用未对齐像素的布局矩形。
    paint_boxes: BTreeMap<NodeId, Rect>,
    // 标记相对内容盒行进起点的偏移与首行基线。外边距折叠或 flex 平移后仍相对同一盒。
    marker_edges: BTreeMap<NodeId, (f64, f64)>,
    vector_images: BTreeMap<NodeId, String>,
    /// 已排版、绘制好的子框架文档（键为 `<iframe>` 元素）。
    subframes: BTreeMap<NodeId, crate::subframe::Subframe>,
    /// `img` 按 srcset / picture 选中的来源与 `video` 的 poster（按矩阵 DPR 选图）。
    image_sources: BTreeMap<NodeId, crate::images::srcset::Selected>,
    rotated: BTreeMap<NodeId, crate::rotated_surface::Surface>,
    /// 一般变换（旋转、斜切、矩阵、3D、透视）元素的矩阵与绘制分组。
    general: BTreeMap<NodeId, transform_layout::General>,
    split_inlines: BTreeSet<NodeId>,
    /// `inline-block` 原子盒的外边距盒尺寸（行内排版前测得）。
    atomic_boxes: BTreeMap<NodeId, AtomicBox>,
    /// 由父级（flex / inline-block 收缩适应）指定的内容区宽度。
    width_override: BTreeMap<NodeId, f64>,
    /// 由父级（flex 交叉轴拉伸 / 主轴尺寸）指定的内容区高度。
    height_override: BTreeMap<NodeId, f64>,
    /// 块盒最近一次排版的内在块尺寸（内容区，不受 `height` / min / max 影响；Blink
    /// `LayoutResult::IntrinsicBlockSize` 去掉边框内边距）。列方向 `flex-basis: content` 用它。
    intrinsic_content_heights: BTreeMap<NodeId, f64>,
    /// 父网格交给 subgrid 子网格的轨道与回传的行贡献（见 `grid::Subgrid`）。
    grid_subgrid: BTreeMap<NodeId, grid::Subgrid>,
    /// 网格项目的包含块（网格区域）物理高度，供项目自身与后代解析百分比高度（见 grid.rs）。
    grid_area_heights: BTreeMap<NodeId, f64>,
    /// 以网格容器为包含块的脱流子元素的网格区域（见 grid_oof.rs）。
    grid_oof_areas: BTreeMap<NodeId, grid::GridOofArea>,
    /// 行内轴 min / max 尺寸使用固有尺寸关键字的元素，其内容区 `(min-content, max-content)`
    /// 行内尺寸（横排为宽度，竖排为高度）。排版前由 [`Self::prepare_size_keywords`] 求得。
    size_intrinsic: BTreeMap<NodeId, (f64, f64)>,
    /// 当前水平行内格式化上下文收集时记下的折叠空白与空行内元素（见 [`CollapsedMark`]）。
    collapse_log: Option<Vec<CollapsedMark>>,
    /// 行内格式化上下文里原为行内级的脱流盒的静态位置（Blink `PlaceOutOfFlowObjects`）：
    /// 以行内某个项为锚点保存，之后的各种平移都作用在锚点上，由定位阶段读取。
    oof_static: BTreeMap<NodeId, OofStatic>,
    /// 正在收集横排 ruby 基文（`<rb>` 等）的嵌套层数。基文里的流内块（block-in-inline）按 Blink
    /// 的行为像原子行内盒一样参与基文行（下外边距边落在基线上、按宽度参与列宽与对齐）。
    ruby_base_depth: usize,
    /// 水平行内字素簇未取整的行内末端（逻辑方向），供折叠空白定位光标。
    cluster_caret_end: BTreeMap<(NodeId, usize), f64>,
    /// 竖排字素簇的逻辑起始光标位置（排版时的 y）：RTL 段的字素簇起始在行右（下边），
    /// 供换列处折叠空白的零高度矩形取下一列首字素簇的光标。
    vertical_caret_start: BTreeMap<(NodeId, usize), f64>,
    /// 横排块格式化上下文中，前一个流内兄弟块留给当前块首行的注解空白：该兄弟末行
    /// 下侧的富余、其后的块轴结束内边距与二者之间的折叠外边距。只供当前块自身的
    /// 行内内容借用，不向其首个子块下传（祖先外边距由 `line_annotations` 另行计入）。
    horizontal_annotation_space: f64,
    /// 横排中最近排完的流内内容在块轴结束侧留下的注解空白，由下一个兄弟换算成
    /// [`Self::horizontal_annotation_space`]。独立格式化上下文、边框或没有行盒的内容会清零。
    horizontal_annotation_end: f64,
    /// 竖排中与 [`Self::horizontal_annotation_space`] 对应的块轴起始侧注解空白。
    vertical_annotation_space: f64,
    /// 竖排中与 [`Self::horizontal_annotation_end`] 对应的块轴结束侧注解空白。
    vertical_annotation_end: f64,
    /// 正在排布的竖排列以 alphabetic 为主基线时（`text-orientation: sideways` 或 `sideways-*`），
    /// 该列 strut 基线的物理 x；侧转文字共用它。central 主基线时为 `None`，各段按自身字体居中。
    vertical_alphabetic_baseline: Option<f64>,
    /// 竖排盒的 (首, 末) central 基线：距边框盒块起点（rl 右缘 / lr 左缘）的物理 x 距离。
    /// 竖排行内排版先写入相对内容块起点的值，`layout_vertical_block` 收尾时换算到边框盒；
    /// 查询见 `vertical_baseline.rs`。
    vertical_baselines: BTreeMap<NodeId, (f64, f64)>,
    /// 即将排版的匿名块之前已有流内兄弟（块排版设置，行内排版开始时取走）。匿名块自身
    /// 没有内边距与边框，此时首行只能借用前一兄弟留下的空白，父盒起始内边距与祖先外边距
    /// 都已被前一兄弟占据。
    anonymous_after_sibling: bool,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    /// Blink 文本片段项：每个文本节点按片段顺序记录组成各项的字素簇矩形下标 `(簇, 第几个矩形)`。
    /// 只存下标，取用时再求并集，平移、分栏与变换对字素簇矩形的修改自动生效。
    text_items: BTreeMap<NodeId, Vec<client_rects::TextItem>>,
    /// 块包在行内时，匿名块（以首个子节点为键）各行属于外层行内盒的片段。
    split_lines: BTreeMap<NodeId, Vec<client_rects::LineAnchor>>,
    display_items: PaintRuns,
    tracks: column_layout::Tracks,
    /// 溢出、截断与包含的排版状态（见 `overflow_layout`）。
    overflow: overflow_layout::OverflowState,
    /// 文档模式（见 document_mode.rs）。
    mode: crate::document_mode::DocumentMode,
    /// 因排版而隐藏、不绘制的盒（Blink `IsHiddenDueToLayout`）：`visibility: collapse` 的行
    /// 与行组，以及所跨列全部折叠的单元格。见 table_collapse.rs。
    hidden_by_layout: BTreeSet<NodeId>,
    /// 定位阶段按滚动位置 0 施加的粘性偏移（按施加顺序，即祖先先于后代）。脚本写入滚动偏移后，
    /// `scroll_offset.rs` 按实际滚动位置重算并补上差值。
    sticky_applied: Vec<(NodeId, [f64; 2])>,
    /// 当前块格式化上下文的浮动排除区（见 floats.rs）。
    exclusions: floats::ExclusionSpace,
    /// 断行期间第 i 行的可用区间（浮动逐行排除区）；只在断行调用前后短暂存在，
    /// 断行代码经 [`Self::line_width_at`] 读取。
    line_slots: Option<Vec<floats::LineSlot>>,
    /// 有浮动时块流重排的本盒外边距预估与已重排次数（由重排方设置，块流入口取走）。
    flow_guess: Option<(f64, u8)>,
    /// 收集行内项期间遇到的浮动（浮动, 它之前的行内项数）；只在行内排版收集时存在，
    /// 其余收集（内在尺寸测量等）为 `None`，浮动直接跳过（见 floats.rs 的行内浮动）。
    inline_float_anchors: Option<Vec<(NodeId, usize)>>,
    /// 正在排版的顺序填充分栏容器的栏（排版期长条坐标），供不可拆分浮动断在栏前。
    fragmentainer: Option<floats::Fragmentainer>,
    /// 分栏容器交给块流入口的栏高（块流入口取走，并以自己的临时原点为长条顶边）。
    pending_column_height: Option<f64>,
    /// 竖排块格式化上下文的浮动排除区（逻辑坐标：块向为距 BFC 根内容区块起始边的距离，
    /// 行内向为距内容区顶边的距离；见 vertical_floats.rs）。
    vertical_exclusions: floats::ExclusionSpace,
    /// 当前竖排容器内容区块起始边在所属竖排 BFC 中的块向偏移。
    vertical_flow_base: f64,
    /// 原生分页的续排状态（page_reflow.rs）：首段记下兄弟块的排版摘要，续排段只排窗口内的块。
    reflow: Option<page_reflow::Reflow>,
    /// 首行样式替换、逐行浮动避让与首字下沉（inline_lines.rs）。
    lines: inline_lines::LineState,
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
#[derive(Clone, Copy)]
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
    /// 首末行基线，相对本盒 border-box 顶边（用于弹性及行内基线对齐）。
    first_baseline: Option<f64>,
    last_baseline: Option<f64>,
}

impl BlockResult {
    fn empty() -> Self {
        Self {
            border_height: 0.0,
            margin_top: MarginStrut::default(),
            margin_bottom: MarginStrut::default(),
            collapsed_through: true,
            first_baseline: None,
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
    /// 末个非穿透子盒之后尚未落定的外边距（其下外边距与之后穿透的空块）。其后的空行按
    /// CSS 2.1 §8.3.1「假设有下边框时上边框边所在的位置」落在这些外边距之后。
    end_strut: MarginStrut,
    /// 没有任何不可穿透的内容（无行盒、子盒全部穿透）。
    content_collapsible: bool,
    /// 首末行盒基线的绝对 y。
    first_baseline: Option<f64>,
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
    /// 首末行盒基线的绝对 y。
    first_baseline: Option<f64>,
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

/// 行间避让和注音定位使用同一次度量，避免混合字号的注音各自选择基线。
#[derive(Debug, Default, Clone, Copy)]
struct LineAnnotations {
    gap_before: f64,
    /// 同行上置注音共用的基线相对行基线的偏移（向下为正）。
    over_offset: Option<f64>,
    under_offset: Option<f64>,
}

/// 单行几何。
#[derive(Debug, Clone, Copy)]
struct LineGeom {
    top: f64,
    bottom: f64,
    baseline: f64,
    /// 同行上置注音共用的基线（Blink 同一注音层的各列一起移动）。
    over_rt_baseline: Option<f64>,
    under_rt_baseline: Option<f64>,
}

/// 行内格式化上下文里脱流盒的静态位置锚点。
#[derive(Debug, Clone, Copy)]
enum OofAnchor {
    /// 没有行内项可锚定（整个行内内容被折叠）：`dx` / `dy` 为绝对坐标，随祖先子树平移。
    Abs,
    /// 文本节点第 `cluster` 个字素簇的第 `rect` 个矩形。
    Cluster(NodeId, usize, usize),
    /// 原子行内盒的边框盒。
    Box(NodeId),
}

/// 原为行内级的脱流盒的静态位置：锚点左上角加 `(dx, dy)`；`rtl` 时为盒的右缘。
#[derive(Debug, Clone, Copy)]
struct OofStatic {
    anchor: OofAnchor,
    dx: f64,
    dy: f64,
    rtl: bool,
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
    /// 原为行内级的脱流盒在行内项序列中的位置（Blink 的 `kOutOfFlowPositioned` 不透明项）。
    OutOfFlow {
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
    /// 行首开标点按 `text-spacing-trim` 挤压（见 `cjk_spacing_layout::line_start_trim`）。
    trim_start: bool,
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

/// 对已解析与计算样式的 DOM 树执行布局并导出显示列表与 `fl-tree/2`。
pub fn layout_document(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
) -> Result<LayoutOutput, String> {
    layout_scene(
        dom,
        styles,
        fonts,
        hyphenation,
        cfg,
        crate::frame::RasterMode::Portable,
        &mut |_| Ok(None),
    )
    .map(|(out, _)| out)
}

pub(crate) fn layout_scene(
    source_dom: &DomTree,
    source_styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
    mode: crate::frame::RasterMode,
    embed: &mut dyn FnMut(
        crate::subframe::FrameRequest<'_>,
    ) -> Result<Option<crate::subframe::Subframe>, String>,
) -> Result<(LayoutOutput, Scene), String> {
    layout_scene_paged(
        source_dom,
        source_styles,
        fonts,
        hyphenation,
        cfg,
        mode,
        embed,
        None,
    )
    .map(|(output, scene, _)| (output, scene))
}

/// 同 [`layout_scene`]；给出 `page` 时按原生分页排版（视口即页面区域），并返回各页信息。
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_scene_paged(
    source_dom: &DomTree,
    source_styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
    mode: crate::frame::RasterMode,
    embed: &mut dyn FnMut(
        crate::subframe::FrameRequest<'_>,
    ) -> Result<Option<crate::subframe::Subframe>, String>,
    page: Option<&crate::paged::PageModel>,
) -> Result<(LayoutOutput, Scene, Vec<crate::paged::Page>), String> {
    // 子框架按（树序下标, 视口）缓存：多遍排版中视口不变的 iframe 只排一次，
    // 不重复消耗框架预算（`subframe::MAX_FRAMES`）。
    let mut frames: BTreeMap<(usize, [u64; 2]), Option<crate::subframe::Subframe>> =
        BTreeMap::new();
    let mut cached_embed = |request: crate::subframe::FrameRequest<'_>| {
        let key = (
            request.ordinal,
            [request.viewport[0].to_bits(), request.viewport[1].to_bits()],
        );
        if let Some(frame) = frames.get(&key) {
            return Ok(frame.clone());
        }
        let frame = embed(request)?;
        frames.insert(key, frame.clone());
        Ok(frame)
    };
    settle_layout(|inputs| {
        layout_scene_pass(
            source_dom,
            source_styles,
            fonts,
            hyphenation,
            cfg,
            mode,
            inputs,
            &mut cached_embed,
            page,
        )
    })
}

/// 「排版 → 观察 → 重排」外层循环的迭代上限。各观察者的累积状态单调增长，正常在此之前
/// 收敛；达到上限时采用最后一遍的结果（安全阀，防止观察结果来回振荡）。
const MAX_LAYOUT_PASSES: usize = 16;

/// 单遍排版的跨遍输入：由此前各遍的观察结果累积而成，首遍为默认值。
#[derive(Debug, Default, Clone)]
pub(crate) struct PassInputs {
    /// 已收到「与视口相交」通知而解锁的 `content-visibility: auto` 元素（见 `overflow_layout`）。
    pub(crate) cv_unlocked: BTreeSet<NodeId>,
}

/// 单遍排版结束时的观察结果。每类观察由各自的观察者并入 [`PassInputs`]，
/// 任一观察者报告输入变化即再排一遍。
#[derive(Debug, Default)]
pub(crate) struct PassObservations {
    /// 本遍首次参与排版（未嵌在锁定子树中）的 `content-visibility: auto` 元素及其是否与视口相交。
    pub(crate) content_visibility: Vec<(NodeId, bool)>,
}

/// 跨遍累积状态：各观察者记住自己已经处理过的通知。
#[derive(Default)]
struct PassObservers {
    content_visibility: overflow_layout::ContentVisibilityObserver,
}

impl PassObservers {
    /// 把一遍的观察结果并入下一遍的输入；返回输入是否变化（需要重排）。
    fn absorb(&mut self, observed: PassObservations, inputs: &mut PassInputs) -> bool {
        self.content_visibility
            .absorb(observed.content_visibility, &mut inputs.cv_unlocked)
    }
}

/// 唯一的多遍排版驱动：反复调用单遍排版 `pass`，直到观察结果不再改变输入或达到
/// [`MAX_LAYOUT_PASSES`]。新的「排版后观察、再重排」机制（分页重排、`@container` 多轮等）
/// 只需在 [`PassInputs`] / [`PassObservations`] / [`PassObservers`] 上各加一项。
fn settle_layout<T>(
    mut pass: impl FnMut(&PassInputs) -> Result<(T, PassObservations), String>,
) -> Result<T, String> {
    let mut inputs = PassInputs::default();
    let mut observers = PassObservers::default();
    let mut passes = 1;
    loop {
        let (out, observed) = pass(&inputs)?;
        if passes >= MAX_LAYOUT_PASSES || !observers.absorb(observed, &mut inputs) {
            return Ok(out);
        }
        passes += 1;
    }
}

/// 子框架嵌入回调（见 `pipeline::FrameEnv::subframe`）。
pub(super) type Embed<'f> = dyn FnMut(crate::subframe::FrameRequest<'_>) -> Result<Option<crate::subframe::Subframe>, String>
    + 'f;

/// 单遍完整排版。`inputs` 为此前各遍观察结果累积出的输入；返回值附带本遍的观察结果。
/// 给出 `page` 时按原生分页逐段排版（`page_reflow.rs`），否则排版一次。
#[allow(clippy::too_many_arguments)]
fn layout_scene_pass(
    source_dom: &DomTree,
    source_styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
    mode: crate::frame::RasterMode,
    inputs: &PassInputs,
    embed: &mut Embed<'_>,
    page: Option<&crate::paged::PageModel>,
) -> Result<page_reflow::PagedPass, String> {
    let root_id = source_dom
        .document_element()
        .ok_or_else(|| "文档缺少 <html> 根元素".to_owned())?;

    // 生成内容使用独立的排版树；FragmentTree 继续引用未扩充的源 DOM。
    let generated = crate::style::generated::expand(source_dom, source_styles);
    let (dom, styles) = generated
        .as_ref()
        .map_or((source_dom, source_styles), |(d, s, _)| (d, s));
    // 匿名表格对象同样只进排版树（CSS 2.2 §17.2.1）。
    let anonymous = table_anon::expand(dom, styles);
    let (dom, styles) = anonymous.as_ref().map_or((dom, styles), |(d, s)| (d, s));
    let env = RunEnv {
        dom,
        styles,
        fonts,
        hyphenation,
        cfg,
        inputs,
        dpr: cfg.device_pixel_ratio,
        mode,
        root: root_id,
        source_len: source_dom.nodes.len(),
        letter_splits: generated
            .as_ref()
            .map_or(&[], |(_, _, splits)| splits.as_slice()),
    };
    if let Some(model) = page {
        // 各页行内尺寸不同时逐段重排后拼接（Blink 每页按自己的页面区域排版）。
        return page_reflow::layout_pages(&env, source_dom, cfg, model, embed);
    }
    let run = layout_run(
        &env,
        [cfg.viewport_width, cfg.viewport_height],
        None,
        embed,
        None,
    )?
    .expect("不分页的排版没有接续起点");
    let mut scene = run.scene;
    let display_list = DisplayList {
        width: run.doc_size.0,
        height: run.doc_size.1,
        items: std::mem::take(&mut scene.legacy),
    };
    let layout_dump = export::dump(
        cfg,
        FragmentTree {
            dom: source_dom,
            root: root_id,
            box_rects: run.box_rects,
            box_fragments: run.fragments,
            text_clusters: run.text_clusters,
        },
    );
    Ok((
        (
            LayoutOutput {
                display_list,
                layout_dump,
                hit_map: run.hit_map,
                script_geometry: run.script_geometry,
            },
            scene,
            Vec::new(),
        ),
        run.observations,
    ))
}

/// 一次排版的共同输入。
pub(super) struct RunEnv<'e> {
    dom: &'e DomTree,
    styles: &'e BTreeMap<NodeId, ComputedStyle>,
    fonts: &'e FontRegistry,
    hyphenation: &'e HyphenationRegistry,
    cfg: &'e LayoutConfig,
    inputs: &'e PassInputs,
    dpr: f64,
    mode: crate::frame::RasterMode,
    root: NodeId,
    /// 源 DOM 的节点数：生成内容节点接在其后编号，脚本几何只保留源 DOM 的节点。
    source_len: usize,
    /// `::first-letter` 从源文本节点拆出的片段（排版后并回源节点的字素簇）。
    letter_splits: &'e [crate::style::first_letter::Split],
}

/// 一次排版（分页时可能是从某一页起的接续排版）的产物。
pub(super) struct RunOutput {
    scene: Scene,
    box_rects: BTreeMap<NodeId, Rect>,
    /// 碎片化后跨段盒的逐段矩形（块盒跨页 / 跨栏、行内盒跨行）。
    fragments: BTreeMap<NodeId, Vec<Rect>>,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    doc_size: (f64, f64),
    paged: Option<column_layout::PagedFragments>,
    hit_map: crate::transform3d::HitMap,
    script_geometry: export::ScriptGeometry,
    observations: PassObservations,
    /// 续排窗口截掉了块流末尾的兄弟（本次排版没有排到文档末尾）。
    cut: bool,
}

/// 按视口 `viewport` 排版整份文档。分页时（`env` 之外另给 `model`）碎片化到页，`resume` 给出时
/// 从第 k 页起接续（见 `column_layout::Resume`）；接续的起点在本次排版里找不到时返回 `Ok(None)`。
///
/// `reflow` 为原生分页的续排状态（各段共用的摘要，与本段的窗口），见 `page_reflow::Window`。
fn layout_run(
    env: &RunEnv<'_>,
    viewport: [f64; 2],
    paged: Option<(&crate::paged::PageModel, Option<&column_layout::Resume>)>,
    embed: &mut Embed<'_>,
    reflow: Option<(
        std::rc::Rc<page_reflow::Shared>,
        Option<page_reflow::Window>,
    )>,
) -> Result<Option<RunOutput>, String> {
    let (dom, styles, root_id) = (env.dom, env.styles, env.root);
    // 分栏（顺序填充或平衡）与原生分页都要记录行盒，供碎片化按行断开。
    let mut ctx = LayoutContext::new(
        env,
        viewport,
        paged.is_some() || styles.values().any(|s| s.columns.active()),
    );
    // 接续排版在上一段排版断开的行首处强制断行（Blink 从 InlineBreakToken 的文本偏移续排）。
    if let Some((_, Some(resume))) = paged {
        if let column_layout::ResumeAt::Line(id, offset) = resume.at {
            ctx.tracks.forced_line_starts.insert(id, offset);
        }
    }

    // CSS Writing Modes §8：若 <html> 为默认 horizontal-tb 而 <body> 为竖排，则将 <body> 的
    // 书写方向传播到初始包含块（<html>）。分页时根元素按同一个使用值参与碎片化。
    let root_wm = column_layout::principal_writing_mode(dom, styles, root_id).0;
    if let Some((shared, window)) = reflow {
        ctx.attach_reflow(shared, window, root_id, root_wm);
    }

    // 预切分文档中所有可见文本节点的原始字素簇（确保即使 display:none 或空白被折叠，
    // fl-tree/2 中的 clusters 文本与 UTF-16 offset 也与 Chromium 完全一致）。
    ctx.init_text_clusters(root_id, false);

    let (doc_width, doc_height) = if root_wm.is_vertical() {
        let res =
            ctx.layout_vertical_block(root_id, 0.0, 0.0, viewport[1], true, true, None, root_wm);
        if root_wm == WritingMode::VerticalRl {
            let dx = viewport[0] - res.border_width;
            if dx.abs() > 1e-6 {
                ctx.shift_subtree_x(root_id, dx);
            }
        }
        (res.border_width.max(viewport[0]), viewport[1])
    } else {
        let root_res = ctx.layout_block(root_id, 0.0, 0.0, viewport[0], true);
        (viewport[0], root_res.border_height.max(viewport[1]))
    };

    // CSS Transforms 1：transform 仅改变视觉与 getBoundingClientRect 坐标，不参与流内布局。
    ctx.seal_reflow();
    ctx.fragment_columns();
    let fragments = match paged {
        Some((model, resume)) => match ctx.fragment_pages(root_id, model, resume) {
            Some(f) => Some(f),
            None => return Ok(None),
        },
        None => None,
    };
    ctx.resolve_split_inlines();
    ctx.position_descendants(root_id);
    if let Some(f) = &fragments {
        // 页面区域在页盒内按页边距偏移（css-page-3 §3.2）。碎片化与定位都在参照页的坐标里
        // 完成（其余各页相对参照页的平移已在碎片化时施加），最后整体平移一次。
        let (left, top) = f.origin;
        if left != 0. {
            ctx.shift_subtree_x(root_id, left);
        }
        if top != 0. {
            ctx.shift_subtree_y(root_id, top);
        }
    }
    // CSSOM View：脚本写入的元素滚动偏移（scroll_offset.rs）。在视觉变换之前平移被滚动的内容，
    // 与 Blink 的 ScrollTranslation 位于容器 transform 之内、后代 paint offset 之上一致。
    let scroll = ctx.apply_scroll_offsets(root_id, root_wm, viewport);
    // 替换元素的实际内容盒已确定，先把图形放回 CSS 坐标系，再让外层变换作用于整棵子树。
    ctx.vector_images = crate::inline_svg::layout(dom, styles, &mut ctx.box_rects);
    ctx.display_items.snap_line_origins();
    // 嵌套浏览上下文：内容盒确定后、视觉变换之前，子文档以内容盒为视口独立排版。
    ctx.subframes = ctx.layout_subframes(embed)?;
    // 脚本的 offset* / client* 取变换前的布局盒（见 ScriptGeometry::layout_rects）。
    let layout_rects: BTreeMap<NodeId, Rect> = ctx
        .box_rects
        .iter()
        .filter(|(id, _)| **id < env.source_len)
        .map(|(id, r)| (*id, *r))
        .collect();
    ctx.apply_visual_transforms(root_id);
    // 被剔除的行内盒改用后代片段项，须在所有几何调整之后取最终矩形。
    ctx.resolve_culled_inline_fragments();
    ctx.prepare_general_paint(root_id);
    if root_wm == WritingMode::VerticalRl && doc_width > viewport[0] {
        // 右侧为初始滚动位置。合成时，先求整数 CSS 滚动原点，再把滚动量
        // 对齐到设备像素。保留 L1 的视口坐标，只平移用于绘制的文字与装饰。
        let dpr = env.dpr;
        let scroll = (doc_width - viewport[0]).floor() * dpr;
        let delta = (scroll - scroll.round()) / dpr;
        if delta.is_finite() && delta != 0.0 {
            ctx.adjust_vertical_scroll_origin(root_id, delta);
        }
    }

    let observations = PassObservations {
        content_visibility: ctx.content_visibility_observations(),
    };
    let mut scene = ctx.finish_paint(root_id, doc_width, doc_height, env.dpr, env.mode);
    // 一般变换的 L1 几何在绘制之后才映射：绘制始终使用变换前的局部坐标。
    let hit_map = ctx.map_general_geometry(root_id, &std::mem::take(&mut scene.paint_order));
    // 生成内容节点接在源 DOM 之后编号，脚本几何只保留源 DOM 的节点。逐片段矩形与 fl-tree/2 的
    // `fragments` 是同一份（client_rects.rs，已经过一般变换映射），这里只复制一份给脚本按节点查。
    let source_len = env.source_len;
    let script_geometry = export::ScriptGeometry {
        fragments: ctx
            .tracks
            .fragments
            .iter()
            .filter(|(id, _)| **id < source_len)
            .map(|(id, parts)| (*id, parts.clone()))
            .collect(),
        scroll_offsets: scroll
            .offsets
            .into_iter()
            .filter(|(id, _)| *id < source_len)
            .collect(),
        scroll_ranges: scroll
            .ranges
            .into_iter()
            .filter(|(id, _)| *id < source_len)
            .collect(),
        scroll_sizes: scroll
            .sizes
            .into_iter()
            .filter(|(id, _)| *id < source_len)
            .collect(),
        scrollbars: scroll
            .scrollbars
            .into_iter()
            .filter(|(id, _)| *id < source_len)
            .collect(),
        layout_rects,
        viewport_scroll: scroll.viewport_offset,
        viewport_scroll_range: scroll.viewport_range,
    };
    // 首字母拆出的片段并回源文本节点，导出仍按原文逐簇对应。
    crate::style::first_letter::merge_clusters(
        &mut ctx.text_clusters,
        env.letter_splits,
        env.source_len,
    );
    let cut = ctx.reflow.as_ref().is_some_and(|r| r.cut);
    Ok(Some(RunOutput {
        cut,
        scene,
        box_rects: ctx.box_rects,
        fragments: ctx.tracks.fragments,
        text_clusters: ctx.text_clusters,
        doc_size: (doc_width, doc_height),
        paged: fragments,
        hit_map,
        script_geometry,
        observations,
    }))
}

impl<'a> LayoutContext<'a> {
    /// 新的排版上下文。`tracks` 为是否记录行盒供碎片化使用。
    fn new(env: &RunEnv<'a>, viewport: [f64; 2], tracks: bool) -> Self {
        let (dom, cfg) = (env.dom, env.cfg);
        LayoutContext {
            ink: decoration_paint::InkSource::new(env.mode),
            dom,
            styles: env.styles,
            fonts: env.fonts,
            hyphenation: env.hyphenation,
            viewport_width: viewport[0],
            viewport_height: viewport[1],
            dpr: env.dpr,
            inline_block_baseline: false,
            container_inline_width: viewport[0],
            box_rects: BTreeMap::new(),
            paint_boxes: BTreeMap::new(),
            marker_edges: BTreeMap::new(),
            vector_images: BTreeMap::new(),
            subframes: BTreeMap::new(),
            image_sources: crate::images::srcset::select_all(
                dom,
                crate::images::srcset::Env {
                    dpr: cfg.device_pixel_ratio,
                    viewport,
                },
            ),
            rotated: BTreeMap::new(),
            general: BTreeMap::new(),
            split_inlines: BTreeSet::new(),
            atomic_boxes: BTreeMap::new(),
            width_override: BTreeMap::new(),
            size_intrinsic: BTreeMap::new(),
            height_override: BTreeMap::new(),
            intrinsic_content_heights: BTreeMap::new(),
            grid_subgrid: BTreeMap::new(),
            grid_area_heights: BTreeMap::new(),
            grid_oof_areas: BTreeMap::new(),
            collapse_log: None,
            oof_static: BTreeMap::new(),
            ruby_base_depth: 0,
            cluster_caret_end: BTreeMap::new(),
            vertical_caret_start: BTreeMap::new(),
            horizontal_annotation_space: 0.0,
            horizontal_annotation_end: 0.0,
            vertical_annotation_space: 0.0,
            vertical_annotation_end: 0.0,
            vertical_alphabetic_baseline: None,
            vertical_baselines: BTreeMap::new(),
            anonymous_after_sibling: false,
            text_clusters: BTreeMap::new(),
            text_items: BTreeMap::new(),
            split_lines: BTreeMap::new(),
            display_items: PaintRuns::default(),
            tracks: column_layout::Tracks {
                enabled: tracks,
                ..Default::default()
            },
            overflow: overflow_layout::OverflowState::new(
                cfg.scrollbar_theme,
                env.inputs.cv_unlocked.clone(),
            ),
            mode: cfg.mode,
            hidden_by_layout: BTreeSet::new(),
            sticky_applied: Vec::new(),
            exclusions: floats::ExclusionSpace::default(),
            line_slots: None,
            flow_guess: None,
            inline_float_anchors: None,
            fragmentainer: None,
            pending_column_height: None,
            vertical_exclusions: floats::ExclusionSpace::default(),
            vertical_flow_base: 0.,
            reflow: None,
            lines: Default::default(),
        }
    }

    fn style(&self, id: NodeId) -> &ComputedStyle {
        // 排版首行时，首行上的节点换用首行样式（inline_lines.rs）。
        self.lines
            .overlay
            .get(&id)
            .unwrap_or_else(|| &self.styles[&id])
    }

    /// 按树序逐个处理 `<iframe>`：Blink `LayoutEmbeddedContent::UpdateGeometry` 把子框架的
    /// 视口设为内容盒对齐像素后的尺寸（`ToPixelSnappedRect`）。参考端以 CSS 像素排版、再按
    /// 设备像素比整体放大，像素对齐发生在 CSS 像素网格上（与其它替换元素的内容区相同）。没有盒或内容盒为空的 iframe
    /// 不绘制子文档，但仍占用树序下标，使下标与脚本侧按 DOM 树序登记的子文档一一对应。
    fn layout_subframes(
        &self,
        embed: &mut dyn FnMut(
            crate::subframe::FrameRequest<'_>,
        ) -> Result<Option<crate::subframe::Subframe>, String>,
    ) -> Result<BTreeMap<NodeId, crate::subframe::Subframe>, String> {
        let mut out = BTreeMap::new();
        let mut ordinal = 0;
        let mut stack = vec![self.dom.document];
        while let Some(id) = stack.pop() {
            stack.extend(self.dom.node(id).children.iter().rev().copied());
            if self.dom.tag_name(id) != Some("iframe") {
                continue;
            }
            let index = ordinal;
            ordinal += 1;
            let (Some(style), Some(&rect)) = (self.styles.get(&id), self.box_rects.get(&id)) else {
                continue;
            };
            if style.display == Display::None {
                continue;
            }
            let content = crate::frame::snapped(crate::inline_svg::content_box(rect, style), 1.);
            if !(content.width > 0. && content.height > 0.) {
                continue;
            }
            let request = crate::subframe::FrameRequest {
                ordinal: index,
                srcdoc: self.dom.attr(id, "srcdoc"),
                src: self.dom.attr(id, "src"),
                sandbox: self.dom.attr(id, "sandbox"),
                loading: self.dom.attr(id, "loading"),
                viewport: [content.width, content.height],
            };
            if let Some(frame) = embed(request)? {
                out.insert(id, frame);
            }
        }
        Ok(out)
    }

    fn init_text_clusters(&mut self, id: NodeId, skip_text: bool) {
        let tag = self.dom.tag_name(id).unwrap_or("");
        // 启用脚本的文档里 noscript 的内容是原始文本、不生成盒（层叠后计算值为 display: none）；
        // 禁用脚本的文档（沙箱子框架）里它是普通元素，内容照常排版。
        let hidden_noscript = tag == "noscript"
            && self
                .styles
                .get(&id)
                .is_none_or(|style| style.display == Display::None);
        let skip = skip_text || is_skip_text_tag(tag) || hidden_noscript;
        let children = self.dom.node(id).children.clone();
        for c in children {
            match &self.dom.node(c).kind {
                NodeKind::Text(data) if !skip && !data.is_empty() => {
                    let slices = segment_graphemes(data);
                    let rects = vec![Vec::new(); slices.len()];
                    self.text_clusters
                        .insert(c, TextNodeClusters { slices, rects });
                }
                // 分页接续排版里本段可能不排的块，等真正排版时再切分（page_reflow.rs）。
                NodeKind::Element { .. } if self.reflow_defers(id, c) => {}
                NodeKind::Element { .. } => self.init_text_clusters(c, skip),
                _ => {}
            }
        }
    }

    /// 块级子盒是否自成独立格式化上下文（弹性 / 网格 / 表格 / 多列 / 滚动容器 /
    /// `flow-root` / 替换元素 / 正交书写模式）。其内部行盒的注解空白不外泄给兄弟。
    fn establishes_independent_fc(&self, id: NodeId) -> bool {
        let style = self.style(id);
        let parent_wm = self
            .dom
            .node(id)
            .parent
            .and_then(|p| self.styles.get(&p))
            .map_or(style.writing_mode, |p| p.writing_mode);
        matches!(style.display, Display::Flex | Display::InlineFlex)
            || style.grid.active
            || style.table.role == crate::style::TableRole::Table
            || style.columns.active()
            || style.flow_root
            || style.overflow_scroll_or_clip
            || style.writing_mode != parent_wm
            // LayoutFieldset 与其匿名内容盒都建立独立格式化上下文。
            || self.is_fieldset_container(id)
            || crate::images::is_replaced(self.dom.tag_name(id))
            || self.dom.tag_name(id) == Some("button")
            // 表单控件按部件排版（Blink `IsLaidOutAsWidget`），始终自成格式化上下文。
            || style.control.is_some()
    }

    /// 元素是否为块级盒（参与块格式化，而不是并入匿名块盒做行内格式化）。
    /// 自身是流内块盒（`display: block` / `list-item` / `flex`，不浮动）。
    fn is_block_box(&self, id: NodeId) -> bool {
        let style = self.style(id);
        matches!(
            style.display,
            Display::Block | Display::ListItem | Display::Flex
        ) && style.float == FloatSide::None
    }

    fn is_block_level(&self, id: NodeId) -> bool {
        if !matches!(self.dom.node(id).kind, NodeKind::Element { .. }) {
            return false;
        }
        let style = self.style(id);
        if matches!(
            style.display,
            Display::Block | Display::ListItem | Display::Flex
        ) || (style.float != FloatSide::None
            && !matches!(style.display, Display::None | Display::Contents))
        {
            return true;
        }
        // CSS 2 §9.2.1.1：行内后代中的流内块中断上下文。只包裹块的情形，
        // 或整段都在同一行内容器里时，可直接复用匿名块分组，不拆散文字与它的样式。
        if style.display != Display::Inline || crate::images::is_replaced(self.dom.tag_name(id)) {
            return false;
        }
        let mut has_block = false;
        let mut has_inline = false;
        for &c in &self.dom.node(id).children {
            if !self.participates_in_flow(c) {
                continue;
            }
            // 行内元素里的浮动不拆开行内元素（Blink `LayoutInline::AddChild` 照常加入浮动），
            // 它作为行内浮动留在行内格式化上下文里。
            if self.is_float_box(c) {
                continue;
            }
            if self.is_block_level(c) {
                has_block = true;
            } else if !self.is_empty_inline(c) {
                has_inline = true;
            }
        }
        if !has_block || !has_inline {
            return has_block;
        }
        self.dom.node(id).parent.is_some_and(|parent| {
            self.dom
                .node(parent)
                .children
                .iter()
                .all(|&sibling| sibling == id || !self.participates_in_flow(sibling))
        })
    }

    /// 行内元素跨越块边界时，文字行上下多余行距不计入 getBoundingClientRect。
    /// 先处理后代，父级取可见行内片段与流内块的并集，不对已布置的内容再次平移。
    fn resolve_split_inlines(&mut self) {
        let split: Vec<NodeId> = self.split_inlines.iter().rev().copied().collect();
        for id in split {
            // 块包在行内的行内盒生成盒片段（Blink `AppendBlockInInline` 取消剔除）：
            // 各匿名块的行与块所在的行依流顺序各是一段。此时盒矩形仍是按块排版的整宽矩形。
            if let Some(&own) = self.box_rects.get(&id) {
                let parts = self.block_in_inline_parts(id, own);
                if parts.len() > 1 {
                    self.tracks.fragments.insert(id, parts);
                } else {
                    self.tracks.fragments.remove(&id);
                }
            }
            let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
            let mut bounds: Option<Rect> = None;
            let mut add = |r| bounds = Some(bounds.map_or(r, |b| union_rect(b, r)));
            for child in children {
                if !self.participates_in_flow(child) {
                    continue;
                }
                if let Some(text) = self.text_clusters.get(&child) {
                    text.rects.iter().flatten().copied().for_each(&mut add);
                } else if let Some(&rect) = self.box_rects.get(&child) {
                    add(rect);
                }
            }
            if let Some(rect) = bounds {
                self.box_rects.insert(id, rect);
            }
        }
    }

    /// Blink `InlineItem::IsEmptyItem`：行内盒的起止标签在没有行内方向起止边（外边距、边框、
    /// 内边距）时是空项（`InlineItemsBuilder::AppendOpenTag` / `AppendCloseTag`），盒内也只有
    /// 空项（可折叠空白、不生成盒的子节点、同样为空的行内盒）时整个盒不产生行内内容，
    /// 所在行仍是空行（`LineInfo::IsEmptyLine`，没有行高）。块包在行内时，块前后只放着
    /// 这类盒（如 `<picture>` 里的 `<source>`）的行与只放起止标签的行一样是零尺寸的空行。
    fn is_empty_inline(&self, id: NodeId) -> bool {
        if !matches!(self.dom.node(id).kind, NodeKind::Element { .. }) {
            return false;
        }
        let tag = self.dom.tag_name(id);
        let style = self.style(id);
        if style.display != Display::Inline
            || crate::images::is_replaced(tag)
            || matches!(tag, Some("br" | "wbr"))
        {
            return false;
        }
        let inline_sides = if style.writing_mode == WritingMode::HorizontalTb {
            [1, 3]
        } else {
            [0, 2]
        };
        if inline_sides.iter().any(|&s| {
            style.margin[s] != 0.
                || style.margin_auto[s]
                || style.padding[s] != 0.
                || style.border_width[s] > 0.
        }) {
            return false;
        }
        self.dom
            .node(id)
            .children
            .iter()
            .all(|&c| !self.participates_in_flow(c) || self.is_empty_inline(c))
    }

    fn participates_in_flow(&self, id: NodeId) -> bool {
        match &self.dom.node(id).kind {
            NodeKind::Element { .. } => {
                self.style(id).display != Display::None && !self.is_out_of_flow(id)
            }
            NodeKind::Text(t) => t
                .chars()
                .any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C')),
            _ => false,
        }
    }

    /// 展平 `display: contents` 子元素（CSS Display 3 §2.1：自身不生成盒，子节点直接参与父级流）。
    fn flatten_display_contents(&mut self, children: &[NodeId]) -> Vec<NodeId> {
        let mut out: Vec<NodeId> = Vec::with_capacity(children.len());
        for &c in children {
            if self.is_out_of_flow(c) {
                continue;
            }
            if matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && self.style(c).display == Display::Contents
            {
                self.box_rects.insert(c, zero_rect());
                let grand = self.dom.node(c).children.clone();
                out.extend(self.flatten_display_contents(&grand));
            } else {
                out.push(c);
            }
        }
        out
    }

    /// 把与行内内容相邻的脱流兄弟放回到行内序列中（Blink `GetInlineRun`：紧挨行内内容的
    /// 浮动与定位对象归入同一匿名块），供行内收集记下它们的静态位置。
    fn with_adjacent_oof(&self, children: &[NodeId]) -> Vec<NodeId> {
        let mut out: Vec<NodeId> = Vec::with_capacity(children.len());
        let siblings_oof = |id: NodeId, forward: bool| -> Vec<NodeId> {
            let Some(parent) = self.dom.node(id).parent else {
                return Vec::new();
            };
            let sibs = &self.dom.node(parent).children;
            let Some(at) = sibs.iter().position(|&c| c == id) else {
                return Vec::new();
            };
            let mut found: Vec<NodeId> = Vec::new();
            if forward {
                for &c in &sibs[at + 1..] {
                    if !self.is_out_of_flow(c) {
                        break;
                    }
                    found.push(c);
                }
            } else {
                for &c in sibs[..at].iter().rev() {
                    if !self.is_out_of_flow(c) {
                        break;
                    }
                    found.push(c);
                }
                found.reverse();
            }
            found
        };
        for &c in children {
            for o in siblings_oof(c, false) {
                if !out.contains(&o) {
                    out.push(o);
                }
            }
            out.push(c);
        }
        if let Some(&last) = children.last() {
            out.extend(siblings_oof(last, true));
        }
        out
    }

    /// 只读版 `display: contents` 展平（用于不修改 `box_rects` 的场景）。
    fn flatten_display_contents_readonly(&self, children: &[NodeId]) -> Vec<NodeId> {
        let mut out: Vec<NodeId> = Vec::with_capacity(children.len());
        for &c in children {
            if self.is_out_of_flow(c) {
                continue;
            }
            if matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && self.style(c).display == Display::Contents
            {
                let grand = &self.dom.node(c).children;
                out.extend(self.flatten_display_contents_readonly(grand));
            } else {
                out.push(c);
            }
        }
        out
    }

    /// 按 `box-sizing` 将指定轴尺寸转换为内容区尺寸（CSS Box Sizing 3 §4.1）。
    fn to_content_size(val: f64, padding_border: f64, box_sizing: BoxSizing) -> f64 {
        match box_sizing {
            BoxSizing::ContentBox => val.max(0.0),
            BoxSizing::BorderBox => (val - padding_border).max(0.0),
        }
    }

    /// 解析 `LengthOrAuto` 为像素值（尚未扣除 border-box 的 padding+border）。
    fn resolve_length_raw(&self, len: LengthOrAuto, percent_base: Option<f64>) -> Option<f64> {
        match len {
            LengthOrAuto::Auto => None,
            LengthOrAuto::Px(v) => Some(v),
            LengthOrAuto::Percent(p) => percent_base.map(|b| b * p / 100.0),
            LengthOrAuto::Cqw(q) => Some(self.container_inline_width * q / 100.0),
        }
    }

    /// 解析 `min-width` / `min-height` 对应内容区下限（不含 intrinsic 关键字时）。
    fn resolve_min_size_content(
        &self,
        min_s: MinSize,
        percent_base: Option<f64>,
        pb: f64,
        box_sizing: BoxSizing,
        intrinsic: Option<(f64, f64)>,
    ) -> Option<f64> {
        let raw = match min_s {
            MinSize::Auto => return None,
            MinSize::Px(v) => Some(v),
            MinSize::Percent(p) => percent_base.map(|b| b * p / 100.0),
            MinSize::Cqw(q) => Some(self.container_inline_width * q / 100.0),
            MinSize::MinContent => return intrinsic.map(|(mn, _)| mn),
            MinSize::MaxContent => return intrinsic.map(|(_, mx)| mx),
        };
        raw.map(|v| Self::to_content_size(v, pb, box_sizing))
    }

    /// 解析 `max-width` / `max-height` 对应内容区上限。
    fn resolve_max_size_content(
        &self,
        max_s: MaxSize,
        percent_base: Option<f64>,
        pb: f64,
        box_sizing: BoxSizing,
        intrinsic: Option<(f64, f64)>,
    ) -> Option<f64> {
        let raw = match max_s {
            MaxSize::None => return None,
            MaxSize::Px(v) => Some(v),
            MaxSize::Percent(p) => percent_base.map(|b| b * p / 100.0),
            MaxSize::Cqw(q) => Some(self.container_inline_width * q / 100.0),
            MaxSize::MinContent => return intrinsic.map(|(mn, _)| mn),
            MaxSize::MaxContent => return intrinsic.map(|(_, mx)| mx),
            // 可用空间取包含块扣除边框与内边距后的内容区；未知时按 max-content。
            MaxSize::FitContent => {
                return intrinsic
                    .map(|(mn, mx)| percent_base.map_or(mx, |b| mx.min(mn.max((b - pb).max(0.0)))))
            }
        };
        raw.map(|v| Self::to_content_size(v, pb, box_sizing))
    }

    /// CSS Sizing 3 §3.2：行内轴 min / max 尺寸的固有尺寸关键字按元素自身内容区的
    /// min-content / max-content 解析。排版前先求一次并缓存，避免约束阶段再次排版。
    fn prepare_size_keywords(&mut self, id: NodeId) {
        if self.size_intrinsic.contains_key(&id) {
            return;
        }
        let style = self.style(id);
        let keyword_max = |m: MaxSize| {
            matches!(
                m,
                MaxSize::MinContent | MaxSize::MaxContent | MaxSize::FitContent
            )
        };
        let keyword_min = |m: MinSize| matches!(m, MinSize::MinContent | MinSize::MaxContent);
        let vertical = style.writing_mode.is_vertical();
        let (max_s, min_s) = if vertical {
            (style.max_height, style.min_height)
        } else {
            (style.max_width, style.min_width)
        };
        // 块容器里 `width: auto` 的表单控件按 fit-content 取宽，同样需要内容的固有宽度。
        if !keyword_max(max_s) && !keyword_min(min_s) && !self.control_fits_content(id) {
            return;
        }
        let sizes = if vertical {
            self.vertical_intrinsic_heights(id)
        } else {
            self.intrinsic_widths(id)
        };
        self.size_intrinsic.insert(id, sizes);
    }

    /// 将内容区宽度应用 `max-width` 与 `min-width` 约束（CSS 2.1 §10.4：min 优先于 max）。
    fn clamp_content_width(&self, w: f64, style: &ComputedStyle, containing: f64, hp: f64) -> f64 {
        self.clamp_content_width_with(w, style, containing, hp, None)
    }

    /// 同 [`Self::clamp_content_width`]；`intrinsic` 为元素内容区的 `(min-content, max-content)`
    /// 宽度，供 `min-content` / `max-content` / `fit-content` 关键字解析。
    fn clamp_content_width_with(
        &self,
        mut w: f64,
        style: &ComputedStyle,
        containing: f64,
        hp: f64,
        intrinsic: Option<(f64, f64)>,
    ) -> f64 {
        if let Some(max_w) = self.resolve_max_size_content(
            style.max_width,
            Some(containing),
            hp,
            style.box_sizing,
            intrinsic,
        ) {
            w = w.min(max_w);
        }
        if let Some(min_w) = self.resolve_min_size_content(
            style.min_width,
            Some(containing),
            hp,
            style.box_sizing,
            intrinsic,
        ) {
            w = w.max(min_w);
        }
        w.max(0.0)
    }

    /// 将内容区高度应用 `max-height` 与 `min-height` 约束（CSS 2.1 §10.7：min 优先于 max）。
    fn clamp_content_height(
        &self,
        h: f64,
        style: &ComputedStyle,
        containing_h: Option<f64>,
        vp: f64,
    ) -> f64 {
        self.clamp_content_height_with(h, style, containing_h, vp, None)
    }

    /// 同 [`Self::clamp_content_height`]；`intrinsic` 为竖排元素内容区的固有高度。
    fn clamp_content_height_with(
        &self,
        mut h: f64,
        style: &ComputedStyle,
        containing_h: Option<f64>,
        vp: f64,
        intrinsic: Option<(f64, f64)>,
    ) -> f64 {
        if let Some(max_h) = self.resolve_max_size_content(
            style.max_height,
            containing_h,
            vp,
            style.box_sizing,
            intrinsic,
        ) {
            h = h.min(max_h);
        }
        if let Some(min_h) = self.resolve_min_size_content(
            style.min_height,
            containing_h,
            vp,
            style.box_sizing,
            intrinsic,
        ) {
            h = h.max(min_h);
        }
        h.max(0.0)
    }

    /// 按 CSS 2.1 §10.3.3 与 §10.4 求块盒内容区宽度，并返回解析后的左右外边距（处理 `margin: auto`）。
    fn resolve_block_width_and_margins(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        containing: f64,
    ) -> (f64, f64, f64) {
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        if let Some(&w) = self.width_override.get(&id) {
            return (w, style.margin[3], style.margin[1]);
        }
        let ml = if style.margin_auto[3] {
            0.0
        } else {
            style.margin[3]
        };
        let mr = if style.margin_auto[1] {
            0.0
        } else {
            style.margin[1]
        };
        let intrinsic = self.size_intrinsic.get(&id).copied();
        let raw_w = match self.resolve_length_raw(style.width, Some(containing)) {
            Some(v) => Self::to_content_size(v, hp, style.box_sizing),
            None => {
                let stretch = (containing - ml - mr - hp).max(0.0);
                // Blink `ShouldBlockContainerChildStretchAutoInlineSize`：表单控件不拉伸，
                // 取 fit-content = min(max-content, max(min-content, 可用宽度))。
                match intrinsic.filter(|_| self.control_fits_content(id)) {
                    Some((min, max)) => max.min(min.max(stretch)),
                    None => stretch,
                }
            }
        };
        let content_w = self.clamp_content_width_with(raw_w, style, containing, hp, intrinsic);
        let border_w = content_w + hp;

        // CSS 2.1 §10.3.3：宽度确定（或被 max-width 收缩）后，左右 `margin: auto` 平分剩余空间。
        let (eff_ml, eff_mr) = if style.margin_auto[3] || style.margin_auto[1] {
            let rem = (containing - border_w - ml - mr).max(0.0);
            match (style.margin_auto[3], style.margin_auto[1]) {
                (true, true) => (rem / 2.0, rem / 2.0),
                (true, false) => (rem, mr),
                (false, true) => (ml, rem),
                (false, false) => (ml, mr),
            }
        } else {
            (ml, mr)
        };
        (content_w, eff_ml, eff_mr)
    }

    /// CSS Transforms 1 §2：可变换元素是块级盒与原子行内级盒。非原子行内盒（非替换元素的
    /// `display: inline`）与 `display: contents` 不受 transform 影响；行内的替换元素
    /// （img / svg / canvas / iframe）是原子行内盒，照常变换。
    fn transformable(&self, id: NodeId) -> bool {
        match self.style(id).display {
            Display::Contents => false,
            Display::Inline => crate::images::is_replaced(self.dom.tag_name(id)),
            _ => true,
        }
    }

    /// CSS Transforms 1（§4 transform、§5 transform-origin、§6 参照盒、§9.1 2D 变换函数）：布局结束后，
    /// 按后序遍历对可变换元素的可见子树应用 2D 仿射变换
    /// （百分比 `translate` 相对自身 border box、`scale()` 与 `transform-origin`）。
    fn apply_visual_transforms(&mut self, id: NodeId) {
        if self.reflow_absent(id) {
            return;
        }
        let display = self.style(id).display;
        if display == Display::None {
            return;
        }
        let children = self.dom.node(id).children.clone();
        for c in children {
            if matches!(self.dom.node(c).kind, NodeKind::Element { .. }) {
                self.apply_visual_transforms(c);
            }
        }
        if !self.transformable(id) {
            return;
        }
        // 先看有没有变换再复制计算值：绝大多数元素没有变换，逐个复制整份样式很费。
        let style = self.style(id);
        if style.transforms.is_empty()
            && style.rotated_surface.is_none()
            && !style.has_general_transform()
        {
            return;
        }
        let style = style.clone();
        let Some(border_rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        // 一般变换（旋转、斜切、矩阵、独立属性、3D）按 Blink 的变换属性节点整组 `push_transform`
        // 就地绘制，L1 几何（含逐段矩形）在绘制后由 `map_general_geometry` 逐段映射。
        if self.record_general_transform(id, &style, border_rect) {
            return;
        }
        // 一般变换表示不了时，退回旧的旋转矢量表面（只描述 transform 列表与边框参照盒）。
        let surface_ok = !matches!(style.transform3d(), Some(t) if !t.surface_compatible());
        if let Some(sequence) = style.rotated_surface.as_deref().filter(|_| surface_ok) {
            if let Some((bounds, surface)) = sequence.resolve(self.dom, id, &style, border_rect) {
                self.box_rects.insert(id, bounds);
                self.rotated.insert(id, surface);
                return;
            }
            // 仍无法绘制时只映射几何：CSSOM View `getClientRects()` 把每段边框盒、
            // 每个字素簇矩形分别映射成 quad 再取包围盒，跨行行内盒与跨栏块的每一段各自映射。
            let map = |r: Rect| sequence.map_rect(&style, border_rect, r);
            self.map_subtree_geometry(id, &map);
            return;
        }
        let mut sx: f64 = 1.0;
        let mut sy: f64 = 1.0;
        let mut tx: f64 = 0.0;
        let mut ty: f64 = 0.0;
        for op in &style.transforms {
            match op {
                TransformOp::Translate(lx, ly) => {
                    let dx = lx.resolve(Some(border_rect.width));
                    let dy = ly.resolve(Some(border_rect.height));
                    tx += sx * dx;
                    ty += sy * dy;
                }
                TransformOp::Scale(fx, fy) => {
                    sx *= *fx;
                    sy *= *fy;
                }
            }
        }
        let is_identity = (sx - 1.0).abs() <= 1e-9
            && (sy - 1.0).abs() <= 1e-9
            && tx.abs() <= 1e-9
            && ty.abs() <= 1e-9;
        if is_identity {
            return;
        }
        let ox = border_rect.x + style.transform_origin[0].resolve(Some(border_rect.width));
        let oy = border_rect.y + style.transform_origin[1].resolve(Some(border_rect.height));
        let page_tx = ox * (1.0 - sx) + tx;
        let page_ty = oy * (1.0 - sy) + ty;
        // 变换层的绘制原点对齐至 CSS 像素。文字的 x 仍含行内定位余数，
        // 而 baseline_y 在进入本遍之前已对齐，故 y 只需补偿缩放中心的差。
        // 不把这份绘制偏移写入 getBoundingClientRect 与字素簇几何。
        // 纯平移时层内笔尖的分数部分可直接跨过变换边界，不引入额外取整。
        let dx = if sx == 1. && sy == 1. {
            0.
        } else {
            (border_rect.x + 0.5).floor() - border_rect.x
        };
        let dy = (border_rect.y + 0.5).floor() - border_rect.y;
        self.transform_subtree(id, sx, sy, page_tx, page_ty, [dx, (1. - sy) * dy]);
    }

    /// 对整棵可见子树的 `box_rects` 与 `text_clusters` 应用轴对齐仿射变换 `(x' = sx*x + tx, y' = sy*y + ty)`。
    fn transform_subtree(
        &mut self,
        root: NodeId,
        sx: f64,
        sy: f64,
        tx: f64,
        ty: f64,
        paint_delta: [f64; 2],
    ) {
        // 一般变换子树保持局部坐标，外层仿射并进它的矩阵。
        if self.fold_into_general(root, (sx, sy, tx, ty), paint_delta) {
            return;
        }
        self.display_items
            .transform(root, sx, sy, tx + paint_delta[0], ty + paint_delta[1]);
        let display = self.style(root).display;
        if display == Display::None {
            return;
        }
        if display != Display::Contents {
            if let Some(surface) = self.rotated.get_mut(&root) {
                surface.transform(sx, sy, tx + (1. - sx) * paint_delta[0], ty + paint_delta[1]);
            }
            if let Some(parts) = self.tracks.fragments.get_mut(&root) {
                for part in parts {
                    apply_affine_to_rect(part, sx, sy, tx, ty);
                }
            }
            if let Some(rect) = self.box_rects.get_mut(&root) {
                // 在局部坐标先对齐四边，再围绕同样对齐过的变换原点映射。
                // 嵌套变换沿用子级映射结果，不再把中间坐标强行舍入。
                let paint = self
                    .paint_boxes
                    .entry(root)
                    .or_insert_with(|| crate::frame::snapped(*rect, 1.));
                apply_affine_to_rect(
                    paint,
                    sx,
                    sy,
                    tx + (1. - sx) * paint_delta[0],
                    ty + paint_delta[1],
                );
                apply_affine_to_rect(rect, sx, sy, tx, ty);
            }
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.transform_subtree(c, sx, sy, tx, ty, paint_delta),
                NodeKind::Text(_) => {
                    self.display_items.transform(
                        c,
                        sx,
                        sy,
                        tx + paint_delta[0],
                        ty + paint_delta[1],
                    );
                    if let Some(tc) = self.text_clusters.get_mut(&c) {
                        for rect_list in &mut tc.rects {
                            for r in rect_list {
                                apply_affine_to_rect(r, sx, sy, tx, ty);
                            }
                        }
                    }
                }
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
        // 建立新块格式化上下文的盒子使用自己的浮动排除区，外层浮动不进入、内部浮动不外泄。
        let outer_space = (is_bfc_root || self.establishes_independent_fc(id))
            .then(|| std::mem::take(&mut self.exclusions));
        // 不可在内部断开的盒（行内块、表格、替换元素等）整体参与碎片化，其内部不按栏排版。
        let outer_fragmentainer = (self.fragmentainer.is_some()
            && self.is_monolithic(id, WritingMode::HorizontalTb))
        .then(|| self.fragmentainer.take())
        .flatten();
        let result = if !is_bfc_root {
            self.layout_block_box(id, avail_x, avail_y, containing_width, false)
        } else {
            // 独立格式化上下文（浮动、弹性项目、原子行内盒等）内部的注解空白自成一体，
            // 排完后恢复外层兄弟之间正在传递的值。
            let saved_annot = (
                std::mem::take(&mut self.horizontal_annotation_space),
                std::mem::take(&mut self.horizontal_annotation_end),
            );
            let result = self.layout_block_box(id, avail_x, avail_y, containing_width, true);
            (
                self.horizontal_annotation_space,
                self.horizontal_annotation_end,
            ) = saved_annot;
            result
        };
        if let Some(space) = outer_space {
            self.exclusions = space;
        }
        if outer_fragmentainer.is_some() {
            self.fragmentainer = outer_fragmentainer;
        }
        result
    }

    /// 子树里有没有参与排版的浮动（决定分栏是否需要在排版期按栏坐标排行盒）。
    fn contains_float(&self, id: NodeId) -> bool {
        self.dom.node(id).children.iter().any(|&c| {
            matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && self.style(c).display != Display::None
                && (self.is_float_box(c) || self.contains_float(c))
        })
    }

    /// 块盒的流式排版本体；入口为 `overflow_layout` 中的 `layout_block_box`。
    fn layout_block_box_flow(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        let mut style = self.style(id).clone();
        for (i, val) in style.vertical_padding.iter().enumerate() {
            if let Some(value) = val {
                style.padding[i * 2] =
                    floor_layout_unit(value.resolve(Some(containing_width)).max(0.));
            }
        }
        if style.display == Display::None {
            self.box_rects.insert(id, zero_rect());
            return BlockResult::empty();
        }
        if style.display == Display::Contents {
            self.box_rects.insert(id, zero_rect());
            return BlockResult::empty();
        }
        if style.writing_mode == WritingMode::HorizontalTb {
            self.prepare_size_keywords(id);
        }

        // 若本块建立了正交竖排流（水平父级中的 vertical-rl / vertical-lr 容器），建立独立竖排 BFC 排版。
        if style.writing_mode != WritingMode::HorizontalTb {
            let result =
                self.layout_orthogonal_vertical_block(id, avail_x, avail_y, &style, is_bfc_root);
            // 正交子盒在水平方向也须按父级的行内起始边对齐。
            if !is_bfc_root
                && self
                    .dom
                    .node(id)
                    .parent
                    .and_then(|p| self.styles.get(&p))
                    .is_some_and(|parent| parent.direction == Direction::Rtl)
            {
                let r = self.box_rects[&id];
                let dx = avail_x + containing_width - style.margin[1] - r.width - r.x;
                if dx != 0. {
                    self.shift_subtree_x(id, dx);
                }
            }
            return result;
        }
        if style.table.role == crate::style::TableRole::Table {
            // 表格单元格按默认基线算法排版（kInlineBlock 不传进单元格）。
            let inline_block = std::mem::replace(&mut self.inline_block_baseline, false);
            let result = self.layout_table(id, avail_x, avail_y, containing_width, is_bfc_root);
            self.inline_block_baseline = inline_block;
            return result;
        }
        if style.grid.active || matches!(style.display, Display::Flex | Display::InlineFlex) {
            // Blink `BlockLayoutAlgorithm::PropagateBaselineFromBlockChild`：求行内块基线
            // （kInlineBlock）时，块流容器从子盒取的「末基线」是子盒的行内基线——块容器取末基线，
            // 弹性 / 网格容器取首基线（`PhysicalBoxFragment::UseLastBaselineForInlineBaseline`
            // 只对块容器为真）。项目按默认基线算法排版。
            let inline_block = std::mem::replace(&mut self.inline_block_baseline, false);
            let mut result =
                self.layout_flex_container(id, avail_x, avail_y, containing_width, is_bfc_root);
            self.inline_block_baseline = inline_block;
            if inline_block {
                result.last_baseline = result.first_baseline;
            }
            return result;
        }

        let [mt, _, mb, _] = style.margin;
        let [pt, pr, pb, pl] = style.padding;
        let [bt, br, bb, bl] = style.border_width;
        let vp = bt + bb + pt + pb;

        // `<svg>` 等替换元素按固有/指定尺寸排版，不对内部图形子元素做 HTML 流排版。
        if crate::images::is_replaced(self.dom.tag_name(id)) {
            let (content_w, content_h) = self.replaced_content_size(id, &style, containing_width);
            let border_w = content_w + bl + br + pl + pr;
            let border_h = snap_layout_unit(content_h + vp);
            let (_, eff_ml, _) = self.resolve_block_width_and_margins(id, &style, containing_width);
            let box_x = avail_x + eff_ml;
            let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
            let rect = Rect {
                x: snap_layout_unit(box_x),
                y: snap_layout_unit(box_y),
                width: snap_layout_unit(border_w),
                height: border_h,
            };
            self.box_rects.insert(id, rect);

            return BlockResult {
                border_height: border_h,
                margin_top: MarginStrut::from_margin(mt),
                margin_bottom: MarginStrut::from_margin(mb),
                collapsed_through: false,
                first_baseline: None,
                last_baseline: None,
            };
        }

        // 内在宽度使用内容盒度量，边框和内边距只在最终边框盒中加一次。
        if style.width_max_content {
            let hp = pl + pr + bl + br;
            let max_width = self.intrinsic_widths(id).1;
            style.width = LengthOrAuto::Px(
                max_width
                    + if style.box_sizing == BoxSizing::BorderBox {
                        hp
                    } else {
                        0.
                    },
            );
        }
        // aspect-ratio：width 为 auto 时可由确定高度反推，或被转移的 min/max 约束。
        self.aspect_resolve_block_width(id, &mut style, containing_width);
        let (content_width, eff_ml, eff_mr) =
            self.resolve_block_width_and_margins(id, &style, containing_width);
        let border_width = content_width + bl + br + pl + pr;
        // 滚动条与 scrollbar-gutter 占用边框与内边距之间的空间，从内容盒中扣除。
        let scrollbar = self.scrollbar_strut(id, &style);
        let content_width = (content_width - scrollbar[1] - scrollbar[3]).max(0.);

        // RTL 容器里没有 auto 外边距的块盒过度约束时忽略行内结束侧（左）外边距，盒子贴行内起始
        // 侧（右）摆放（CSS 2.1 §10.3.3；Blink `ResolveInlineMargins`）。这对显式宽度与
        // fit-content（表单控件不拉伸、max-width 收缩）都成立；拉伸的 auto 宽度结果与靠左相同。
        let parent_dir = self
            .dom
            .node(id)
            .parent
            .and_then(|p| self.styles.get(&p))
            .map_or(style.direction, |s| s.direction);
        let box_x = if !is_bfc_root
            && parent_dir == Direction::Rtl
            && !style.margin_auto[1]
            && !style.margin_auto[3]
        {
            avail_x + (containing_width - border_width - eff_mr)
        } else {
            avail_x + eff_ml
        };

        // 表格单元格自身的块布局不看 CSS 块尺寸属性（Blink `ComputeMinimumRowBlockSize`：
        // 「Cell's block layout ignores CSS block size properties」；测量时约束空间的
        // `is_initial_block_size_indefinite` 使 `ComputeBlockSizeForFragment` 直接取内在块尺寸）。
        // 指定高度只经 `cell_block_size` 参与行高，内容按内在高度对齐。
        let is_table_cell = style.is_in_flow_table_cell();
        let explicit_height = match self.height_override.get(&id).copied() {
            Some(ov) => Some(ov),
            None if is_table_cell => None,
            None => self
                .resolve_length_raw(style.height, self.containing_block_definite_height(id))
                .map(|v| Self::to_content_size(v, vp, style.box_sizing))
                // 表单控件 height: auto 时取控件的默认内容高度。
                .or_else(|| self.control_block_size(id, &style)),
        };
        // CSS 2.1 §8.3.1：只有解析为正值的 min-height 才使盒子不能穿透、末子外边距不与本盒折叠；
        // `min-height: 0` 与不确定百分比都等同 auto。
        let has_min_h = self
            .resolve_min_size_content(
                style.min_height,
                self.containing_block_definite_height(id),
                vp,
                style.box_sizing,
                None,
            )
            .is_some_and(|m| m > 0.);
        let no_top_edge = pt == 0.0 && bt == 0.0;
        let no_bottom_edge = pb == 0.0 && bb == 0.0;
        // CSS Multi-column Layout 1 §2：即使只容得下一栏，内外边距也不穿过列盒折叠。
        let multicol = style.columns.active();
        // CSS Overflow：可滚动的值建立独立格式化上下文；clip 单独使用时仍折叠。
        let scroll_container = [style.overflow_x, style.overflow_y].iter().any(|v| {
            use crate::style::Overflow;
            matches!(v, Overflow::Auto | Overflow::Hidden | Overflow::Scroll)
        });
        // 建立独立块格式化上下文（`display: flow-root`、layout / paint 包含等，见
        // `finish_overflow_extras`）的盒与子盒之间不折叠外边距（Blink `IsNewFormattingContext`）。
        // `establishes_independent_fc` 已含 `flow_root`。
        let independent = self.establishes_independent_fc(id);
        let flow_root = style.flow_root;
        let has_top_barrier =
            is_bfc_root || independent || multicol || scroll_container || !no_top_edge;
        // 末子元素下外边距只在本盒 `height: auto`（且无 min-height 撑高）时与本盒下外边距折叠。
        let has_bottom_barrier = is_bfc_root
            || independent
            || multicol
            || scroll_container
            || flow_root
            || !no_bottom_edge
            || explicit_height.is_some()
            || has_min_h;

        let content_x = box_x + bl + pl + scrollbar[3];

        let saved_container_w = self.container_inline_width;
        if style.container_inline_size {
            self.container_inline_width = content_width;
        }

        // 非定位内容的包含块是列盒。此处只切换排版的起点和可用宽度，外框和查询容器仍取全宽。
        let mut column_available = 0.;
        let (content_x, content_width) = if multicol {
            let inner = (snap_layout_unit(border_width)
                - floor_layout_unit(pl)
                - floor_layout_unit(pr)
                - bl
                - br)
                .max(0.);
            column_available = inner;
            let width = style.columns.inline_size(inner, style.font_size);
            let offset = if style.direction == Direction::Rtl {
                inner - width
            } else {
                0.
            };
            (
                snap_layout_unit(box_x) + bl + floor_layout_unit(pl) + offset,
                width,
            )
        } else {
            (content_x, content_width)
        };

        let is_details = self.dom.tag_name(id) == Some("details");
        let is_fieldset = self.is_fieldset_container(id);
        let mut legend_size = 0.;
        let is_button =
            self.dom.tag_name(id) == Some("button") || crate::style::forms::centers_content(&style);
        let raw_children = self.dom.node(id).children.clone();
        let children = self.flatten_display_contents(&raw_children);

        let flow = if is_fieldset {
            let frame = fieldset_layout::FieldsetFrame {
                box_x,
                border_width,
                content_x,
                content_width,
                avail_y,
                is_bfc_root,
            };
            let (flow, legend) = self.layout_fieldset_children(id, &style, &children, &frame);
            legend_size = legend;
            flow
        } else if is_details {
            self.layout_details_children(
                id,
                &raw_children,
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
            let joins = self.floats_joining_inline(&children);
            let has_block_child = children
                .iter()
                .enumerate()
                .any(|(i, &c)| self.is_block_level(c) && !joins[i]);
            // 顺序填充、定高的分栏：交给块流 / 行内排版当前栏的高度（不可拆分浮动断在栏前）。
            let column_height = (style.columns.sequential()
                && style.writing_mode == WritingMode::HorizontalTb
                && !matches!(style.height, LengthOrAuto::Auto))
            .then_some(explicit_height)
            .flatten()
            .filter(|h| *h > 0.);
            if has_block_child {
                self.pending_column_height = column_height;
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
                let marker_w = self.inside_marker_width(id);
                let saved_frag = column_height.map(|height| {
                    let align_lines = self.contains_float(id);
                    if align_lines {
                        self.tracks.aligned.insert(id);
                    }
                    self.fragmentainer.replace(floats::Fragmentainer {
                        top: content_y,
                        height,
                        align_lines,
                    })
                });
                let r = self.layout_inline_children_with_marker(
                    id,
                    &children,
                    content_x,
                    content_y,
                    content_width,
                    marker_w,
                );
                if let Some(saved) = saved_frag {
                    self.fragmentainer = saved;
                }
                FlowResult {
                    box_y,
                    content_height: r.height,
                    margin_top: MarginStrut::from_margin(mt),
                    margin_bottom: MarginStrut::from_margin(mb),
                    end_strut: MarginStrut::default(),
                    content_collapsible: r.line_count == 0,
                    first_baseline: r.first_baseline,
                    last_baseline: r.last_baseline,
                }
            }
        };

        self.container_inline_width = saved_container_w;

        // 文本框的内部编辑区可编辑，Blink 对它 `SetHasLineIfEmpty`：没有内容时仍按一行空行排版，
        // 高度取行高、基线取该空行的基线（`InlineNode` 为空时的 `LineHeight` 与字体基线）。
        // 弹性容器（number 的装饰容器）从这里取首项目基线，而不是按项目边框盒底合成。
        let mut flow = flow;
        if flow.last_baseline.is_none() && flow.content_height == 0.0 && self.has_line_if_empty(id)
        {
            let lh = self.resolve_line_height(&style);
            let metrics = self.resolve_font_metrics(&style);
            let half_leading = floor_layout_unit((lh - metrics.ascent - metrics.descent) / 2.);
            let baseline = flow.box_y + bt + pt + half_leading + metrics.ascent;
            flow.content_height = lh;
            flow.content_collapsible = false;
            flow.first_baseline = Some(baseline);
            flow.last_baseline = Some(baseline);
        }
        self.intrinsic_content_heights
            .insert(id, flow.content_height);

        // aspect-ratio（CSS Sizing 4 §5）：高度为 auto 时由整个盒的宽度换算（多栏时不取列宽）；
        // min-height: auto 的自动最小尺寸让可见溢出的内容继续撑高盒子。
        let ratio_height =
            self.aspect_auto_block_size(id, &style, border_width, flow.content_height);
        let fixed_height = explicit_height.or(ratio_height);
        let mut raw_content_h = fixed_height.unwrap_or_else(|| {
            // quirks：`height: auto` 的 html / body 至少填满可用块尺寸（quirky_sizing.rs）。
            self.quirky_fill_viewport_content_height(
                id,
                flow.content_height,
                vp,
                is_bfc_root,
                flow.box_y,
                avail_y,
                flow.margin_bottom,
            )
        });
        // CSS Multi-column Layout 1 §7.1：`column-fill: balance`，或块向尺寸不受限时，
        // 按列平衡求栏高；自动高度的多栏容器取平衡后的栏高。碎片化阶段按同一栏高切栏。
        if multicol && self.tracks.enabled && style.columns.balances(fixed_height.is_none()) {
            let top = flow.box_y + bt + pt;
            let cap = fixed_height.unwrap_or_else(|| {
                self.resolve_max_size_content(style.max_height, None, vp, style.box_sizing, None)
                    .unwrap_or(f64::INFINITY)
            });
            let height = self.balance_columns(
                id,
                WritingMode::HorizontalTb,
                column_available,
                top,
                top + flow.content_height,
                cap,
            );
            self.tracks.balanced.insert(id, height);
            if fixed_height.is_none() {
                raw_content_h = height;
            }
        }
        // min / max-height 的百分比按包含块的确定块尺寸解析（Blink `ComputeMinMaxBlockSizes`
        // 经 `ResolveMinBlockLength` / `ResolveMaxBlockLength` 取 `PercentageResolutionBlockSize`），
        // 不确定时按 auto / none。单元格自身排版不读块尺寸属性（Blink
        // `ComputeMinimumRowBlockSize`：指定值只参与行高）。
        // FieldsetLayoutAlgorithm：legend 占去的块起始空间不受显式高度压缩，边框盒至少容下它。
        let resolved_content_h = if is_table_cell {
            raw_content_h
        } else {
            self.clamp_content_height(
                raw_content_h,
                &style,
                self.containing_block_definite_height(id),
                vp,
            )
        }
        .max(legend_size);

        // 本盒块轴结束侧：边框隔断；显式或受限高度在流内内容之后留下的内容区余量、
        // 以及结束侧内边距，都并入留给后继兄弟的注解空白。内容溢出内容区时余量为负，
        // 抵扣末行留下的空白但不低于零。
        self.horizontal_annotation_end = if multicol || scroll_container || bb > 0.0 {
            0.0
        } else {
            block_end_annotation_space(
                self.horizontal_annotation_end,
                resolved_content_h - flow.content_height,
                pb,
                bt + pt,
            )
        };

        // HTML Living Standard §15.5.4 / Blink `LayoutButton`：`<button>` 内部流内容在内容区垂直居中。
        let mut first_baseline = flow.first_baseline;
        let mut last_baseline = flow.last_baseline;
        if is_button && resolved_content_h > flow.content_height + 1e-9 {
            let dy = (resolved_content_h - flow.content_height) / 2.0;
            self.shift_nodes_y(&children, dy);
            first_baseline = first_baseline.map(|b| b + dy);
            if let Some(ref mut b) = last_baseline {
                *b += dy;
            }
        }

        // 自动高度把横向滚动条计入边框盒；显式高度时滚动条占用内容盒。
        let scrollbar_block = if explicit_height.is_none() {
            scrollbar[0] + scrollbar[2]
        } else {
            0.
        };
        let border_height = snap_layout_unit(resolved_content_h + vp + scrollbar_block);
        let rect = Rect {
            x: snap_layout_unit(box_x),
            y: snap_layout_unit(flow.box_y),
            width: snap_layout_unit(border_width),
            height: border_height,
        };
        // 流内布局仍按匿名块的完整高度推进，绘制和导出才改用实际片段并集。
        if style.display == Display::Inline
            && children.iter().any(|&c| self.is_block_level(c))
            && children.iter().any(|&c| {
                self.participates_in_flow(c) && !self.is_block_level(c) && !self.is_empty_inline(c)
            })
        {
            self.split_inlines.insert(id);
        }
        self.box_rects.insert(id, rect);
        // 只包着块的行内盒（块包在行内）：Blink 在块前后各有一行放起始 / 结束标签，
        // 两行都是空行（没有行高），`getClientRects()` 为「块起点的零尺寸段、块、块终点的零尺寸段」。
        if style.display == Display::Inline
            && style.writing_mode == crate::style::WritingMode::HorizontalTb
            && !crate::images::is_replaced(self.dom.tag_name(id))
            && !self.split_inlines.contains(&id)
        {
            let flow_children: Vec<NodeId> = children
                .iter()
                .copied()
                .filter(|&c| self.participates_in_flow(c) && !self.is_empty_inline(c))
                .collect();
            if !flow_children.is_empty() && flow_children.iter().all(|&c| self.is_block_level(c)) {
                let empty_line = |y: f64| Rect {
                    x: rect.x,
                    y,
                    width: 0.,
                    height: 0.,
                };
                // 结束标签所在的空行跟在末个块的外边距之后（块的下外边距与空行穿透折叠，
                // 空行位置取「假设有下边框」时的上边框边，CSS 2.1 §8.3.1）。
                let end_y = flow_children
                    .last()
                    .and_then(|last| self.box_rects.get(last))
                    .map_or(rect.y + rect.height, |last| {
                        snap_layout_unit(last.y + last.height + flow.end_strut.value())
                    });
                self.tracks
                    .fragments
                    .insert(id, vec![empty_line(rect.y), rect, empty_line(end_y)]);
            }
        }

        if style.display == Display::ListItem
            && style.list_style_position == ListStylePosition::Outside
        {
            if let Some(baseline) = first_baseline {
                self.marker_edges
                    .insert(id, (0., baseline - flow.box_y - bt - pt));
            }
        }
        let collapsed_through = !is_bfc_root
            && !independent
            && !multicol
            && !scroll_container
            && !is_button
            && !is_details
            && !is_fieldset
            && no_top_edge
            && no_bottom_edge
            && explicit_height.is_none_or(|h| h == 0.0)
            && !has_min_h
            // quirks 下填满视口的空 body 有块尺寸，不再穿透折叠。
            && resolved_content_h == 0.0
            && flow.content_collapsible;

        BlockResult {
            border_height,
            margin_top: flow.margin_top,
            margin_bottom: flow.margin_bottom,
            collapsed_through,
            first_baseline: first_baseline.map(|b| b - flow.box_y),
            last_baseline: last_baseline.map(|b| b - flow.box_y),
        }
    }

    /// HTML Living Standard §15.3.4 & CSS Containment 2 §4.2（`::details-content`）双槽排版：
    /// 槽 1 为首个直接子 `<summary>`（缺失时合成单行 UA 默认 summary 占位）；
    /// 槽 2 为其余子节点组成的 `::details-content` 块盒：
    /// - `open` 时正常参与块流与外边距折叠；
    /// - 未 `open` 时按 `content-visibility: hidden`（尺寸/布局隔离，高 0、不外露外边距、不入显示列表），
    ///   但仍执行强制布局以写入后代 `box_rects` / `text_clusters`，对齐 Chromium `getBoundingClientRect()`。
    #[allow(clippy::too_many_arguments)]
    fn layout_details_children(
        &mut self,
        details_id: NodeId,
        raw_children: &[NodeId],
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
        let is_open = self.dom.attr(details_id, "open").is_some();
        let first_summary = raw_children
            .iter()
            .copied()
            .find(|&c| self.dom.tag_name(c) == Some("summary"));
        let rest_raw: Vec<NodeId> = raw_children
            .iter()
            .copied()
            .filter(|&c| Some(c) != first_summary)
            .collect();
        let rest_children = self.flatten_display_contents(&rest_raw);
        // 双槽内容不参与兄弟之间的注解空白传递，首行只借用祖先外边距。
        self.horizontal_annotation_space = 0.0;

        let temp_origin_y = avail_y + top_inset;
        let mut strut = MarginStrut::default();
        let mut top_strut = MarginStrut::default();
        let mut leading = true;
        let mut cursor: f64 = 0.0;
        let mut first_baseline_rel: Option<f64> = None;
        let mut last_baseline_rel: Option<f64> = None;
        let mut placed_nodes: Vec<NodeId> = Vec::new();

        // 槽 1：summary 槽（首个直接子 `<summary>`，或缺失时的 UA 默认单行 summary）。
        if let Some(sum_id) = first_summary {
            let sum_display = self.style(sum_id).display;
            if sum_display == Display::None {
                self.box_rects.insert(sum_id, zero_rect());
            } else {
                let start_guess = temp_origin_y + cursor;
                let (res, actual_top) = if self.is_block_level(sum_id) {
                    let r = self.layout_block(sum_id, content_x, start_guess, content_width, false);
                    let top = self.box_rects[&sum_id].y;
                    (r, top)
                } else {
                    let r = self.layout_anonymous_block(
                        details_id,
                        &[sum_id],
                        content_x,
                        start_guess,
                        content_width,
                    );
                    (r, start_guess)
                };
                let pending = strut.joined(res.margin_top);
                let rel_y = if res.collapsed_through {
                    let y = if leading && !has_top_barrier {
                        0.0
                    } else {
                        cursor + pending.value()
                    };
                    strut = pending.joined(res.margin_bottom);
                    y
                } else {
                    let y = if leading && !has_top_barrier {
                        top_strut = pending;
                        0.0
                    } else {
                        cursor + pending.value()
                    };
                    cursor = y + res.border_height;
                    strut = res.margin_bottom;
                    leading = false;
                    first_baseline_rel =
                        first_baseline_rel.or_else(|| res.first_baseline.map(|b| y + b));
                    if let Some(b) = res.last_baseline {
                        last_baseline_rel = Some(y + b);
                    }
                    y
                };
                let dy = temp_origin_y + rel_y - actual_top;
                if dy.abs() > 1e-9 {
                    self.shift_nodes_y(&[sum_id], dy);
                }
                placed_nodes.push(sum_id);
            }
        } else {
            // 无 `<summary>` 时 UA 生成默认 "Details" 单行块（高 = 正常行高）。
            let ua_sum_h = self.resolve_line_height(self.style(details_id));
            cursor = snap_layout_unit(ua_sum_h);
            leading = false;
        }

        // 槽 2：`::details-content` 槽。
        if is_open {
            // 展开态：`display: block; content-visibility: visible`，外边距自由穿透折叠。
            let has_block = rest_children.iter().any(|&c| self.is_block_level(c));
            let entries = if has_block {
                self.flow_entries(&rest_children)
            } else if !rest_children.is_empty() {
                vec![FlowEntry::Anonymous(rest_children.clone())]
            } else {
                Vec::new()
            };
            for entry in entries {
                let start_guess = temp_origin_y + cursor;
                let (res, actual_top, nodes) = match entry {
                    FlowEntry::Block(child) => {
                        let r =
                            self.layout_block(child, content_x, start_guess, content_width, false);
                        let top = self.box_rects[&child].y;
                        (r, top, vec![child])
                    }
                    FlowEntry::Anonymous(nodes) => {
                        let r = self.layout_anonymous_block(
                            details_id,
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
                    let y = if leading && !has_top_barrier {
                        0.0
                    } else {
                        cursor + pending.value()
                    };
                    strut = pending.joined(res.margin_bottom);
                    y
                } else {
                    let y = if leading && !has_top_barrier {
                        top_strut = pending;
                        0.0
                    } else {
                        cursor + pending.value()
                    };
                    cursor = y + res.border_height;
                    strut = res.margin_bottom;
                    leading = false;
                    first_baseline_rel =
                        first_baseline_rel.or_else(|| res.first_baseline.map(|b| y + b));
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
        } else {
            // 折叠态：`::details-content` 为 `content-visibility: hidden`（建立 BFC 与 size containment）。
            // 它吸收前驱 summary 的下外边距、自身高 0、不可穿透，并对后代执行离屏强制布局（不绘入显示列表）。
            let slot_rel_y = if leading && !has_top_barrier {
                top_strut = strut;
                0.0
            } else {
                cursor + strut.value()
            };
            cursor = slot_rel_y;
            strut = MarginStrut::default();
            leading = false;

            if !rest_children.is_empty() {
                let saved_dl_len = self.display_items.len();
                let saved_floats = self.exclusions.len();
                let slot_y = temp_origin_y + slot_rel_y;
                let has_block = rest_children.iter().any(|&c| self.is_block_level(c));
                if has_block {
                    let _ = self.layout_block_children(
                        details_id,
                        &rest_children,
                        slot_y,
                        content_x,
                        content_width,
                        0.0,
                        0.0,
                        0.0,
                        true,
                        true,
                        true,
                    );
                } else {
                    let _ = self.layout_inline_children(
                        details_id,
                        &rest_children,
                        content_x,
                        slot_y,
                        content_width,
                    );
                }
                self.tracks.rollback(saved_dl_len);
                self.display_items.truncate(saved_dl_len);
                self.exclusions.truncate(saved_floats);
                placed_nodes.extend(rest_children);
            }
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
            end_strut: if leading {
                MarginStrut::default()
            } else {
                strut
            },
            content_collapsible: leading,
            first_baseline: first_baseline_rel.map(|b| box_y + top_inset + b),
            last_baseline: last_baseline_rel.map(|b| box_y + top_inset + b),
        }
    }

    /// 把子节点切分成流内条目：块级子元素各占一条，其余相邻内容合成匿名块盒。
    /// 生成盒的浮动（`float` 非 none 且不是 display: none / contents）。
    fn is_float_box(&self, id: NodeId) -> bool {
        matches!(self.dom.node(id).kind, NodeKind::Element { .. })
            && !self.is_out_of_flow(id)
            && self.style(id).float != FloatSide::None
            && !matches!(self.style(id).display, Display::None | Display::Contents)
    }

    /// 各子节点是否为并入行内内容的浮动（Blink `LayoutBlockFlow::GetInlineRun`）：
    /// 被流内块级盒隔开的每一段「行内内容 + 浮动」里，只要有真正参与排版的行内内容，
    /// 整段（连同其中的浮动）就是一个匿名块，浮动成为行内格式化上下文里的浮动；
    /// 只有浮动的段不包进匿名块，浮动仍按块级处理。
    fn floats_joining_inline(&self, children: &[NodeId]) -> Vec<bool> {
        let mut out = vec![false; children.len()];
        let mut run_start = 0;
        for i in 0..=children.len() {
            let boundary = children
                .get(i)
                .is_none_or(|&c| self.is_block_level(c) && !self.is_float_box(c));
            if !boundary {
                continue;
            }
            let run = &children[run_start..i];
            let has_inline = run.iter().any(|&c| {
                !self.is_float_box(c) && !self.is_block_level(c) && self.participates_in_flow(c)
            });
            if has_inline {
                for (j, &c) in run.iter().enumerate() {
                    out[run_start + j] = self.is_float_box(c);
                }
            }
            run_start = i + 1;
        }
        out
    }

    fn flow_entries(&self, children: &[NodeId]) -> Vec<FlowEntry> {
        let mut entries: Vec<FlowEntry> = Vec::new();
        let mut run: Vec<NodeId> = Vec::new();
        let joins = self.floats_joining_inline(children);
        for (i, &c) in children.iter().enumerate() {
            if self.is_block_level(c) && !joins[i] {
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
    /// （相邻兄弟、父与首/末子、空块穿透），并按 CSS 2.1 §9.5 放置浮动、处理 `clear`
    /// 与新格式化上下文的浮动避让（排除区见 floats.rs）。
    ///
    /// 坐标一致性：外边距折叠的结果要等内容排完才知道，所以内容先排在临时原点、事后平移。
    /// BFC 里没有浮动时平移不影响结果；有浮动时，行盒与浮动必须在同一坐标下求交，于是
    /// - 本盒按预估的外边距把内容排在最终位置附近；首个内容落定后本盒的折叠外边距与预估不同、
    ///   且本盒之前已有的浮动会与平移后的内容相交时，按实际值重排本盒（Blink 在 BFC 块向偏移
    ///   解析后重新排版的对应做法）；
    /// - 每个条目按预期的折叠结果排版，事后平移量非零且会与此前的浮动错位时，在最终位置重排。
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
        let (flow_guess, restarts) = self.flow_guess.take().unwrap_or((0., 0));
        let outer_floats = self.exclusions.len();
        let entry_checkpoint = self.flow_checkpoint();
        let self_top = MarginStrut::from_margin(self_mt);
        let self_bottom = MarginStrut::from_margin(self_mb);
        // 本盒外边距的预估。BFC 根不带外边距；之前没有浮动时沿用 0（事后平移不影响结果）。
        let guess = if is_bfc_root || outer_floats == 0 {
            0.
        } else if restarts > 0 {
            flow_guess
        } else {
            self_mt
        };
        // 先在临时原点排版，最后再整体平移到本盒最终的内容区顶边。
        let temp_origin_y = avail_y + guess + top_inset;
        // 分栏容器交来的栏高：以临时原点为长条顶边（事后平移不改变相对位置）。
        let column_height = self.pending_column_height.take();
        let saved_fragmentainer = column_height.map(|height| {
            let align_lines = self.contains_float(container_id);
            if align_lines {
                self.tracks.aligned.insert(container_id);
            }
            self.fragmentainer.replace(floats::Fragmentainer {
                top: temp_origin_y,
                height,
                align_lines,
            })
        });
        let mut strut = MarginStrut::default();
        let mut top_strut = MarginStrut::default();
        let mut leading = true;
        let mut cursor: f64 = 0.0;
        let mut first_baseline_rel: Option<f64> = None;
        let mut last_baseline_rel: Option<f64> = None;
        let mut placed_nodes: Vec<NodeId> = Vec::new();
        // 最后放下的是带清除间隙的穿透空块：它的外边距不再与本盒的下外边距折叠（CSS 2.1 §8.3.1）。
        let mut cleared_through_last = false;

        let mut entries = self.flow_entries(children);
        let mut pending_marker = self.inside_marker_width(container_id);
        if pending_marker.is_some() && !matches!(entries.first(), Some(FlowEntry::Anonymous(_))) {
            entries.insert(0, FlowEntry::Anonymous(Vec::new()));
        }

        for entry in entries {
            // 分页接续排版的窗口末端：其后的兄弟属于后面的页，本段不排（page_reflow.rs）。
            if self.reflow_cuts(container_id, &entry) {
                break;
            }
            let (mut child_x, mut child_width) = (content_x, content_width);
            // 清除间隙或浮动避让把边框盒顶固定在的位置（相对临时原点）。此时上方的外边距
            // 不再与该子盒折叠。
            let mut forced_rel: Option<f64> = None;
            let child_mt = match &entry {
                FlowEntry::Block(child) => self.style(*child).margin[0],
                FlowEntry::Anonymous(_) => 0.0,
            };
            let collapses_with_self = leading && !has_top_barrier;
            if let FlowEntry::Block(child) = entry {
                let (float, clear) = {
                    let style = self.style(child);
                    (style.float, style.clear)
                };
                if float != FloatSide::None {
                    // 浮动脱离普通流；保留在平移列表中，跟随容器最终的外边距折叠结果。
                    let y = if collapses_with_self {
                        0.
                    } else {
                        cursor + strut.value()
                    };
                    let top = temp_origin_y + y;
                    // ::first-letter 的首字下沉盒按 Blink initial letter 算法放置，登记在本 BFC 的
                    // 排除区里（initial_letter.rs）；不适用时按普通浮动放置。
                    if !(self.style(child).initial_letter().is_some()
                        && self.place_initial_letter(
                            child,
                            container_id,
                            content_x,
                            content_width,
                            top,
                        ))
                    {
                        self.place_float(child, content_x, content_width, top);
                    }
                    placed_nodes.push(child);
                    continue;
                }
                let child_strut = MarginStrut::from_margin(child_mt);
                // 子盒边框盒顶的假设位置（不考虑清除）。与本盒外边距折叠时，本盒内容顶还会随
                // 该子盒的外边距移动：本盒内已放的浮动随本盒一起移动，之前已有的浮动不动。
                let (hyp_outer, hyp_inner, hyp_rel, shift) = if collapses_with_self {
                    let settled = self_top.joined(strut).value();
                    let with_child = self_top.joined(strut).joined(child_strut).value();
                    (
                        temp_origin_y - guess + with_child,
                        temp_origin_y,
                        with_child - settled,
                        settled - guess,
                    )
                } else {
                    let y = cursor + strut.joined(child_strut).value();
                    (temp_origin_y + y, temp_origin_y + y, y, 0.)
                };
                // CSS 2.1 §9.5.2：假设位置高于被清除浮动的底边时产生清除间隙，边框盒顶
                // 放在那些浮动外边距盒的最低底边。
                let n = self.exclusions.len();
                let clear_outer = self
                    .exclusions
                    .clearance_in(clear, 0..outer_floats)
                    .filter(|&c| c > hyp_outer + FLOW_EPS);
                let clear_inner = self
                    .exclusions
                    .clearance_in(clear, outer_floats..n)
                    .filter(|&c| c > hyp_inner + FLOW_EPS);
                if clear_outer.is_some() || clear_inner.is_some() {
                    let mut rel = hyp_rel;
                    if let Some(c) = clear_outer {
                        rel = rel.max(c - temp_origin_y - shift);
                    }
                    if let Some(c) = clear_inner {
                        rel = rel.max(c - temp_origin_y);
                    }
                    forced_rel = Some(rel);
                }
                // CSS 2.1 §9.5：建立独立格式化上下文的普通流块，其边框盒不能与浮动的外边距盒重叠。
                if self.establishes_independent_fc(child) && !self.exclusions.is_empty() {
                    let frame = if outer_floats > 0 { shift } else { 0. };
                    let top = match forced_rel {
                        Some(r) => temp_origin_y + r + frame,
                        None if outer_floats > 0 => hyp_outer,
                        None => hyp_inner,
                    };
                    let (x, width, pushed) =
                        self.place_beside_floats(child, content_x, content_width, top);
                    child_x = x;
                    child_width = width;
                    if let Some(t) = pushed {
                        forced_rel = Some(t - temp_origin_y - frame);
                    }
                }
            }
            // 前一兄弟留下的块轴结束侧空白加上二者之间的折叠外边距，供本条目自身的首行
            // 吸收上侧注解溢出。首个条目没有前一兄弟，外层兄弟的空白也不下传到这里；
            // 独立格式化上下文同样不借用外部空白。
            let independent_fc = match &entry {
                FlowEntry::Block(child) => self.establishes_independent_fc(*child),
                FlowEntry::Anonymous(_) => false,
            };
            self.horizontal_annotation_space = if leading || independent_fc {
                0.0
            } else {
                self.horizontal_annotation_end
                    + strut
                        .joined(MarginStrut::from_margin(child_mt))
                        .value()
                        .max(0.0)
            };
            let prev_annot_end = std::mem::take(&mut self.horizontal_annotation_end);
            let anonymous = matches!(entry, FlowEntry::Anonymous(_));
            self.anonymous_after_sibling = anonymous && !leading;
            // 首字下沉的块向下移只交给紧随其后的行内内容（initial_letter.rs）；先取到这里，
            // 本条目重排时再次交给它，其余条目不受影响。
            let letter = std::mem::take(&mut self.lines.initial_letter);
            // 排版起点：有浮动时按预期的最终位置排（行盒要在那里与浮动求交）；
            // 没有浮动时沿用临时位置，事后平移。
            let start_guess = match forced_rel {
                Some(r) => temp_origin_y + r - child_mt,
                None if self.exclusions.is_empty() => temp_origin_y + cursor,
                None if collapses_with_self => temp_origin_y - child_mt,
                None => {
                    temp_origin_y
                        + cursor
                        + strut.joined(MarginStrut::from_margin(child_mt)).value()
                        - child_mt
                }
            };
            let marker = if anonymous {
                pending_marker.take()
            } else {
                None
            };
            // 分页接续排版：完全在断点记号之前、与位置无关的兄弟块按同一视口下记下的排版摘要
            // 推进块流，不再排版（page_reflow.rs）。摘要的适用条件见 `reflow_slot`。
            let slot = if forced_rel.is_none() && marker.is_none() {
                let floats_above = self.exclusions.is_empty()
                    || (!collapses_with_self
                        && !independent_fc
                        && self.exclusions.max_bottom().is_none_or(|bottom| {
                            bottom
                                <= temp_origin_y
                                    + cursor
                                    + strut
                                        .joined(MarginStrut::from_margin(child_mt))
                                        .value()
                                        .min(0.)
                        }));
                self.reflow_slot(container_id, &entry, child_width, floats_above)
            } else {
                None
            };
            let replayed = slot.as_ref().and_then(|s| self.reflow_replay(s));
            let (res, rel_y, actual_top, nodes) = if let Some(summary) = replayed {
                // 按摘要推进：没有要平移或登记的几何，其余与排版后的处理相同。
                self.horizontal_annotation_end = summary.annotation_end;
                self.anonymous_after_sibling = summary.after_sibling;
                let res = summary.result;
                let rel_y = entry_rel_y(
                    forced_rel,
                    collapses_with_self,
                    cursor,
                    strut.joined(res.margin_top),
                );
                (res, rel_y, temp_origin_y + rel_y, Vec::new())
            } else {
                self.reflow_prepare(&entry);
                let checkpoint = self.flow_checkpoint();
                let floats_before = self.exclusions.len();
                let (mut res, mut actual_top) = self.layout_flow_entry(
                    container_id,
                    &entry,
                    child_x,
                    start_guess,
                    child_width,
                    (marker, letter),
                );
                let mut rel_y = entry_rel_y(
                    forced_rel,
                    collapses_with_self,
                    cursor,
                    strut.joined(res.margin_top),
                );
                let dy = temp_origin_y + rel_y - actual_top;
                let mut relaid = false;
                if dy.abs() > FLOW_EPS
                    && self
                        .exclusions
                        .reaches_below(floats_before, actual_top.min(actual_top + dy))
                {
                    // 事后平移会让已排的行盒与此前的浮动错位：在最终位置重排一次。
                    self.restore_flow(checkpoint);
                    (res, actual_top) = self.layout_flow_entry(
                        container_id,
                        &entry,
                        child_x,
                        start_guess + dy,
                        child_width,
                        (marker, letter),
                    );
                    rel_y = entry_rel_y(
                        forced_rel,
                        collapses_with_self,
                        cursor,
                        strut.joined(res.margin_top),
                    );
                    relaid = true;
                }
                if let Some(slot) =
                    slot.filter(|_| !relaid && self.exclusions.len() == floats_before)
                {
                    self.reflow_record(slot, &res);
                }
                let nodes = match entry {
                    FlowEntry::Block(child) => vec![child],
                    FlowEntry::Anonymous(nodes) => nodes,
                };
                (res, rel_y, actual_top, nodes)
            };

            // 独立格式化上下文内部的行不向外留下注解空白。空块同样隔断；只含可折叠空白、
            // 不产生行盒的匿名块并不存在，前一兄弟的空白越过它继续传递。
            if independent_fc {
                self.horizontal_annotation_end = 0.0;
            } else if anonymous && res.collapsed_through {
                self.horizontal_annotation_end = prev_annot_end;
            }
            let pending = strut.joined(res.margin_top);
            let was_leading = leading;
            if forced_rel.is_some() {
                // 清除 / 避让：此前与本盒折叠的外边距仍归本盒，子盒边框盒顶固定在 rel_y。
                if collapses_with_self {
                    top_strut = strut;
                }
                if res.collapsed_through {
                    cursor = rel_y;
                    cleared_through_last = true;
                } else {
                    cursor = rel_y + res.border_height;
                    cleared_through_last = false;
                    first_baseline_rel =
                        first_baseline_rel.or_else(|| res.first_baseline.map(|b| rel_y + b));
                    if let Some(b) = res.last_baseline {
                        last_baseline_rel = Some(rel_y + b);
                    }
                }
                strut = res.margin_bottom;
                leading = false;
            } else if res.collapsed_through {
                // 穿透块的位置：假设它有下边框时上边框边应在的位置。
                strut = pending.joined(res.margin_bottom);
            } else {
                if collapses_with_self {
                    // 首个非空子盒的上外边距与本盒上外边距相邻，并入本盒向上传递。
                    top_strut = pending;
                }
                cursor = rel_y + res.border_height;
                strut = res.margin_bottom;
                leading = false;
                cleared_through_last = false;
                first_baseline_rel =
                    first_baseline_rel.or_else(|| res.first_baseline.map(|b| rel_y + b));
                if let Some(b) = res.last_baseline {
                    last_baseline_rel = Some(rel_y + b);
                }
            }
            let dy = temp_origin_y + rel_y - actual_top;
            if dy.abs() > 1e-9 {
                self.shift_nodes_y(&nodes, dy);
            }
            placed_nodes.extend(nodes);

            // 本盒的折叠上外边距在首个内容处落定。与预估不同、且之前已有的浮动会与平移后的
            // 内容相交时，按实际值重排本盒。
            if was_leading && !leading && !is_bfc_root && !has_top_barrier && restarts < 2 {
                let settled = self_top.joined(top_strut).value();
                let shift = settled - guess;
                if outer_floats > 0
                    && shift.abs() > FLOW_EPS
                    && self
                        .exclusions
                        .reaches_below(outer_floats, temp_origin_y.min(temp_origin_y + shift))
                {
                    self.restore_flow(entry_checkpoint);
                    self.flow_guess = Some((settled, restarts + 1));
                    if let Some(saved) = saved_fragmentainer {
                        self.fragmentainer = saved;
                        self.pending_column_height = column_height;
                    }
                    return self.layout_block_children(
                        container_id,
                        children,
                        avail_y,
                        content_x,
                        content_width,
                        self_mt,
                        self_mb,
                        top_inset,
                        has_top_barrier,
                        has_bottom_barrier,
                        is_bfc_root,
                    );
                }
            }
        }

        // 末子的下外边距被本盒结束侧内边距挡在盒内时，同样是后继可借用的空白。
        if has_bottom_barrier && !leading {
            self.horizontal_annotation_end += strut.value().max(0.0);
        }
        // 传入值只属于本层条目，不能残留给外层后续的行内内容。
        self.horizontal_annotation_space = 0.0;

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
            if has_bottom_barrier || cleared_through_last {
                (mt, self_bottom, (cursor + strut.value()).max(0.0))
            } else {
                (mt, self_bottom.joined(strut), cursor)
            }
        };

        // 建立 BFC 的盒子在自动高度中包含本格式化上下文内全部浮动的外边距盒。
        let content_height = if is_bfc_root || self.establishes_independent_fc(container_id) {
            content_height.max(
                self.exclusions
                    .max_bottom()
                    .map_or(0., |bottom| bottom - temp_origin_y),
            )
        } else {
            content_height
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
        if let Some(saved) = saved_fragmentainer {
            self.fragmentainer = saved;
        }

        FlowResult {
            box_y,
            content_height,
            margin_top: eff_mt,
            margin_bottom: eff_mb,
            end_strut: if leading {
                MarginStrut::default()
            } else {
                strut
            },
            content_collapsible: leading && content_height == 0.,
            first_baseline: first_baseline_rel.map(|b| box_y + top_inset + b),
            last_baseline: last_baseline_rel.map(|b| box_y + top_inset + b),
        }
    }

    /// 排版一个流内条目，返回结果与其边框盒（匿名块为行盒）实际的顶边。
    /// `lead`：交给匿名块首行的（列表标记宽度，首字下沉的块向下移）。
    fn layout_flow_entry(
        &mut self,
        container_id: NodeId,
        entry: &FlowEntry,
        x: f64,
        y: f64,
        width: f64,
        (marker, letter): (Option<f64>, Option<f64>),
    ) -> (BlockResult, f64) {
        match entry {
            FlowEntry::Block(child) => {
                let r = self.layout_block(*child, x, y, width, false);
                let top = self.box_rects[child].y;
                (r, top)
            }
            FlowEntry::Anonymous(nodes) => {
                self.lines.initial_letter = letter;
                let r = self.layout_anonymous_block_with_marker(
                    container_id,
                    nodes,
                    x,
                    y,
                    width,
                    marker,
                );
                // 行内内容为空时规划没有取走：作废，不留给后面的条目。
                self.lines.initial_letter = None;
                (r, y)
            }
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
        self.layout_anonymous_block_with_marker(
            container_id,
            nodes,
            content_x,
            top_y,
            content_width,
            None,
        )
    }

    fn layout_anonymous_block_with_marker(
        &mut self,
        container_id: NodeId,
        nodes: &[NodeId],
        content_x: f64,
        top_y: f64,
        content_width: f64,
        marker_width: Option<f64>,
    ) -> BlockResult {
        let r = self.layout_inline_children_with_marker(
            container_id,
            nodes,
            content_x,
            top_y,
            content_width,
            marker_width,
        );
        BlockResult {
            border_height: snap_layout_unit(r.height),
            margin_top: MarginStrut::default(),
            margin_bottom: MarginStrut::default(),
            collapsed_through: r.line_count == 0,
            first_baseline: r.first_baseline.map(|b| b - top_y),
            last_baseline: r.last_baseline.map(|b| b - top_y),
        }
    }

    /// 垂直平移一组兄弟节点（元素整棵子树，或文本节点自身的字素簇矩形）。
    fn shift_nodes_y(&mut self, nodes: &[NodeId], dy: f64) {
        for &n in nodes {
            match self.dom.node(n).kind {
                NodeKind::Element { .. } => self.shift_subtree_y(n, dy),
                NodeKind::Text(_) => {
                    self.display_items.transform(n, 1., 1., 0., dy);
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
                    self.display_items.transform(n, 1., 1., dx, dy);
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

    /// 收集弹性项目：先展平 `display: contents`，每个流内子元素一项（块化），
    /// 连续的非空白文本合成匿名项目，最后按 CSS Flexbox §5.4 `order` 稳定排序。
    fn flex_items(&mut self, children: &[NodeId]) -> Vec<FlexItem> {
        let flat = self.flatten_display_contents(children);
        for &c in &flat {
            if self.dom.tag_name(c).is_some() && self.style(c).display == Display::None {
                self.box_rects.insert(c, zero_rect());
            }
        }
        self.flex_items_from_flat(&flat)
    }

    /// 未被块化时是行内级的流内元素（行内、行内块、行内弹性、ruby）。
    fn is_inline_level_in_flow(&self, id: NodeId) -> bool {
        let s = self.style(id);
        matches!(
            s.display,
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::Ruby
        ) && s.float == crate::style::FloatSide::None
            && !s.position.out_of_flow()
    }

    /// 内在尺寸试算与实际布局必须生成相同的匿名项目，试算不写盒矩形。
    fn flex_items_from_flat(&self, flat: &[NodeId]) -> Vec<FlexItem> {
        let mut out: Vec<FlexItem> = Vec::new();
        let mut run: Vec<NodeId> = Vec::new();
        // `display: -webkit-box` 不块化子元素（Blink `ComputedStyle::BlockifiesChildren` 只认
        // flex / grid 等标准显示类型），行内级子元素与相邻文本一起进入匿名块项目。
        let legacy = flat
            .first()
            .and_then(|&c| self.dom.node(c).parent)
            .is_some_and(|p| self.style(p).overflow_ext.legacy_flex);
        let flush = |run: &mut Vec<NodeId>, out: &mut Vec<FlexItem>, dom: &DomTree| {
            let has_text = run.iter().any(|&n| match &dom.node(n).kind {
                NodeKind::Text(t) => t
                    .chars()
                    .any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')),
                NodeKind::Element { .. } => true,
                _ => false,
            });
            if has_text {
                out.push(FlexItem::new(
                    FlexItemKind::Anonymous(std::mem::take(run)),
                    0,
                ));
            } else {
                run.clear();
            }
        };
        for &c in flat {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } if legacy && self.is_inline_level_in_flow(c) => {
                    run.push(c);
                }
                NodeKind::Element { .. } => {
                    flush(&mut run, &mut out, self.dom);
                    if self.style(c).display != Display::None {
                        let order = self.style(c).order;
                        out.push(FlexItem::new(FlexItemKind::Element(c), order));
                    }
                }
                NodeKind::Text(_) => run.push(c),
                _ => {}
            }
        }
        flush(&mut run, &mut out, self.dom);
        out.sort_by_key(|it| it.order);
        out
    }

    /// CSS Flexbox 1：`flex-direction`、`flex-wrap`、`order`、`flex-grow / shrink / basis`
    /// （§9.7 冻结迭代，含 `box-sizing`、自动最小尺寸、`min/max` 尺寸约束）、`margin: auto`（§8.1）、
    /// `justify-content`、`align-items / align-self`、`align-content: stretch`、`gap`。
    fn layout_flex_container(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        let mut style = self.style(id).clone();
        self.aspect_resolve_block_width(id, &mut style, containing_width);
        let [mt, _, mb, _] = style.margin;
        let [pt, pr, pb, pl] = style.padding;
        let [bt, br, bb, bl] = style.border_width;
        let vp = pt + pb + bt + bb;
        let (content_width, eff_ml, _) =
            self.resolve_block_width_and_margins(id, &style, containing_width);
        // Blink `BorderScrollbarPadding`：滚动条与 `scrollbar-gutter` 位于边框与内边距之间，
        // 弹性 / 网格容器同块容器一样从内容盒中扣除（物理上、右、下、左）。
        let scrollbar = self.scrollbar_strut(id, &style);
        let scrollbar_inline = scrollbar[1] + scrollbar[3];
        let scrollbar_block = scrollbar[0] + scrollbar[2];
        let content_width = (content_width - scrollbar_inline).max(0.);
        let box_x = avail_x + eff_ml;
        let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
        let content_x = box_x + bl + pl + scrollbar[3];
        let content_y = box_y + bt + pt + scrollbar[0];
        // Blink `ComputeDefiniteBlockSize`：height / min-height / max-height 的百分比都以
        // 同一个包含块确定块尺寸为基准，判定只在 containing_block_definite_height 一处
        // （含 quirks 的百分比高度穿透）。指定高度含滚动条占位，项目可用的内容高度要再扣除
        // 横向滚动条。
        let cb_h = self.containing_block_definite_height(id);
        let outer_explicit_height = match self.height_override.get(&id).copied() {
            Some(ov) => Some(ov),
            None => self
                .resolve_length_raw(style.height, cb_h)
                .map(|v| Self::to_content_size(v, vp, style.box_sizing)),
        };
        let explicit_height = outer_explicit_height.map(|h| (h - scrollbar_block).max(0.));
        let min_content_h = self
            .resolve_min_size_content(style.min_height, cb_h, vp, style.box_sizing, None)
            .map(|h| (h - scrollbar_block).max(0.));
        let max_content_h = self
            .resolve_max_size_content(style.max_height, cb_h, vp, style.box_sizing, None)
            .map(|h| (h - scrollbar_block).max(0.));

        let saved_container_w = self.container_inline_width;
        if style.container_inline_size {
            self.container_inline_width = content_width;
        }

        let children = self.dom.node(id).children.clone();
        let mut items = self.flex_items(&children);

        let is_row = matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        let outcome = if style.grid.active {
            let (size, baseline) = self.layout_grid(
                id,
                &style,
                &mut items,
                (content_x, content_y),
                content_width,
                explicit_height,
            );
            flex_layout::FlexOutcome {
                size,
                first_baseline: baseline,
                last_baseline: baseline,
            }
        } else if is_row {
            self.layout_flex_row(
                id,
                &style,
                &mut items,
                content_x,
                content_y,
                content_width,
                explicit_height,
                min_content_h,
                max_content_h,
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
                min_content_h,
                max_content_h,
            )
        };
        let content_height = outcome.size;

        self.container_inline_width = saved_container_w;

        let border_width = content_width + scrollbar_inline + pl + pr + bl + br;
        // 自动高度把横向滚动条计入；min / max 约束作用在含滚动条的尺寸上。aspect-ratio 换算的
        // 是边框盒，减去边框与内边距后同样含滚动条。
        let raw_h = outer_explicit_height
            .or_else(|| {
                self.aspect_auto_block_size(
                    id,
                    &style,
                    border_width,
                    content_height + scrollbar_block,
                )
            })
            .unwrap_or(content_height + scrollbar_block);
        let resolved_h = self.clamp_content_height(raw_h, &style, cb_h, vp);
        let border_height = snap_layout_unit(resolved_h + vp);
        let rect = Rect {
            x: snap_layout_unit(box_x),
            y: snap_layout_unit(box_y),
            width: snap_layout_unit(border_width),
            height: border_height,
        };
        self.box_rects.insert(id, rect);

        BlockResult {
            border_height,
            margin_top: MarginStrut::from_margin(mt),
            margin_bottom: MarginStrut::from_margin(mb),
            collapsed_through: false,
            // CSS Flexbox §8.5：向父级暴露首 / 末行的共享基线，或首个 / 末个项目的基线；
            // 横向滚动条与 scrollbar-gutter 在边框与内边距之后（BorderScrollbarPadding）。
            first_baseline: outcome.first_baseline.map(|b| bt + pt + scrollbar[0] + b),
            last_baseline: outcome.last_baseline.map(|b| bt + pt + scrollbar[0] + b),
        }
    }

    /// 项目外边距、`margin_auto` 标记与水平 / 垂直边框+内边距。
    fn flex_item_mbp(&self, item: &FlexItem) -> ([f64; 4], [bool; 4], f64, f64) {
        match item.kind {
            FlexItemKind::Element(c) => {
                let s = self.style(c);
                let h = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
                let v = s.padding[0] + s.padding[2] + s.border_width[0] + s.border_width[2];
                (s.margin, s.margin_auto, h, v)
            }
            FlexItemKind::Anonymous(_) => ([0.0; 4], [false; 4], 0.0, 0.0),
        }
    }

    fn flex_item_intrinsic(&mut self, container_id: NodeId, item: &FlexItem) -> (f64, f64) {
        match &item.kind {
            FlexItemKind::Element(c) if self.is_orthogonal_vertical_auto_width(*c) => {
                // aspect-ratio：单行拉伸时以拉伸后的交叉尺寸为行内尺寸，块尺寸由比例换算。
                if let Some(w) = self.aspect_orthogonal_flex_main(container_id, *c) {
                    return (w, w);
                }
                // 与 `outer_intrinsic_contribution` 同一机制：正交竖排项目的内在宽度取其块尺寸。
                let s = self.style(*c);
                let h = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
                let border_w = self.measure_orthogonal_block(*c).width;
                let content_w = (border_w - h).max(0.0);
                (content_w, content_w)
            }
            FlexItemKind::Element(c) => self
                .aspect_flex_item_intrinsic(container_id, *c)
                .unwrap_or_else(|| self.intrinsic_widths(*c)),
            FlexItemKind::Anonymous(nodes) => {
                let nodes = nodes.clone();
                self.inline_intrinsic(container_id, &nodes)
            }
        }
    }

    /// 以给定内容宽度把项目排在 (x, y)（外边距盒左上角），返回边框盒高度和首行基线。
    fn layout_flex_item_at(
        &mut self,
        container_id: NodeId,
        item: &FlexItem,
        x: f64,
        y: f64,
        content_w: f64,
    ) -> (f64, Option<f64>) {
        let (h, first, _) = self.layout_flex_item_measured(container_id, item, x, y, content_w);
        (h, first)
    }

    /// CSS Flexbox §9.7：解析可伸缩长度（冻结迭代 + 最小 / 最大尺寸违例修正）。返回各项目内容区主尺寸。
    /// 按 Blink `LineFlexer`：每轮重算未冻结项目的伸缩系数和与剩余空间（不做减法累计），
    /// 各项目记下「自身系数 / 截至自身的系数和」；分配时从最后一个项目倒序，每个项目取
    /// 当前剩余空间乘该比例（取整到 LayoutUnit）后从剩余空间扣除，首个项目拿走余数，
    /// 舍入误差不会累积到行尾。
    fn resolve_flexible_lengths(items: &mut [FlexItem], inner_main: f64, gaps: f64) {
        let outer = |it: &FlexItem, size: f64| size + it.main_mbp;
        let round_lu = |v: f64| (v * 64.).round() / 64.;
        let used: f64 = items
            .iter()
            .map(|it| outer(it, it.hypothetical))
            .sum::<f64>()
            + gaps;
        let growing = used < inner_main;
        for it in items.iter_mut() {
            it.target = it.hypothetical;
            it.violation = 0.0;
            let factor = if growing { it.grow } else { it.shrink };
            it.frozen = factor == 0.0
                || (growing && it.base > it.hypothetical)
                || (!growing && it.base < it.hypothetical);
        }
        // `FreezeItems`：返回 (剩余空间, 系数和)，并写入各未冻结项目的分配比例。
        let recompute = |items: &mut [FlexItem], fractions: &mut Vec<f64>| -> (f64, f64) {
            let mut total_factor = 0.0_f64;
            let mut total_weighted = 0.0_f64;
            let mut free = inner_main - gaps;
            fractions.clear();
            for it in items.iter_mut() {
                if it.frozen {
                    free -= outer(it, it.target);
                    fractions.push(0.0);
                    continue;
                }
                it.target = it.hypothetical;
                let factor = if growing { it.grow } else { it.shrink };
                total_factor += factor;
                let fraction = if growing {
                    factor / total_factor
                } else {
                    let weighted = factor * it.base;
                    total_weighted += weighted;
                    weighted / total_weighted
                };
                fractions.push(fraction);
                free -= outer(it, it.base);
            }
            (free, total_factor)
        };
        let mut fractions: Vec<f64> = Vec::with_capacity(items.len());
        let (initial_free, _) = recompute(items, &mut fractions);
        for _ in 0..(items.len() + 1) {
            let (mut free, total_factor) = recompute(items, &mut fractions);
            if total_factor > 0.0 && total_factor < 1.0 {
                // LayoutUnit(double) 向零截断。
                let fractional = (initial_free * total_factor * 64.).trunc() / 64.;
                if fractional.abs() < free.abs() {
                    free = fractional;
                }
            }
            if (growing && free <= 0.0) || (!growing && free >= 0.0) {
                break;
            }
            let mut total_violation = 0.0_f64;
            for (it, &fraction) in items.iter_mut().zip(fractions.iter()).rev() {
                if it.frozen {
                    continue;
                }
                let extra = if fraction == 1.0 {
                    free
                } else {
                    let e = free * fraction;
                    if e.is_finite() {
                        round_lu(e)
                    } else {
                        0.0
                    }
                };
                free -= extra;
                let size = it.base + extra;
                let upper = it.max_main.max(it.min_main);
                let clamped = size.clamp(it.min_main, upper).max(0.0);
                it.target = clamped;
                it.violation = clamped - size;
                total_violation += it.violation;
            }
            if total_violation.abs() < 1e-9 {
                break;
            }
            for it in items.iter_mut().filter(|it| !it.frozen) {
                if (total_violation > 0.0 && it.violation > 0.0)
                    || (total_violation < 0.0 && it.violation < 0.0)
                {
                    it.frozen = true;
                }
            }
        }
        for it in items.iter_mut() {
            // 弹性长度在冻结前就转成 LayoutUnit。否则盒矩形取整而后代仍按
            // 未取整的主轴偏移平移，缩放后会落入相邻的字形缓存相位。
            it.target = snap_layout_unit(it.target);
            it.frozen = true;
        }
    }

    /// 查询包含块是否具有确定内容高度（CSS Writing Modes 3 §7.3.1）。
    fn containing_block_definite_height(&self, id: NodeId) -> Option<f64> {
        let parent = self.dom.node(id).parent?;
        if self.dom.tag_name(parent).is_none() {
            return Some(self.viewport_height);
        }
        // 网格项目的包含块是其网格区域（CSS Grid 1 §6.1；Blink 以区域尺寸作项目的
        // 包含块尺寸）：区域块尺寸在行轨道定下之前不确定，百分比按 auto 处理。
        if let Some(&h) = self.grid_area_heights.get(&id) {
            return Some(h);
        }
        if self.style(parent).grid.active && !self.is_out_of_flow(id) {
            return None;
        }
        if let Some(&h) = self.height_override.get(&parent) {
            return Some(h);
        }
        // 百分比相对包含块的内容盒；父盒 `box-sizing: border-box` 时指定值含内边距与边框，要扣掉。
        let ps = self.style(parent);
        let [pt, _, pb, _] = ps.padding;
        let [bt, _, bb, _] = ps.border_width;
        let specified = match ps.height {
            LengthOrAuto::Px(h) => Some(h),
            LengthOrAuto::Percent(p) => self
                .containing_block_definite_height(parent)
                .map(|ph| ph * p / 100.0),
            // quirks：填满视口的 html / body 与百分比高度穿透（quirky_sizing.rs）。
            LengthOrAuto::Auto => return self.quirky_auto_height_percentage_base(parent),
            length => self.resolve_length_raw(length, None),
        };
        specified.map(|h| Self::to_content_size(h, pt + pb + bt + bb, ps.box_sizing))
    }

    /// 单行文本框（text / number / password）影子里的内部编辑区（`TextControlInnerEditorElement`，
    /// 可编辑，`HasLineIfEmpty` 为真）。
    fn has_line_if_empty(&self, id: NodeId) -> bool {
        if self.dom.tag_name(id) != Some("::-internal-inner") {
            return false;
        }
        let mut cur = self.dom.node(id).parent;
        while let Some(p) = cur {
            if let Some(control) = self.styles.get(&p).and_then(|s| s.control) {
                return control.kind.text_like();
            }
            cur = self.dom.node(p).parent;
        }
        false
    }

    /// 查询包含块是否具有确定内容宽度（CSS Writing Modes 3 §7.3.1）。
    fn containing_block_definite_width(&self, id: NodeId) -> Option<f64> {
        let parent = self.dom.node(id).parent?;
        if self.dom.tag_name(parent).is_none() {
            return Some(self.viewport_width);
        }
        if let Some(&w) = self.width_override.get(&parent) {
            return Some(w);
        }
        // 百分比相对包含块的内容盒（Blink `ContainingBlockLogicalWidthForContent` 取父盒的
        // `ContentLogicalWidth`）；父盒 `box-sizing: border-box` 时指定值含内边距与边框，要扣掉，
        // 与 containing_block_definite_height 同一规则。
        let ps = self.style(parent);
        let [_, pr, _, pl] = ps.padding;
        let [_, br, _, bl] = ps.border_width;
        let specified = match ps.width {
            LengthOrAuto::Px(w) => Some(w),
            LengthOrAuto::Percent(p) => self
                .containing_block_definite_width(parent)
                .map(|pw| pw * p / 100.0),
            length => self.resolve_length_raw(length, None),
        };
        specified.map(|w| Self::to_content_size(w, pl + pr + bl + br, ps.box_sizing))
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
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let preferred = match self.resolve_length_raw(style.width, Some(avail_space)) {
            Some(w) => Self::to_content_size(w, hp, style.box_sizing),
            // aspect-ratio：正交盒的行内轴（宽度）auto 按 fit-content；块尺寸（高度）确定时取比例
            // 换算值（同竖排正交盒 `layout_orthogonal_vertical_block`）。
            None => {
                match self.aspect_auto_inline_size(id, style, InlineSpace::fit_content(avail_space))
                {
                    Some(w) => w,
                    None => {
                        let avail_content_w =
                            (avail_space - hp - style.margin[1] - style.margin[3]).max(0.0);
                        let (min_c, max_c) = self.intrinsic_widths(id);
                        max_c.min(min_c.max(avail_content_w))
                    }
                }
            }
        };
        // 实排通过 width_override 传入内容宽度，逻辑 min/max 必须在这里先约束。
        self.clamp_content_width(preferred, style, avail_space, hp)
    }

    /// 复用实际排版路径测量正交子盒的边框盒。试排时只写临时几何表，
    /// 不复制已经排好的兄弟子树，父级指定的尺寸仍由原来的 override 表提供。
    fn measure_orthogonal_block(&mut self, id: NodeId) -> Rect {
        let style = self.style(id).clone();
        let saved_boxes = std::mem::take(&mut self.box_rects);
        let saved_atomics = std::mem::take(&mut self.atomic_boxes);
        let saved_carets = std::mem::take(&mut self.cluster_caret_end);
        let saved_caret_starts = std::mem::take(&mut self.vertical_caret_start);
        let saved_log = self.collapse_log.take();
        let saved_markers = std::mem::take(&mut self.marker_edges);
        let saved_splits = std::mem::take(&mut self.split_inlines);
        let saved_text_items = self.text_items.clone();
        let saved_split_lines = self.split_lines.clone();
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
        self.marker_edges = saved_markers;
        self.split_inlines = saved_splits;
        self.text_items = saved_text_items;
        self.split_lines = saved_split_lines;
        self.box_rects = saved_boxes;
        self.atomic_boxes = saved_atomics;
        self.cluster_caret_end = saved_carets;
        self.vertical_caret_start = saved_caret_starts;
        self.tracks.rollback(saved_display_len);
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
        // 父级（网格 / 弹性的拉伸）已给出行内尺寸时照用：Blink 以拉伸尺寸作固定行内尺寸
        // 建约束空间，不再按 fit-content 收缩。
        let content_w = match self.width_override.get(&id) {
            Some(&w) => w,
            None => self.resolve_orthogonal_horizontal_content_width(id, style),
        };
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
    ///
    /// 含自身行内轴两端（上下）的滚动条与稳定槽：Blink `ComputeMinMaxSizes` 的结果加上
    /// `BorderScrollbarPadding`，调用方只再加边框与内边距；排版时
    /// `layout_vertical_block_flow` 从给定尺寸里扣回。表格不计槽（见 table_layout.rs）。
    fn vertical_intrinsic_heights(&mut self, id: NodeId) -> (f64, f64) {
        let style = self.style(id).clone();
        if style.display == Display::None {
            return (0.0, 0.0);
        }
        if style.table.role == crate::style::TableRole::Table && style.writing_mode.is_vertical() {
            return self.table_vertical_intrinsic(id);
        }
        let (min_c, max_c) = self.vertical_intrinsic_content_heights(id, &style);
        let scrollbar = if style.writing_mode.is_vertical() {
            let strut = self.scrollbar_strut(id, &style);
            strut[0] + strut[2]
        } else {
            0.0
        };
        (min_c + scrollbar, max_c + scrollbar)
    }

    /// [`Self::vertical_intrinsic_heights`] 的内容部分（不含滚动条与槽）。
    fn vertical_intrinsic_content_heights(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
    ) -> (f64, f64) {
        // 竖排替换元素：行内尺寸（物理高度）取替换尺寸，同横排 `intrinsic_widths_flow`。
        if style.writing_mode.is_vertical() && crate::images::is_replaced(self.dom.tag_name(id)) {
            let h = self
                .replaced_content_size(id, style, self.viewport_height)
                .1;
            return (h, h);
        }
        if style.grid.active {
            return self.vertical_intrinsic_grid(id, style);
        }
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        if matches!(style.display, Display::Flex | Display::InlineFlex) && !style.grid.active {
            return self.vertical_flex_intrinsic_heights(id, style, &children);
        }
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
        let vp = cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2];
        let outer = cs.margin[0] + cs.margin[2] + vp;
        let (mn, mx) = match self.resolve_length_raw(cs.height, None) {
            Some(h) => {
                let h = Self::to_content_size(h, vp, cs.box_sizing);
                (h, h)
            }
            None if cs.writing_mode == WritingMode::HorizontalTb => {
                let h = (self.measure_orthogonal_block(c).height - vp).max(0.0);
                (h, h)
            }
            // aspect-ratio：比例盒的贡献按逻辑行内轴求（同横排 `aspect_contribution_widths`）。
            None => self
                .aspect_contribution_inline(c)
                .unwrap_or_else(|| self.vertical_intrinsic_heights(c)),
        };
        (
            self.clamp_content_height(mn, &cs, None, vp) + outer,
            self.clamp_content_height(mx, &cs, None, vp) + outer,
        )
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
        // 竖排原子行内盒的行内贡献为外边距盒的物理高度，不把其文本并入父列断行。
        let contributions: Vec<_> = items
            .iter()
            .filter_map(|item| match item.payload {
                InlinePayload::Atomic { elem_id } => {
                    Some((elem_id, self.vertical_outer_intrinsic_contribution(elem_id)))
                }
                _ => None,
            })
            .collect();
        let mut tallest = |use_min: bool| -> f64 {
            for &(id, (mn, mx)) in &contributions {
                self.atomic_boxes.insert(
                    id,
                    AtomicBox {
                        margin_width: 0.,
                        margin_height: if use_min { mn } else { mx },
                        baseline: 0.,
                    },
                );
            }
            let limit = if use_min { 0.0 } else { f64::INFINITY };
            let lines = self.compute_line_breaks(
                container_id,
                &items,
                &buf,
                &container_style,
                limit,
                true,
                use_min,
            );
            let mut h: f64 = 0.0;
            for line in &lines {
                let end = trim_trailing_spaces(&items, line.range.start, line.range.end);
                let lh = self.measure_line_inline_size_at(
                    &items[line.range.start..end],
                    true,
                    ParagraphContext::around(&items, line.range.start, end),
                    line.trim_start,
                );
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
        // 正交盒可用空间受父盒的 min/max 约束。父盒高度不确定时，max-height 只约束
        // fit-content 的可用空间，不能用作百分比高度的基准。确定时
        // containing_block_definite_height 已给出父盒内容盒高度（border-box 已扣边框与内边距）。
        let mut avail_space = definite_cb_h.unwrap_or(self.viewport_height);
        if let Some(parent) = self.dom.node(id).parent {
            if !self.height_override.contains_key(&parent) {
                let parent_style = self.style(parent);
                let vp = parent_style.padding[0]
                    + parent_style.padding[2]
                    + parent_style.border_width[0]
                    + parent_style.border_width[2];
                avail_space = self.clamp_content_height(
                    avail_space,
                    parent_style,
                    self.containing_block_definite_height(parent),
                    vp,
                );
            }
        }
        // 替换元素按自身逻辑轴求替换尺寸，行内轴的可用尺寸即上面的可用空间。
        if crate::images::is_replaced(self.dom.tag_name(id)) {
            let fixed = self.height_override.get(&id).copied();
            let _ = self.layout_vertical_block(
                id,
                box_x,
                box_y,
                avail_space,
                true,
                false,
                fixed,
                style.writing_mode,
            );
            let rect = self.box_rects[&id];
            return BlockResult {
                border_height: rect.height,
                margin_top: MarginStrut::from_margin(mt),
                margin_bottom: MarginStrut::from_margin(mb),
                collapsed_through: false,
                first_baseline: None,
                last_baseline: None,
            };
        }
        let resolved_content_h = match self.resolve_length_raw(style.height, definite_cb_h) {
            Some(h) => Self::to_content_size(h, bt + bb + pt + pb, style.box_sizing),
            // aspect-ratio：正交盒的行内轴（高度）auto 按 fit-content；块尺寸（宽度）确定时
            // 取比例换算值（Blink `ComputeInlineSizeForFragmentInternal`）。
            None => {
                match self.aspect_auto_inline_size(id, style, InlineSpace::fit_content(avail_space))
                {
                    Some(h) => h,
                    None => {
                        let avail_content_h = (avail_space - mt - mb - bt - bb - pt - pb).max(0.0);
                        let (min_c, max_c) = self.vertical_intrinsic_heights(id);
                        max_c.min(min_c.max(avail_content_h))
                    }
                }
            }
        };
        let resolved_content_h = self
            .height_override
            .get(&id)
            .copied()
            .unwrap_or(resolved_content_h);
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
            first_baseline: None,
            last_baseline: None,
        }
    }

    /// 竖排替换元素的边框盒（Blink `ComputeReplacedSize` 在子盒书写模式下求解）。
    /// `containing_height` 是行内轴的可用尺寸与百分比基准；`fixed_inline` 是父级给定的内容区
    /// 行内尺寸（弹性主尺寸、网格拉伸等），与 `width_override` 给定的块尺寸一样按固定尺寸处理。
    fn layout_vertical_replaced(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        containing_height: f64,
        is_bfc_root: bool,
        fixed_inline: Option<f64>,
    ) -> VerticalBlockResult {
        let style = self.style(id).clone();
        let saved = fixed_inline.map(|h| self.height_override.insert(id, h));
        let (content_w, content_h) = self.replaced_content_size(id, &style, containing_height);
        match saved {
            Some(Some(prev)) => {
                self.height_override.insert(id, prev);
            }
            Some(None) => {
                self.height_override.remove(&id);
            }
            None => {}
        }
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let vp =
            style.padding[0] + style.padding[2] + style.border_width[0] + style.border_width[2];
        let box_y = if is_bfc_root {
            avail_y
        } else {
            avail_y + style.margin[0]
        };
        let border_width = snap_layout_unit(content_w + hp);
        self.box_rects.insert(
            id,
            Rect {
                x: snap_layout_unit(origin_x),
                y: snap_layout_unit(box_y),
                width: border_width,
                height: snap_layout_unit(content_h + vp),
            },
        );
        self.vertical_baselines.remove(&id);
        VerticalBlockResult {
            border_width,
            margin_right: style.margin[1],
            margin_left: style.margin[3],
        }
    }

    /// 竖排（`vertical-rl` / `vertical-lr`）块格式化上下文布局：
    /// `vertical-rl` 从右向左推进，`vertical-lr` 从左向右推进并折叠水平外边距，行内方向自上而下排布列。
    /// 本函数为排版本体；入口为 `overflow_layout` 中的 `layout_vertical_block`（line-clamp）。
    #[allow(clippy::too_many_arguments)]
    fn layout_vertical_block_flow(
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
        // 竖排替换元素：按自身书写模式的逻辑轴求替换尺寸（行内轴为物理高度），不做块流排版。
        if crate::images::is_replaced(self.dom.tag_name(id)) {
            return self.layout_vertical_replaced(
                id,
                origin_x,
                avail_y,
                containing_height,
                is_bfc_root,
                content_height_override,
            );
        }

        let effective_wm = if is_root_html {
            parent_wm
        } else {
            style.writing_mode
        };
        // 独立格式化上下文内的注解空白从零开始，排完后恢复外层兄弟之间正在传递的值。
        let saved_v_annot = is_bfc_root.then(|| {
            (
                std::mem::take(&mut self.vertical_annotation_space),
                std::mem::take(&mut self.vertical_annotation_end),
            )
        });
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

        // 竖排行内轴对应物理高度。先按盒模型解析首选尺寸，再应用逻辑 min/max，
        // 使断行、后代百分比、最终边框盒三者使用相同的内容高度。
        let vp = bt + bb + pt + pb;
        let height_base = if content_height_override.is_some() {
            self.containing_block_definite_height(id)
        } else {
            Some(containing_height)
        };
        let preferred_h = content_height_override
            .or_else(|| {
                self.resolve_length_raw(style.height, height_base)
                    .map(|h| Self::to_content_size(h, vp, style.box_sizing))
            })
            // aspect-ratio：行内轴（高度）auto 隐式拉伸，块轴（宽度）确定时由比例换算。
            .or_else(|| {
                self.aspect_vertical_auto_height(id, &style, height_base, containing_height)
            })
            .unwrap_or(containing_height - mt - mb - vp);
        self.prepare_size_keywords(id);
        let intrinsic_h = self.size_intrinsic.get(&id).copied();
        // Blink `BorderScrollbarPadding`：滚动条与 `scrollbar-gutter` 位于边框与内边距之间（物理
        // 上、右、下、左）。竖排的行内轴是物理竖直方向，稳定槽落在上下两侧
        // （`ComputeScrollbarsInternal` 的横向滚动条一侧），指定 / 拉伸 / 适应内容得到的尺寸
        // 都含槽，经 min / max 约束后再扣掉，余下的才是排内容的行内尺寸；左右只有真实滚动条。
        let scrollbar = self.scrollbar_strut(id, &style);
        let scrollbar_inline = scrollbar[0] + scrollbar[2];
        let scrollbar_block = scrollbar[1] + scrollbar[3];
        let avail_content_h =
            (self.clamp_content_height_with(preferred_h, &style, height_base, vp, intrinsic_h)
                - scrollbar_inline)
                .max(0.0);
        let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
        let content_y = box_y + bt + pt + scrollbar[0];

        // CSS Multi-column Layout 1 §2：流内内容以列盒为包含块。竖排的列盒行内尺寸是物理高度，
        // 各栏沿行内方向排开（向下；`direction: rtl` 时首栏贴内容区底边）。外边距不穿过列盒折叠。
        let multicol = style.columns.active();
        let (flow_y, flow_h) = if multicol {
            let column = style.columns.inline_size(avail_content_h, style.font_size);
            let offset = if style.direction == Direction::Rtl {
                avail_content_h - column
            } else {
                0.
            };
            (content_y + offset, column)
        } else {
            (content_y, avail_content_h)
        };

        let has_right_barrier = is_bfc_root || multicol || pr > 0.0 || br > 0.0;
        let has_left_barrier = is_bfc_root || multicol || pl > 0.0 || bl > 0.0;

        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        // 浮动不算块级子盒：只有浮动与行内内容时仍按行内列排版，浮动由断列逐列放置。
        let has_block_child = children.iter().any(|&c| {
            matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && !self.is_float_box(c)
                && matches!(
                    self.style(c).display,
                    Display::Block | Display::ListItem | Display::Flex
                )
        });
        // 建立独立格式化上下文的竖排盒子使用自己的浮动排除区（vertical_floats.rs）。
        let owns_vertical_space = is_bfc_root || self.establishes_independent_fc(id);
        let saved_vertical_space = self.enter_vertical_bfc(owns_vertical_space);

        let hp = bl + br + pl + pr;
        let width_base = if is_root_html {
            Some(self.viewport_width)
        } else {
            self.containing_block_definite_width(id)
        };
        // 竖排单元格的块尺寸（物理宽度）同横排：单元格自身的块布局不看 CSS 块尺寸属性
        // （Blink `ComputeMinimumRowBlockSize`），指定宽度只经 `cell_block_size` 参与行高。
        let is_table_cell = style.is_in_flow_table_cell();
        let (min_w, max_w) = if is_table_cell {
            (0.0, f64::INFINITY)
        } else {
            (
                self.resolve_min_size_content(
                    style.min_width,
                    width_base,
                    hp,
                    style.box_sizing,
                    None,
                )
                .unwrap_or(0.0),
                self.resolve_max_size_content(
                    style.max_width,
                    width_base,
                    hp,
                    style.box_sizing,
                    None,
                )
                .unwrap_or(f64::INFINITY),
            )
        };
        // 块尺寸的上下限按含滚动条的尺寸约束，内容宽度再扣掉左右的滚动条。
        let constrain =
            |w: f64| ((w + scrollbar_block).min(max_w).max(min_w) - scrollbar_block).max(0.0);
        let explicit_w = self
            .width_override
            .get(&id)
            .copied()
            .or_else(|| {
                if is_table_cell {
                    return None;
                }
                self.resolve_length_raw(style.width, width_base)
                    .map(|w| Self::to_content_size(w, hp, style.box_sizing))
            })
            .map(constrain);
        // 供后代解析百分比：使用已扣除边框和内边距的确定尺寸，不把 auto 块轴当作确定值。
        let saved_width = explicit_w.and_then(|w| self.width_override.insert(id, w));
        let saved_height = self.height_override.insert(id, flow_h);
        let content_x = origin_x + bl + pl + scrollbar[3];

        // 本盒自身的竖排基线由行内排版或竖排弹性布局写入；块级子盒分支在查询时递归求取。
        self.vertical_baselines.remove(&id);
        let is_vertical_flex =
            matches!(style.display, Display::Flex | Display::InlineFlex) && !style.grid.active;
        let (mut resolved_content_w, mut natural_content_w, eff_mr, eff_ml) = if style.grid.active {
            // 竖排网格容器：行内轴为物理竖直方向（见 grid.rs）。
            let natural_w = self.layout_vertical_grid(
                id,
                &style,
                content_x,
                content_y,
                avail_content_h,
                explicit_w,
            );
            (explicit_w.unwrap_or(natural_w), natural_w, mr, ml)
        } else if is_vertical_flex {
            // 竖排弹性容器：外边距不与项目折叠（独立格式化上下文）。
            let (w, natural) = self.layout_vertical_flex(
                id,
                &style,
                content_x,
                content_y,
                avail_content_h,
                explicit_w,
                min_w,
                max_w,
                effective_wm,
            );
            (w, natural, mr, ml)
        } else if has_block_child {
            self.layout_vertical_block_children(
                id,
                &children,
                content_x,
                flow_y,
                flow_h,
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
                flow_y,
                flow_h,
                explicit_w,
                effective_wm,
            );
            (explicit_w.unwrap_or(natural_w), natural_w, mr, ml)
        };
        // 竖排 BFC 根的自动块尺寸包含其中全部浮动；rl 的块起始在右缘，内容随右缘右移。
        if owns_vertical_space && explicit_w.is_none() {
            if let Some(extent) = self.vertical_floats_extent() {
                if extent > natural_content_w {
                    let grow = extent - resolved_content_w;
                    natural_content_w = extent;
                    resolved_content_w = extent;
                    if grow > 0. && effective_wm != WritingMode::VerticalLr {
                        self.shift_subtree_x(id, grow);
                    }
                }
            }
        }
        // aspect-ratio：块轴（宽度）auto 时由边框盒高度按比例换算，自动最小尺寸为内容宽度；
        // rl 的块起点在右侧，内容随之右移。
        if explicit_w.is_none() {
            if let Some(w) =
                self.aspect_vertical_auto_width(id, &style, avail_content_h + vp, natural_content_w)
            {
                if w != resolved_content_w && effective_wm != WritingMode::VerticalLr {
                    self.shift_subtree_x(id, w - resolved_content_w);
                }
                resolved_content_w = w;
            }
        }
        // 竖排多栏的列平衡（同横排 `layout_block_box`）：块向尺寸是物理宽度。
        if multicol && self.tracks.enabled && style.columns.balances(explicit_w.is_none()) {
            let laid = explicit_w.unwrap_or(natural_content_w);
            let block_start = if effective_wm == WritingMode::VerticalLr {
                content_x
            } else {
                -(content_x + laid)
            };
            let height = self.balance_columns(
                id,
                effective_wm,
                avail_content_h,
                block_start,
                block_start + natural_content_w,
                explicit_w.unwrap_or(max_w),
            );
            self.tracks.balanced.insert(id, height);
            if explicit_w.is_none() {
                if effective_wm != WritingMode::VerticalLr && height != natural_content_w {
                    // rl 的块起点在右侧：内容按自然宽度贴右排好，换成平衡后的栏高时整体平移。
                    self.shift_subtree_x(id, height - natural_content_w);
                }
                resolved_content_w = height;
            }
        }
        // 本盒块轴结束侧（rl 为左、lr 为右）：边框隔断；显式或受限宽度在流内内容之后
        // 留下的内容区余量与结束侧内边距并入留给后继兄弟的注解空白（同横排）。
        let (end_pad, end_border) = if effective_wm == WritingMode::VerticalLr {
            (pr, br)
        } else {
            (pl, bl)
        };
        // 块轴起始侧（rl 为右、lr 为左）的边框与内边距，见 `block_end_annotation_space`。
        let start_edge = if effective_wm == WritingMode::VerticalLr {
            pl + bl
        } else {
            pr + br
        };
        self.vertical_annotation_end = if end_border > 0.0 {
            0.0
        } else {
            block_end_annotation_space(
                self.vertical_annotation_end,
                constrain(resolved_content_w) - natural_content_w,
                end_pad,
                start_edge,
            )
        };
        if let Some(prev) = saved_v_annot {
            (self.vertical_annotation_space, self.vertical_annotation_end) = prev;
        }

        if explicit_w.is_some() {
            if let Some(w) = saved_width {
                self.width_override.insert(id, w);
            } else {
                self.width_override.remove(&id);
            }
        }
        if let Some(h) = saved_height {
            self.height_override.insert(id, h);
        } else {
            self.height_override.remove(&id);
        }
        // auto 块轴在内容排完后才能应用上下限。竖排 rl 保持右侧块起点不变，lr 保持左侧。
        let constrained_w = constrain(resolved_content_w);
        if constrained_w != resolved_content_w && effective_wm != WritingMode::VerticalLr {
            self.shift_subtree_x(id, constrained_w - resolved_content_w);
        }
        let border_height =
            snap_layout_unit(avail_content_h + scrollbar_inline + bt + bb + pt + pb);
        let border_width = snap_layout_unit(constrained_w + scrollbar_block + hp);
        let rect = Rect {
            x: snap_layout_unit(origin_x),
            y: snap_layout_unit(box_y),
            width: border_width,
            height: border_height,
        };
        self.box_rects.insert(id, rect);
        // 基线从内容块起点换算到边框盒块起点；块级子盒分支里匿名行写入的值不代表本盒。
        if is_vertical_flex || !has_block_child {
            let start_bp = if effective_wm == WritingMode::VerticalLr {
                bl + pl + scrollbar[3]
            } else {
                br + pr + scrollbar[1]
            };
            if let Some(b) = self.vertical_baselines.get_mut(&id) {
                b.0 += start_bp;
                b.1 += start_bp;
            }
        } else {
            self.vertical_baselines.remove(&id);
        }
        self.leave_vertical_bfc(saved_vertical_space);

        VerticalBlockResult {
            border_width,
            margin_right: eff_mr,
            margin_left: eff_ml,
        }
    }

    /// 排竖排块级子盒，返回（解析后的内容宽度、子盒自然撑开的内容宽度、右外边距、左外边距）。
    #[allow(clippy::too_many_arguments)]
    fn layout_vertical_block_children(
        &mut self,
        parent: NodeId,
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
    ) -> (f64, f64, f64, f64) {
        // `vertical-rl` 块轴从右向左推进，`vertical-lr` 从左向右；按块轴起、止两侧统一处理外边距折叠。
        let is_lr = writing_mode == WritingMode::VerticalLr;
        let rtl = self.style(parent).direction == Direction::Rtl;
        let (self_start, self_end) = order_vertical_sides(is_lr, self_mr, self_ml);
        let (has_start_barrier, has_end_barrier) =
            order_vertical_sides(is_lr, has_right_barrier, has_left_barrier);

        let mut first_child_start: Option<f64> = None;
        let mut prev_end: f64 = 0.0;
        let mut cursor_b: f64 = 0.0;
        let mut placed: Vec<(NodeId, f64, f64)> = Vec::new();
        // 本容器内容区块起始边在竖排 BFC 中的偏移，以及这里放下的浮动（平行流，不推进 cursor）。
        let base = self.vertical_flow_base;
        let mut floats_placed: Vec<(NodeId, f64, f64)> = Vec::new();

        for &child in children {
            if !matches!(self.dom.node(child).kind, NodeKind::Element { .. }) {
                continue;
            }
            if self.is_float_box(child) {
                // 浮动的外边距盒从下一条边框边（已有内容之后加上待折叠的外边距）开始
                // （Blink `HandleFloat` 的 `NextBorderEdge`）。
                let rel = if placed.is_empty() {
                    0.
                } else {
                    cursor_b + prev_end
                };
                let (start, size) = self.place_vertical_float(
                    child,
                    base + rel,
                    content_y,
                    content_height,
                    writing_mode,
                );
                floats_placed.push((child, start - base, size));
                continue;
            }
            let is_none = self.style(child).display == Display::None;
            // 子盒的预期块向位置（排版前）：供其内部浮动与列在 BFC 坐标中求交，并处理 clear。
            let (expected, cleared) = if is_none {
                (cursor_b, false)
            } else {
                let cs = self.style(child);
                let (child_start, _) = order_vertical_sides(is_lr, cs.margin[1], cs.margin[3]);
                let start_bp = if is_lr {
                    cs.border_width[3] + cs.padding[3]
                } else {
                    cs.border_width[1] + cs.padding[1]
                };
                let offset = if placed.is_empty() {
                    if has_start_barrier {
                        child_start
                    } else {
                        0.0
                    }
                } else {
                    cursor_b + collapse_margins(prev_end, child_start)
                };
                // CSS 2.1 §9.5.2：边框盒块起始低于被清除浮动的块结束边时产生清除间隙。
                let clearance = self
                    .vertical_clearance(child)
                    .map(|c| c - base)
                    .filter(|&c| c > offset + 1e-9);
                let offset = clearance.unwrap_or(offset);
                self.vertical_flow_base = base + offset + start_bp;
                (offset, clearance.is_some())
            };
            // 前一兄弟留下的块轴结束侧空白加上二者之间的折叠外边距，只供本子块自身的
            // 首列借用；首个子块的空白来自祖先外边距（见 `line_annotations`）。
            let saved_end = self.vertical_annotation_end;
            if !is_none {
                let child_style = self.style(child);
                let (child_start, _) =
                    order_vertical_sides(is_lr, child_style.margin[1], child_style.margin[3]);
                // 独立格式化上下文同样不借用外部空白（同横排 `layout_block_children`）。
                self.vertical_annotation_space = if placed.is_empty()
                    || self.establishes_independent_fc(child)
                {
                    0.0
                } else {
                    self.vertical_annotation_end + collapse_margins(prev_end, child_start).max(0.0)
                };
                self.vertical_annotation_end = 0.0;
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
                self.vertical_annotation_end = saved_end;
                continue;
            }
            if self.establishes_independent_fc(child) {
                self.vertical_annotation_end = 0.0;
            }
            self.vertical_flow_base = base;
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
            // 有清除间隙时边框盒块起始固定在被清除浮动之后。
            let offset = if cleared {
                offset.max(expected)
            } else {
                offset
            };
            cursor_b = offset + res.border_width;
            prev_end = child_end;
            placed.push((child, offset, res.border_width));
        }

        // 末子的结束侧外边距被本盒结束侧内边距挡在盒内时，同样是后继可借用的空白。
        if has_end_barrier && !placed.is_empty() {
            self.vertical_annotation_end += prev_end.max(0.0);
        }
        self.vertical_annotation_space = 0.0;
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
        if rtl {
            // 竖排 RTL 的行内起点在下方：子块贴住内容区底边。
            for &(child, _, _) in &placed {
                let rect = self.box_rects[&child];
                let dy =
                    content_y + content_height - rect.height - self.style(child).margin[2] - rect.y;
                if dy.abs() > 1e-6 {
                    self.shift_subtree_y(child, dy);
                }
            }
        }
        self.align_vertical_block_children(&placed, content_x, resolved_w, is_lr);
        self.align_vertical_block_children(&floats_placed, content_x, resolved_w, is_lr);

        let (eff_mr, eff_ml) = order_vertical_sides(is_lr, eff_start, eff_end);
        (resolved_w, natural_w, eff_mr, eff_ml)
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

    // 检查滚动溢出时按 CSS 像素比较末端。横排的行框可以比字身低，
    // 行内文本可能超出父元素的逻辑高度，即使外层盒本身仍在可用范围内。
    // 绘制（windows-skia 的滚动合成）与排版（经典主题 auto 滚动条，见 `overflow_layout`）共用。
    fn scrolls_past(&self, id: NodeId, end: [f64; 2]) -> bool {
        let overflows =
            |r: &Rect| (r.x + r.width).round() > end[0] || (r.y + r.height).round() > end[1];
        self.dom.node(id).children.iter().any(|&c| {
            if let Some(tc) = self.text_clusters.get(&c) {
                tc.rects.iter().flatten().any(overflows)
            } else if let Some(cs) = self.styles.get(&c) {
                cs.display != Display::None
                    && (self.box_rects.get(&c).is_some_and(overflows)
                        || (!cs.overflow_x.clips()
                            && !cs.overflow_y.clips()
                            && self.scrolls_past(c, end)))
            } else {
                false
            }
        })
    }

    /// 布局中只暂存文字。等试排、折叠、定位和变换全部结束，再按树序画背景、边框与内容。
    fn finish_paint(
        &mut self,
        root: NodeId,
        width: f64,
        height: f64,
        dpr: f64,
        mode: crate::frame::RasterMode,
    ) -> Scene {
        let mut runs = std::mem::take(&mut self.display_items);
        let mut scene = Scene::new(dpr, mode);
        // CSS Backgrounds 3 §2.11.2：根元素的背景（底色与图片层）是画布背景；根的底色透明且
        // 没有背景图片时，改用 body 的背景。
        let root_style = self.style(root);
        let canvas = if root_style.background_color[3] == 0
            && !crate::style::gradient::has_image(root_style)
        {
            self.dom
                .node(root)
                .children
                .iter()
                .copied()
                .find(|&c| {
                    self.dom.tag_name(c) == Some("body") && self.style(c).display != Display::None
                })
                .unwrap_or(root)
        } else {
            root
        };
        let viewport = Rect {
            x: 0.,
            y: 0.,
            width,
            height,
        };
        let color = self.style(canvas).background_color;
        // CSS Color Adjust §2.1：根元素使用深色配色时，画布底色改为 Canvas 深色
        // （Blink `StyleEngine::UpdateColorSchemeBackground`，#121212），根背景再叠在其上。
        // 根背景不透明时底色被完全覆盖，不另画。
        if self.style(root).dark_color_scheme() && color[3] != 255 {
            scene.box_item(viewport, [[0.; 2]; 4], None, [18, 18, 18, 255]);
        }
        if color[3] != 0 {
            scene.box_item(
                Rect {
                    x: 0.,
                    y: 0.,
                    width,
                    height,
                },
                [[0.; 2]; 4],
                None,
                color,
            );
        }
        // 画布背景的图片层铺满整个画布，按根元素的盒定位（各层的 background-clip 不起作用）。
        let root_box = self
            .paint_boxes
            .get(&root)
            .or_else(|| self.box_rects.get(&root))
            .copied();
        if let Some(root_box) = root_box {
            crate::style::gradient::enqueue_canvas(
                &mut scene,
                self.style(canvas),
                root_style,
                root_box,
                viewport,
            );
        }
        self.register_text_strokes(&mut runs);
        self.paint_node(root, canvas, &mut runs, &mut scene, None, false, false);
        runs.restore_visual_order(&mut scene);
        scene
    }

    /// CSS 2.2 附录 E：普通流块盒的背景和边框早于同行的非定位内容绘制。
    /// 透明及变换子树、弹性项目和网格项目须整体绘制，不能将其背景移出原有层。
    fn prepaint_background(&self, parent: &ComputedStyle, child: NodeId) -> bool {
        if matches!(parent.display, Display::Flex | Display::InlineFlex) || parent.grid.active {
            return false;
        }
        self.styles.get(&child).is_some_and(|s| {
            matches!(
                s.display,
                Display::Block | Display::Flex | Display::ListItem
            ) && s.position == crate::style::Position::Static
                && s.float == FloatSide::None
                && !self.has_transform_group(child, s)
                && s.color_filters.is_empty()
                && !s.has_effect_layer()
                && s.opacity == 1.
                && !s.has_clip_path()
                && s.table.role == crate::style::TableRole::Other
                && s.button.is_none()
        }) && !self.is_stacking_context(child)
    }

    /// 竖排行内盒逐列片段的 slice 绘制：与横排相同，只是行内轴沿 y。各片段在 y 上接回一条连续的
    /// 装饰盒再按本列裁剪；首片段保留行内起始侧（`direction: rtl` 时为下侧）的边框与圆角，
    /// 末片段保留结束侧。
    fn paint_vertical_inline_surface(
        style: &ComputedStyle,
        scene: &mut Scene,
        scale: BoxScale,
        parts: &[Rect],
        viewport: [f64; 2],
    ) {
        let height: f64 = parts.iter().map(|part| part.height).sum();
        let from_bottom = style.direction == Direction::Rtl;
        let mut advance = 0.;
        for (i, &part) in parts.iter().enumerate() {
            let offset = if from_bottom {
                height - advance - part.height
            } else {
                advance
            };
            advance += part.height;
            let ribbon = Rect {
                y: part.y - offset,
                height,
                ..part
            };
            let mut radii = scale.radii(style, ribbon);
            crate::style::shadow::enqueue(scene, style, part, false);
            let color = style.background_color;
            let snap = |r| {
                if scale.active {
                    r
                } else {
                    crate::frame::snapped(r, 1.)
                }
            };
            if crate::style::gradient::has_image(style) || (color[3] != 0 && radii != [[0.; 2]; 4])
            {
                let clip = snap(part);
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: clip,
                        radii: [[0.; 2]; 4],
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
                if color[3] != 0 {
                    scene.commands.push(Command::Box {
                        rect: snap(ribbon),
                        radii,
                        widths: None,
                        color,
                        bleed: None,
                        transformed: false,
                        // 走 Skia 光栅流水线的背景色附带浮点源色（paint_color）。
                        source: style.background_paint_color().source,
                    });
                    // 旧协议没有裁剪指令，只导出本片段的填充矩形。
                    scene
                        .legacy
                        .push(DisplayItem::FillRect { rect: clip, color });
                }
                crate::style::gradient::enqueue(
                    scene,
                    style,
                    ribbon,
                    radii,
                    scale.active,
                    viewport,
                );
                scene.commands.push(Command::Pop);
            } else if color[3] != 0 {
                let source = style.background_paint_color().source;
                scene.background_item_source(part, radii, color, source, scale.active);
            }
            crate::style::shadow::enqueue(scene, style, part, true);
            let first = i == 0;
            let last = i + 1 == parts.len();
            let (top, bottom) = if from_bottom {
                (last, first)
            } else {
                (first, last)
            };
            let mut widths = scale.widths(style.border_width);
            if !top {
                radii[0] = [0.; 2];
                radii[1] = [0.; 2];
                widths[0] = 0.;
            }
            if !bottom {
                radii[2] = [0.; 2];
                radii[3] = [0.; 2];
                widths[2] = 0.;
            }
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

    /// CSS Fragmentation 的默认 slice 语义。行内起止边的 padding 已在
    /// record_inline_ancestors 计入；断行的切口不再额外绘制边框和圆角。
    /// `clone` 时每个片段各是完整的盒（`paint_cloned_parts`）。
    fn paint_inline_surface(
        style: &ComputedStyle,
        scene: &mut Scene,
        scale: BoxScale,
        parts: &[Rect],
        viewport: [f64; 2],
    ) {
        if style.columns.decoration == crate::style::BoxDecorationBreak::Clone {
            Self::paint_cloned_parts(style, scene, scale, parts, viewport);
            return;
        }
        // 单段时两种书写模式的绘制相同，只有跨列的竖排片段需要沿 y 接回。
        if style.writing_mode.is_vertical() && parts.len() > 1 {
            Self::paint_vertical_inline_surface(style, scene, scale, parts, viewport);
            return;
        }
        let width = parts.iter().map(|part| part.width).sum();
        let rtl = style.direction == Direction::Rtl;
        let from_right = scale.edges([false, rtl, false, !rtl])[1];
        let mut advance = 0.;
        for (i, &part) in parts.iter().enumerate() {
            let offset = if from_right {
                width - advance - part.width
            } else {
                advance
            };
            advance += part.width;
            // 把各片段在行内轴上接回一条连续的装饰盒，再按本行的可见区域裁剪。
            // 逐片画单侧圆角会改变抗锯齿覆盖，渐变也会在每行开头重新开始。
            let ribbon = Rect {
                x: part.x - offset,
                width,
                ..part
            };
            let mut radii = scale.radii(style, ribbon);
            crate::style::shadow::enqueue(scene, style, part, false);
            let color = style.background_color;
            if crate::style::gradient::has_image(style) || (color[3] != 0 && radii != [[0.; 2]; 4])
            {
                let snap = |r| {
                    if scale.active {
                        r
                    } else {
                        crate::frame::snapped(r, 1.)
                    }
                };
                let clip = snap(part);
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: clip,
                        radii: [[0.; 2]; 4],
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
                if color[3] != 0 {
                    scene.commands.push(Command::Box {
                        rect: snap(ribbon),
                        radii,
                        widths: None,
                        color,
                        bleed: None,
                        transformed: false,
                        // 走 Skia 光栅流水线的背景色附带浮点源色（paint_color）。
                        source: style.background_paint_color().source,
                    });
                    // 旧协议没有裁剪指令，只导出本片段的填充矩形。
                    scene
                        .legacy
                        .push(DisplayItem::FillRect { rect: clip, color });
                }
                crate::style::gradient::enqueue(
                    scene,
                    style,
                    ribbon,
                    radii,
                    scale.active,
                    viewport,
                );
                scene.commands.push(Command::Pop);
            } else if color[3] != 0 {
                let source = style.background_paint_color().source;
                scene.background_item_source(part, radii, color, source, scale.active);
            }
            crate::style::shadow::enqueue(scene, style, part, true);
            let first = i == 0;
            let last = i + 1 == parts.len();
            let (left, right) = if from_right {
                (last, first)
            } else {
                (first, last)
            };
            let mut widths = scale.widths(style.border_width);
            if !left {
                radii[0] = [0.; 2];
                radii[3] = [0.; 2];
                widths[3] = 0.;
            }
            if !right {
                radii[1] = [0.; 2];
                radii[2] = [0.; 2];
                widths[1] = 0.;
            }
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

    /// CSS Fragmentation 3 §5.4：跨碎片容器的块盒逐段绘制。`slice` 先把各段在块轴上接回
    /// 未断开的整盒（背景、渐变与圆角按整盒求值），再按本段裁剪，断开处没有边框与圆角；
    /// `clone` 的每段各是一个完整的盒。`fill` 为 false 时不画背景色（根元素的背景已画到画布）。
    fn paint_block_fragments(
        style: &ComputedStyle,
        scene: &mut Scene,
        scale: BoxScale,
        parts: &[Rect],
        fill: bool,
        viewport: [f64; 2],
    ) {
        let flow = column_layout::Flow::of(style.writing_mode);
        let clone = style.columns.decoration == crate::style::BoxDecorationBreak::Clone;
        let total: f64 = parts.iter().map(|&part| flow.size(part)).sum();
        let (start_side, end_side) = (flow.start_side(), flow.end_side());
        let color = style.background_color;
        let mut consumed = 0.;
        for (i, &part) in parts.iter().enumerate() {
            let whole = if clone {
                part
            } else {
                let start = flow.start(part) - consumed;
                flow.with_range(part, start, start + total)
            };
            consumed += flow.size(part);
            let mut radii = scale.radii(style, whole);
            // slice：断开处的一侧不画阴影，阴影在那里按盒边裁齐并延伸过断口（Blink
            // `PaintNormalBoxShadow` 的 sides_to_include、`ClipToSides`、`AdjustRectForSideClipping`）。
            // clone：每段各是完整的盒。
            let mut include = [true; 4];
            if !clone {
                include[start_side] = i == 0;
                include[end_side] = i + 1 == parts.len();
            }
            crate::style::shadow::enqueue_sides(scene, style, part, false, include);
            let painted = fill && color[3] != 0;
            if !clone
                && (crate::style::gradient::has_image(style) || (painted && radii != [[0.; 2]; 4]))
            {
                let snap = |r| {
                    if scale.active {
                        r
                    } else {
                        crate::frame::snapped(r, 1.)
                    }
                };
                let clip = snap(part);
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: clip,
                        radii: [[0.; 2]; 4],
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
                if painted {
                    scene.commands.push(Command::Box {
                        rect: snap(whole),
                        radii,
                        widths: None,
                        color,
                        bleed: None,
                        transformed: false,
                        source: style.background_paint_color().source,
                    });
                    // 旧协议没有裁剪指令，只导出本段的填充矩形。
                    scene
                        .legacy
                        .push(DisplayItem::FillRect { rect: clip, color });
                }
                crate::style::gradient::enqueue(scene, style, whole, radii, scale.active, viewport);
                scene.commands.push(Command::Pop);
            } else {
                if painted {
                    let source = style.background_paint_color().source;
                    scene.background_item_source(part, radii, color, source, scale.active);
                }
                crate::style::gradient::enqueue(scene, style, part, radii, scale.active, viewport);
            }
            crate::style::shadow::enqueue_sides(scene, style, part, true, include);
            let mut widths = scale.widths(style.border_width);
            if !clone {
                for (side, kept) in [(start_side, i == 0), (end_side, i + 1 == parts.len())] {
                    if !kept {
                        widths[side] = 0.;
                        radii[side] = [0.; 2];
                        radii[(side + 1) % 4] = [0.; 2];
                    }
                }
            }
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

    fn paint_box_surface(
        &self,
        id: NodeId,
        canvas: NodeId,
        scene: &mut Scene,
        scale: BoxScale,
        rect: Rect,
    ) {
        let style = self.style(id);
        // CSS 2.2 §17.6.1.1：`empty-cells: hide` 的空单元格不绘制背景与边框。
        // `visibility` 不是 visible 的盒、因排版隐藏的盒也不绘制自身（visibility_paint.rs）。
        if self.hides_empty_cell(id) || !self.surface_paints(id) {
            return;
        }
        if style.display == Display::Inline {
            if let Some(parts) = self.tracks.fragments.get(&id) {
                let viewport = [self.viewport_width, self.viewport_height];
                Self::paint_inline_surface(style, scene, scale, parts, viewport);
                return;
            }
        } else if style.button.is_none() && style.table.role == crate::style::TableRole::Other {
            if let Some(parts) = self.tracks.fragments.get(&id) {
                let viewport = [self.viewport_width, self.viewport_height];
                Self::paint_block_fragments(style, scene, scale, parts, id != canvas, viewport);
                return;
            }
        }
        // 有渲染 legend 的 fieldset：背景、阴影与边框画在块起始侧内收后的盒上，边框在 legend 处
        // 断开（Blink `FieldsetPainter::PaintBoxDecorationBackground`）。
        let fieldset = self.fieldset_paint(id, rect, scale);
        let rect = fieldset.as_ref().map_or(rect, |f| f.decoration);
        let transformed = scale.active;
        let start = scene.command_count();
        let scaled_widths = scale.widths(style.border_width);
        crate::style::shadow::enqueue(scene, style, rect, false);
        let radii = scale.radii(style, rect);
        // 原生主题接手背景与边框的按钮和表单控件不再绘制 CSS 背景与边框。
        let native_button =
            style.button.is_some_and(|b| b.native()) || style.control.is_some_and(|c| c.themed());
        // 单个背景盒的下标：渗色规避写在这条命令上（表格行组与分片的内联盒不做）。
        let mut background = None;
        if !native_button && id != canvas && style.background_color[3] > 0 {
            if matches!(
                style.table.role,
                crate::style::TableRole::Header
                    | crate::style::TableRole::Group
                    | crate::style::TableRole::Footer
                    | crate::style::TableRole::Row
            ) {
                self.paint_table_background(id, scene, transformed);
            } else if let Some(parts) = self.tracks.fragments.get(&id) {
                // 跨栏的块按栏分段画底色（与 fl-tree/2 的逐段矩形一致）。
                let source = style.background_paint_color().source;
                for &part in parts {
                    let (area, inner) =
                        crate::style::gradient::color_area(style, part, radii, transformed)
                            .unwrap_or((part, radii));
                    scene.background_item_source(
                        area,
                        inner,
                        style.background_color,
                        source,
                        transformed,
                    );
                }
            } else {
                let index = scene.command_count();
                // 走 Skia 光栅流水线的背景色附带浮点源色（paint_color）。
                let source = style.background_paint_color().source;
                // background-clip 为 padding-box / content-box 时底色只铺到对应的盒；
                // 渗色规避只针对铺到边框盒的背景。
                let clipped = crate::style::gradient::color_area(style, rect, radii, transformed);
                let (area, inner) = clipped.unwrap_or((rect, radii));
                scene.background_item_source(
                    area,
                    inner,
                    style.background_color,
                    source,
                    transformed,
                );
                if clipped.is_none() && scene.command_count() > index {
                    background = Some(index);
                }
            }
        }
        // 背景图片层（渐变与 url）画在底色之上、边框之下；传播到画布的背景由画布绘制。
        let viewport = [self.viewport_width, self.viewport_height];
        let parts = self.tracks.fragments.get(&id).map(Vec::as_slice);
        if id != canvas {
            for &part in parts.unwrap_or(std::slice::from_ref(&rect)) {
                crate::style::gradient::enqueue(scene, style, part, radii, transformed, viewport);
            }
        }
        // 列组与列的背景位于表格背景之上、行组背景之下（CSS 2.2 §17.5.1）。
        if style.table.role == crate::style::TableRole::Table {
            self.paint_table_columns(id, scene, transformed);
        }
        crate::style::shadow::enqueue(scene, style, rect, true);
        let [t, r, b, l] = scaled_widths;
        // FieldsetPainter：`ClipOut(ToPixelSnappedRect(legend_cutout_rect))` 之后才画边框
        // （含 border-image），legend 处的边框被挖掉。变换后的盒不在局部像素网格上，不吸附。
        let cutout = fieldset.filter(|_| {
            !native_button
                && (style.border_width.iter().any(|&w| w > 0.)
                    || style.image.border_image.source.is_some())
        });
        if let Some(f) = &cutout {
            let clip = if transformed {
                f.cutout
            } else {
                let c = f.cutout;
                let [x, y, w, h] =
                    crate::pixel_snap::to_pixel_snapped_rect([c.x, c.y, c.width, c.height]);
                Rect {
                    x: f64::from(x),
                    y: f64::from(y),
                    width: f64::from(w),
                    height: f64::from(h),
                }
            };
            scene.commands.push(Command::PushOutside {
                clip: crate::frame::Clip {
                    rect: clip,
                    radii: [[0.; 2]; 4],
                    transform: None,
                },
            });
        }
        // border-image 加载成功时取代普通边框（CSS Backgrounds 3 §6）。
        let border_image = !native_button
            && style.image.border_image.source.is_some()
            && replaced_paint::paint_border_image(scene, style, rect, transformed);
        let paints_border = !native_button
            && !border_image
            && style.border_width.iter().any(|&w| w > 0.)
            && (transformed || !self.cell_uses_table_grid(id));
        let mut border_outer = rect;
        if paints_border {
            // 折叠边框以单元格盒的边沿为中线，绘制端的环形边框从外沿向内填充。
            let outer = if style.table.collapse && style.table.role == crate::style::TableRole::Cell
            {
                Rect {
                    x: rect.x - l / 2.,
                    y: rect.y - t / 2.,
                    width: rect.width + (l + r) / 2.,
                    height: rect.height + (t + b) / 2.,
                }
            } else {
                rect
            };
            let edges = style
                .button
                .map_or_else(|| style.border_edges(), |button| button.edges(style));
            let start = scene.commands.len();
            scene.border_item(outer, radii, scaled_widths, scale.edges(edges), transformed);
            if style.button.is_none() {
                scene.fill_paint_sources(start, &style.border_source_table());
            }
            border_outer = outer;
        }
        if cutout.is_some() {
            scene.commands.push(Command::Pop);
        }
        if let Some(index) = background {
            // BoxDecorationData::ComputeBleedAvoidance：边的线型、零宽边的颜色、是否文档根元素
            // 都在这里取得；合并边框（单元格边框不由盒自己画）不算 should_paint_border。
            let edges = scale.edges(style.border_edges());
            let styles = scale.edges(style.bleed_edge_styles());
            let input = crate::paint_hints::BleedInput {
                paint_background: true,
                document_element: self.dom.document_element() == Some(id),
                paint_border: paints_border && !style.table.collapse,
                radii,
                edges: std::array::from_fn(|i| crate::paint_hints::BleedEdge {
                    width: scaled_widths[i],
                    color: edges[i].color,
                    style: styles[i],
                }),
            };
            let avoidance = crate::paint_hints::bleed_avoidance(&input);
            scene.set_background_bleed(index, avoidance, border_outer, scaled_widths, transformed);
        }
        if let Some(button) = style.button {
            button.paint(scene, rect);
        }
        if let Some(control) = style.control {
            control.paint(scene, rect, style);
        }
        if transformed {
            scene.mark_transformed(start);
        }
    }

    fn collect_paint_layers(&self, root: NodeId, out: &mut Vec<(i32, NodeId)>) {
        if self.reflow_absent(root) {
            return;
        }
        if self.vector_images.contains_key(&root) || self.skips_contents(root) {
            return;
        }
        let closed =
            self.dom.tag_name(root) == Some("details") && self.dom.attr(root, "open").is_none();
        for &child in &self.dom.node(root).children {
            if self.dom.tag_name(child).is_none() {
                continue;
            }
            if closed && self.dom.tag_name(child) != Some("summary") {
                continue;
            }
            if self.style(child).display != Display::None {
                if let Some(level) = self.paint_level(child) {
                    out.push((level, child));
                }
                // auto 定位盒的后代仍然参与所在层叠上下文的排序。
                if !self.forms_paint_group(child) {
                    self.collect_paint_layers(child, out);
                }
            }
            if closed {
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_node(
        &self,
        id: NodeId,
        canvas: NodeId,
        runs: &mut PaintRuns,
        scene: &mut Scene,
        parent_scale: Option<BoxScale>,
        in_flow: bool,
        background_done: bool,
    ) {
        // 分页续排时本段没有排版的子树（按摘要跳过或在窗口之外）没有任何几何。
        if self.reflow_absent(id) {
            return;
        }
        if matches!(self.dom.node(id).kind, NodeKind::Text(_)) {
            if self.text_paints(id) {
                // text-shadow 是继承属性，文字节点用所在元素的计算值。
                let shadows = self
                    .dom
                    .node(id)
                    .parent
                    .and_then(|p| self.styles.get(&p))
                    .map(ComputedStyle::used_text_shadows)
                    .unwrap_or_default();
                scene.text_shadowed(runs, id, &shadows);
            }
            return;
        }
        if self.dom.tag_name(id).is_none() {
            return;
        }
        let style = self.style(id);
        if style.display == Display::None
            || self.hidden_by_layout.contains(&id)
            || self.overflow.truncated.contains(&id)
        {
            return;
        }
        let paints_self = style.visibility.paints();
        if in_flow && self.paint_level(id).is_some() {
            return;
        }
        // 非定位浮动已在所属块的浮动阶段原子绘制。
        if in_flow && self.painted_as_float(id) {
            return;
        }
        let filter_start = scene.commands.len();
        let transformable = self.transformable(id);
        if let Some(surface) = self.rotated.get(&id) {
            // iframe 作为整体表面：子文档随同一仿射嵌入（见 rotated_surface）。
            // 命中区域由 map_general_geometry 取表面自身的旋转矩形。
            scene.paint_order.push(id);
            let frame = self.subframes.get(&id).map(|frame| (frame, self.fonts));
            surface.paint(scene, style, frame);
            crate::style::svg_color::finish(scene, filter_start, &style.color_filters);
            return;
        }
        let ops = if transformable {
            style.transforms.as_slice()
        } else {
            &[]
        };
        let scale = BoxScale::descend(parent_scale, ops);
        // CSS Transforms §3：不可逆矩阵不产生可见内容，但仍保留几何记录。
        if !scale.invertible() {
            return;
        }
        let transformed = scale.active;
        // 一般变换：整棵子树在局部坐标绘制，外面包一层 push_transform。
        let group = match self.begin_general_group(id, scene) {
            transform_layout::GroupState::Skip => return,
            state => state,
        };
        // Filter Effects 1 §1 / Compositing 1 §3：滤镜 → clip-path → 透明度 → 混合模式。
        // 透明度、混合模式与背景滤镜合在外层 push_effect，滤镜在 clip-path 之内单独一层。
        let effect_box = self
            .paint_boxes
            .get(&id)
            .or_else(|| self.box_rects.get(&id))
            .copied();
        let outer = style.has_outer_effect();
        let translucent = style.opacity < 1. && !outer;
        if outer {
            let backdrop = effect_box
                .map(|rect| {
                    crate::style::fx_style::frame_ops(
                        &style.fx.backdrop,
                        style.color,
                        self.dom,
                        rect,
                        scene,
                    )
                })
                .unwrap_or_default();
            scene.commands.push(Command::PushEffect {
                opacity: style.opacity,
                blend: style.fx.blend,
                filter: Vec::new(),
                backdrop,
                clip: effect_box.map(|rect| Clip {
                    rect,
                    radii: scale.radii(style, rect),
                    transform: None,
                }),
            });
        } else if translucent {
            scene.commands.push(Command::Push {
                opacity: style.opacity,
                clip: None,
                fold: false,
                transformed: false,
            });
        }
        // clip-path 在透明组之内、背景与盒阴影之前生效，裁剪整个层叠上下文（含层级子项）。
        let shaped = style.has_clip_path() && self.push_clip_path(id, style, scale, scene);
        let filter_layer = (!style.fx.filter.is_empty()).then(|| {
            let filter = effect_box
                .map(|rect| {
                    crate::style::fx_style::frame_ops(
                        &style.fx.filter,
                        style.color,
                        self.dom,
                        rect,
                        scene,
                    )
                })
                .unwrap_or_default();
            scene.commands.push(Command::PushEffect {
                opacity: 1.,
                blend: crate::frame::BlendMode::Normal,
                filter,
                backdrop: Vec::new(),
                clip: None,
            });
            scene.commands.len() - 1
        });
        // 附录 E：负层级在根背景之后、块背景之前；0 层与正层级在全部流内内容之后。
        let mut layers = Vec::new();
        if self.forms_paint_group(id) {
            self.collect_paint_layers(id, &mut layers);
            layers.sort_by_key(|&(level, _)| level);
        }
        let first_normal = layers.partition_point(|&(level, _)| level < 0);
        let mut negatives_done = false;
        let mut phases_done = background_done;
        let mut clipped = false;
        if let Some(&rect) = self
            .paint_boxes
            .get(&id)
            .or_else(|| self.box_rects.get(&id))
        {
            scene.paint_order.push(id);
            if !background_done {
                self.paint_box_surface(id, canvas, scene, scale, rect);
            }
            self.paint_layers(&layers[..first_normal], id, canvas, runs, scene, scale);
            negatives_done = true;
            #[cfg(all(windows, feature = "windows-skia"))]
            if !style.position.out_of_flow() && !transformed && !scene.isolate_scroll {
                use crate::style::Overflow::{Auto, Scroll};
                let scroll_x = matches!(style.overflow_x, Auto | Scroll);
                let scroll_y = matches!(style.overflow_y, Auto | Scroll);
                if scroll_x || scroll_y {
                    let [t, r, b, l] = scale.widths(style.border_width);
                    let inner = Rect {
                        x: rect.x + l,
                        y: rect.y + t,
                        width: (rect.width - l - r).max(0.),
                        height: (rect.height - t - b).max(0.),
                    };
                    let right = if scroll_x {
                        (inner.x + inner.width).round()
                    } else {
                        f64::INFINITY
                    };
                    let bottom = if scroll_y {
                        (inner.y + inner.height).round()
                    } else {
                        f64::INFINITY
                    };
                    scene.isolate_scroll = scene
                        .can_composite_scroll(style.background_color[3] == 255)
                        && self.scrolls_past(id, [right, bottom]);
                }
            }
            if let Some(clip) = self.overflow_clip(id, scale) {
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(clip),
                    fold: false,
                    transformed: false,
                });
                clipped = true;
            }
            // 附录 E 第 4、5 步：流内块级后代背景，再到非定位浮动，均早于行内内容。
            if !phases_done {
                self.paint_block_backgrounds(id, canvas, scene, scale);
                self.paint_floats(id, canvas, runs, scene, scale);
                phases_done = true;
            }
            if paints_self {
                self.paint_marker(id, rect, scene);
            }
            // Blink `EmbeddedContentPainter`：visibility 不是 visible 的 iframe 不绘制子文档。
            if let Some(frame) = self.subframes.get(&id).filter(|_| paints_self) {
                // 内容盒：边框与内边距都按当前缩放换算；未变换时与排版时一样对齐到 CSS 像素网格。
                let [t, r, b, l] = scale.widths(style.border_width);
                let radii = scale.radii(style, rect);
                let inner = Rect {
                    x: rect.x + l,
                    y: rect.y + t,
                    width: (rect.width - l - r).max(0.),
                    height: (rect.height - t - b).max(0.),
                };
                let [pt, pr, pb, pl] = scale.widths(style.padding);
                let mut content = Rect {
                    x: inner.x + pl,
                    y: inner.y + pt,
                    width: (inner.width - pl - pr).max(0.),
                    height: (inner.height - pt - pb).max(0.),
                };
                if !transformed {
                    content = crate::frame::snapped(content, 1.);
                }
                let radii = crate::style::inset_radii(radii, [t + pt, r + pr, b + pb, l + pl]);
                // 负缩放（镜像）的祖先变换同样作用在子文档上：子帧绕内容盒中心翻转。内容盒与内圆角
                // 已是视口里的物理方位，圆角翻回局部方位后交给仿射，裁剪映射时再翻到物理方位。
                let [fx, fy] = scale.signs();
                let outer = [
                    fx,
                    0.,
                    0.,
                    fy,
                    if fx < 0. {
                        2. * content.x + content.width
                    } else {
                        0.
                    },
                    if fy < 0. {
                        2. * content.y + content.height
                    } else {
                        0.
                    },
                ];
                let radii = crate::frame::mirror_corners(radii, [fx < 0., fy < 0.]);
                scene.embed(frame, content, radii, self.fonts, outer);
            }
            let tag = self.dom.tag_name(id).filter(|_| paints_self);
            if matches!(tag, Some("img" | "video")) {
                // 替换元素的图片内容：object-fit / object-position 与 Blink 的源矩形收缩。
                if let Some(sel) = self.image_sources.get(&id) {
                    let content = crate::inline_svg::content_box(rect, style);
                    let natural = crate::images::Intrinsic::of_selected(self.dom, id, Some(sel));
                    replaced_paint::paint_replaced_image(
                        scene,
                        &sel.url,
                        content,
                        &natural,
                        &style.image,
                        transformed,
                    );
                }
            }
            let image = match tag {
                Some("svg") => self.vector_images.get(&id).map(String::as_str),
                _ => None,
            };
            if let Some(src) = image {
                let mut dst = crate::inline_svg::content_box(rect, style);
                if !transformed {
                    // 内联矢量容器仅对齐原点，保留 viewBox 的浮点比例。
                    dst.x = (dst.x + 0.5).floor();
                    dst.y = (dst.y + 0.5).floor();
                }
                scene.image(src, dst);
            }
        }
        if !negatives_done {
            self.paint_layers(&layers[..first_normal], id, canvas, runs, scene, scale);
        }
        if !phases_done {
            self.paint_block_backgrounds(id, canvas, scene, scale);
            self.paint_floats(id, canvas, runs, scene, scale);
        }
        if paints_self {
            scene.text_shadowed(runs, id, &style.used_text_shadows());
        }
        let children = &self.dom.node(id).children;
        if self.dom.tag_name(id) == Some("details") && self.dom.attr(id, "open").is_none() {
            if let Some(&summary) = children
                .iter()
                .find(|&&c| self.dom.tag_name(c) == Some("summary"))
            {
                self.paint_node(
                    summary,
                    canvas,
                    runs,
                    scene,
                    transformed.then_some(scale),
                    true,
                    false,
                );
            }
        } else if !self.vector_images.contains_key(&id) && !self.skips_contents(id) {
            // 内联 SVG 的图形由同一张图片绘制，不能重复作为 HTML 盒绘制。
            // 块级后代背景与浮动已在上面的阶段绘制，这里只剩前景。
            for &child in children {
                self.paint_node(
                    child,
                    canvas,
                    runs,
                    scene,
                    transformed.then_some(scale),
                    true,
                    self.prepaint_background(style, child),
                );
            }
        }
        if !transformed
            && style.table.role == crate::style::TableRole::Table
            && style.table.collapse
        {
            self.paint_table_grid(id, scene);
        }
        // 图层不在本元素的裁剪图层内绘制，各自按包含块链重放裁剪。
        if clipped {
            stacking::pop_clip(scene);
        }
        self.paint_layers(&layers[first_normal..], id, canvas, runs, scene, scale);
        if filter_layer.is_some() {
            scene.commands.push(Command::Pop);
        }
        if shaped {
            scene.commands.push(Command::Pop);
        }
        if translucent || outer {
            scene.commands.push(Command::Pop);
        }
        if matches!(group, transform_layout::GroupState::Pushed) {
            scene.commands.push(Command::Pop);
        }
        // 颜色矩阵已烘焙进单幅 SVG 图片时，滤镜层不再重复运行它们。
        if crate::style::svg_color::finish(scene, filter_start, &style.color_filters) {
            if let Some(Command::PushEffect { filter, .. }) =
                filter_layer.and_then(|i| scene.commands.get_mut(i))
            {
                filter.retain(|op| !matches!(op, crate::frame::FilterOp::Matrix { .. }));
            }
        }
    }

    /// CSS Masking 1 §5：clip-path 裁剪元素自身与全部后代（含背景、盒阴影）。
    /// 局部几何先按变换前的边框盒求值，再按两轴比例映射到视口。
    /// 没有布局盒的元素暂不裁剪。返回是否压入了裁剪图层。
    fn push_clip_path(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        scale: BoxScale,
        scene: &mut Scene,
    ) -> bool {
        use crate::{frame::PathVerb, style::clip_path::Resolved};
        let Some(&rect) = self
            .paint_boxes
            .get(&id)
            .or_else(|| self.box_rects.get(&id))
        else {
            return false;
        };
        let [sx, sy] = scale.factors();
        let Some(shape) = style.resolved_clip_path(rect.width / sx.abs(), rect.height / sy.abs())
        else {
            return false;
        };
        // 比例为负时，局部原点落在映射后矩形的另一端。
        let ox = if sx < 0. { rect.x + rect.width } else { rect.x };
        let oy = if sy < 0. {
            rect.y + rect.height
        } else {
            rect.y
        };
        let map = |[x, y]: [f64; 2]| [ox + x * sx, oy + y * sy];
        match shape {
            Resolved::RoundRect {
                rect: [x, y, w, h],
                radii,
            } => {
                let [x0, y0] = map([x, y]);
                let [x1, y1] = map([x + w, y + h]);
                let mut corners = radii.map(|[rx, ry]| [rx * sx.abs(), ry * sy.abs()]);
                if sx < 0. {
                    corners.swap(0, 1);
                    corners.swap(2, 3);
                }
                if sy < 0. {
                    corners.swap(0, 3);
                    corners.swap(1, 2);
                }
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: Rect {
                            x: x0.min(x1),
                            y: y0.min(y1),
                            width: (x1 - x0).abs(),
                            height: (y1 - y0).abs(),
                        },
                        radii: corners,
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
            }
            Resolved::Path { rule, verbs } => {
                let path = verbs
                    .into_iter()
                    .map(|verb| match verb {
                        PathVerb::Move { to } => PathVerb::Move { to: map(to) },
                        PathVerb::Line { to } => PathVerb::Line { to: map(to) },
                        PathVerb::Quad { ctrl, to } => PathVerb::Quad {
                            ctrl: map(ctrl),
                            to: map(to),
                        },
                        PathVerb::Cubic { ctrl, to } => PathVerb::Cubic {
                            ctrl: ctrl.map(map),
                            to: map(to),
                        },
                        PathVerb::Close => PathVerb::Close,
                    })
                    .collect();
                scene.commands.push(Command::PushPath {
                    fill_rule: rule,
                    path,
                    antialias: true,
                });
            }
        }
        true
    }

    /// 水平平移可见子树（跳过 `display: none` 节点），用于竖排右对齐与水平外边距折叠对齐。
    fn shift_subtree_x(&mut self, root: NodeId, dx: f64) {
        if self.reflow_absent(root) {
            return;
        }
        self.display_items.transform(root, 1., 1., dx, 0.);
        self.exclusions.shift_node(root, dx, 0.);
        if self.style(root).display == Display::None {
            return;
        }
        // display:contents 只移动子内容，元素自身没有可平移的盒。
        if self.style(root).display != Display::Contents {
            if let Some(parts) = self.tracks.fragments.get_mut(&root) {
                for part in parts {
                    part.x = snap_layout_unit(part.x + dx);
                }
            }
            if let Some(rect) = self.box_rects.get_mut(&root) {
                rect.x = snap_layout_unit(rect.x + dx);
            }
            if let Some(p) = self.oof_static.get_mut(&root) {
                if matches!(p.anchor, OofAnchor::Abs) {
                    p.dx += dx;
                }
            }
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.shift_subtree_x(c, dx),
                NodeKind::Text(_) => {
                    self.display_items.transform(c, 1., 1., dx, 0.);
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
        if self.reflow_absent(root) {
            return;
        }
        self.display_items.transform(root, 1., 1., 0., dy);
        self.exclusions.shift_node(root, 0., dy);
        if self.style(root).display == Display::None {
            return;
        }
        // display:contents 只移动子内容，元素自身没有可平移的盒。
        if self.style(root).display != Display::Contents {
            if let Some(parts) = self.tracks.fragments.get_mut(&root) {
                for part in parts {
                    part.y = snap_layout_unit(part.y + dy);
                }
            }
            if let Some(rect) = self.box_rects.get_mut(&root) {
                rect.y = snap_layout_unit(rect.y + dy);
            }
            if let Some(p) = self.oof_static.get_mut(&root) {
                if matches!(p.anchor, OofAnchor::Abs) {
                    p.dy += dy;
                }
            }
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.shift_subtree_y(c, dy),
                NodeKind::Text(_) => {
                    self.display_items.transform(c, 1., 1., 0., dy);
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
        self.layout_inline_children_with_marker(
            container_id,
            children,
            origin_x,
            origin_y,
            max_width,
            None,
        )
    }

    fn layout_inline_children_with_marker(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        origin_x: f64,
        origin_y: f64,
        max_width: f64,
        marker_width: Option<f64>,
    ) -> InlineResult {
        // 块流里放下的首字下沉（initial_letter.rs）只交给紧随其后的这一个行内格式化上下文。
        let letter = self.lines.initial_letter.take();
        let first_line = self.first_line_for(container_id, children);
        self.layout_inline_lines(
            container_id,
            children,
            (origin_x, origin_y, max_width),
            marker_width,
            first_line,
            letter,
        )
    }

    /// 行内格式化上下文本体。`first_line` 为首个格式化行换用的首行样式（`::first-line`），
    /// `letter` 为块流里已放下的首字下沉使首行下移的量。
    fn layout_inline_lines(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        (origin_x, origin_y, max_width): (f64, f64, f64),
        marker_width: Option<f64>,
        first_line: Option<inline_lines::FirstLine>,
        letter: Option<f64>,
    ) -> InlineResult {
        // 只属于这一层行内内容；须在原子行内盒等嵌套排版之前取走。
        let anonymous_after_sibling = std::mem::take(&mut self.anonymous_after_sibling);
        let mut container_style = self.style(container_id).clone();
        let inline_lines::Collected {
            mut items,
            buf: logical_buf,
            mut collapsed,
            anchors: mut float_anchors,
        } = self.collect_line_items(container_id, children, marker_width);
        if items.is_empty() {
            // 没有行盒：段内浮动都是前导浮动，放在本段的起点（Blink `PositionLeadingFloats`）。
            for &(f, _) in &float_anchors {
                self.place_float(f, origin_x, max_width, origin_y);
            }
            // 空白折叠使匿名行完全消失，空行内片段仍保留其流内位置。
            let rtl = container_style.direction == Direction::Rtl;
            for mark in &collapsed {
                match *mark {
                    CollapsedMark::EmptyInline { elem, .. } => {
                        self.box_rects.insert(
                            elem,
                            Rect {
                                x: origin_x,
                                y: origin_y,
                                ..zero_rect()
                            },
                        );
                    }
                    // 没有行盒时静态位置在内容区的行首。
                    CollapsedMark::OutOfFlow { elem, .. } => {
                        let x = if rtl { origin_x + max_width } else { origin_x };
                        self.oof_static.insert(
                            elem,
                            OofStatic {
                                anchor: OofAnchor::Abs,
                                dx: x,
                                dy: origin_y,
                                rtl,
                            },
                        );
                    }
                    CollapsedMark::Space { .. } => {}
                }
            }
            return InlineResult {
                height: 0.0,
                line_count: 0,
                first_baseline: None,
                last_baseline: None,
            };
        }

        // 首字下沉（Blink `InlineLayoutAlgorithm::PositionLeadingFloats` 对 initial letter box
        // 的处理）：行首的 ::first-letter 下沉盒先于各行放置，登记排除区（floats.rs），首行
        // 按它的块向调整下移；首行起始处已由下沉盒占据，容器的 text-indent 不再计入
        // （缩进含在下沉盒的位置里）。
        let mut letter = letter;
        if letter.is_none() {
            let lead = items
                .iter()
                .take_while(|it| matches!(it.payload, InlinePayload::ListMarker { .. }))
                .count();
            if let Some(&(f, at)) = float_anchors.first() {
                if at <= lead
                    && self.style(f).initial_letter().is_some()
                    && self.place_initial_letter(f, container_id, origin_x, max_width, origin_y)
                {
                    float_anchors.remove(0);
                    letter = self.lines.initial_letter.take();
                }
            }
        }
        let mut first_line = first_line;
        let letter_overlay = letter.map(|_| {
            container_style.text_indent = crate::style::LengthPercentage::Px(0.);
            if let Some(c) = first_line
                .as_mut()
                .and_then(|line| line.overlay.get_mut(&container_id))
            {
                c.text_indent = crate::style::LengthPercentage::Px(0.);
            }
            let mut overlay = self.lines.overlay.clone();
            overlay.insert(container_id, container_style.clone());
            std::mem::replace(&mut self.lines.overlay, overlay)
        });
        let lines_y = origin_y + letter.unwrap_or(0.);

        self.measure_atomics(&items, max_width);
        // 段内带浮动时首行样式不另行断行（段内浮动要随行重放，见 floats.rs）。
        let mut first_line = first_line.filter(|_| float_anchors.is_empty());
        // 首行样式：首行用首行样式重新收集、整形并断行，其余各行从首行断点续断
        // （inline_lines.rs）；逐行可用区间同样取本 BFC 的排除区。
        let planned = first_line.take().and_then(|line| {
            self.plan_first_line(
                container_id,
                children,
                marker_width,
                (&items, &logical_buf, &collapsed),
                (origin_x, lines_y, max_width),
                line,
            )
        });
        let (lines, slots) = if let Some(plan) = planned {
            items = plan.collected.items;
            collapsed = plan.collected.collapsed;
            first_line = Some(plan.first_line);
            (plan.lines, plan.slots)
        } else if max_width.is_finite()
            && (!float_anchors.is_empty()
                || self
                    .exclusions
                    .max_bottom()
                    .is_some_and(|bottom| bottom > lines_y))
        {
            self.break_lines_around_floats(
                container_id,
                &mut items,
                &logical_buf,
                origin_x,
                lines_y,
                max_width,
                &mut collapsed,
                marker_width,
                anonymous_after_sibling,
                &float_anchors,
            )
        } else {
            let lines = self.wrap_inline_lines(
                container_id,
                &mut items,
                &logical_buf,
                max_width,
                false,
                &mut collapsed,
                None,
            );
            (lines, Vec::new())
        };

        // 1. 逐行求行盒高度与基线。
        let (geoms, y, annot_end) = self.line_geoms(
            container_id,
            &container_style,
            &lines,
            &items,
            lines_y,
            marker_width,
            anonymous_after_sibling,
            &slots,
            first_line.as_ref(),
        );
        self.horizontal_annotation_end = annot_end;

        // 2. 逐行排版，再为跨行尾随折叠空格定位下一行首逻辑字符的光标位置（支持混排 bidi）。
        // CSS Fragmentation §5.4：各行的行内边框盒分别绘制。只有几何转储
        // 需要联合矩形，过早合并会把两行之间和其它文字的背景一起覆盖。
        let mut fragments: BTreeMap<NodeId, Vec<Rect>> = BTreeMap::new();
        let mut split_anchors: Vec<client_rects::LineAnchor> = Vec::new();
        self.reset_text_items(&items);
        let line_count = lines.len();
        let mut track = Vec::new();
        let mut track_starts = Vec::new();
        let mut line_edges: Vec<(f64, f64)> = Vec::with_capacity(line_count);
        // `unicode-bidi: plaintext` 各段的基础方向：同一段的各行共用（见 plaintext_line_direction）。
        let mut plaintext_paragraph = None;
        for (line_idx, line) in lines.iter().enumerate() {
            if self.tracks.enabled {
                track.push((geoms[line_idx].top - origin_y, self.display_items.len()));
                track_starts.push(line_start_offset(&items, line.range.start));
            }
            let is_last_line = line_idx + 1 == line_count;
            let trim_end = trim_trailing_spaces(&items, line.range.start, line.range.end);
            let merged = rejoin_cluster_fragments(&items[line.range.start..trim_end]);
            // `box-decoration-break: clone` 的行内盒在本行断开的一侧也有完整的盒边。
            let cloned =
                self.clone_line_edges(container_id, &items, line.range.clone(), merged.as_ref());
            let line_items = cloned.as_deref().unwrap_or(merged.as_ref());
            if line_items.is_empty() {
                line_edges.push((origin_x, origin_x));
                continue;
            }
            // 首行：换用首行样式放置，先画首行盒背景，装饰线加入首行盒一层（inline_lines.rs）。
            let line_style = first_line.clone().filter(|_| line_idx == 0);
            let first_style = line_style
                .as_ref()
                .and_then(|f| f.overlay.get(&container_id).cloned());
            let base_style = first_style.as_ref().unwrap_or(&container_style);
            // `unicode-bidi: plaintext`：每段按首个强字符决定本行的基础方向，
            // text-align 的 start / end 与缩进随之翻转（Blink `LineInfo::BaseDirection`）。
            let line_style_owned;
            let container_style = match self.plaintext_line_direction(
                &items,
                line.range.start,
                base_style,
                &mut plaintext_paragraph,
            ) {
                Some(dir) if dir != base_style.direction => {
                    let mut flipped = base_style.clone();
                    flipped.direction = dir;
                    line_style_owned = flipped;
                    &line_style_owned
                }
                _ => base_style,
            };
            let indent = line_indent(container_style, max_width, line_idx == 0);
            // 制表位原点：缩进 + 浮动让出的偏移（与断行一致，见 `tab_stops`）。
            let tab_origin = indent
                + slots.get(line_idx).map_or(0., |slot| {
                    if container_style.direction == Direction::Rtl {
                        (max_width - slot.offset - slot.width).max(0.)
                    } else {
                        slot.offset.max(0.)
                    }
                });
            // 浮动逐行排除区：本行在自己的可用区间内对齐与两端对齐。
            let (origin_x, max_width) = match slots.get(line_idx) {
                Some(slot) => (origin_x + slot.offset, slot.width),
                None => (origin_x, max_width),
            };
            let content_left = origin_x;
            let content_right = origin_x + max_width;
            let origin_x = if container_style.direction == Direction::Ltr {
                origin_x + indent
            } else {
                origin_x
            };
            let max_width = (max_width - indent).max(0.);
            let mut inline_elem_bounds = BTreeMap::new();
            let saved_overlay = line_style
                .as_ref()
                .map(|f| std::mem::replace(&mut self.lines.overlay, f.overlay.clone()));
            if let Some(f) = &line_style {
                self.lines.paint = Some((container_id, f.pseudo.clone()));
                if let Some(first) = line_items.first() {
                    self.paint_first_line_box(
                        f,
                        first.paint_owner(),
                        content_left,
                        content_right - content_left,
                        geoms[line_idx].baseline,
                    );
                }
            }
            let line_paint_start = self.display_items.len();
            let mut line_frags = client_rects::LineFragments::default();
            let has_ruby = line_items
                .iter()
                .any(|it| matches!(it.payload, InlinePayload::RubyColumn { .. }));
            let edges = if has_ruby {
                let before = self.cluster_rect_counts(line_items);
                let edges = self.place_single_line_with_ruby(
                    line_items,
                    ParagraphContext::around(&items, line.range.start, trim_end)
                        .with_tab_origin(tab_origin),
                    container_style,
                    origin_x,
                    geoms[line_idx],
                    max_width,
                    &mut inline_elem_bounds,
                );
                self.record_texts_since(line_items, &before);
                edges
            } else {
                self.place_single_line(
                    line_items,
                    ParagraphContext::around(&items, line.range.start, trim_end)
                        .with_tab_origin(tab_origin),
                    items.get(line.range.end),
                    container_id,
                    container_style,
                    origin_x,
                    geoms[line_idx],
                    max_width,
                    is_last_line,
                    line.trim_start,
                    line.hyphen_owner,
                    &mut inline_elem_bounds,
                    &mut line_frags,
                )
            };
            if let Some(saved) = saved_overlay {
                self.lines.overlay = saved;
                self.lines.paint = None;
            }
            if line_idx == 0 && marker_width.is_some() {
                let delta = if container_style.direction == Direction::Rtl {
                    edges.1 - content_right
                } else {
                    edges.0 - content_left
                };
                self.marker_edges
                    .insert(container_id, (delta, geoms[0].baseline - origin_y));
            }
            if has_ruby {
                for (elem_id, rect) in inline_elem_bounds {
                    if elem_id != container_id {
                        fragments.entry(elem_id).or_default().push(rect);
                    }
                }
            } else {
                // 行尾被折叠空白里打开、生成盒片段的行内盒仍在本行留下起始边片段。
                self.record_trailing_open_edges(
                    &items,
                    trim_end..line.range.end,
                    container_id,
                    container_style.direction,
                    edges,
                    geoms[line_idx],
                    &mut line_frags,
                );
                self.flush_line_texts(&mut line_frags);
                // 同一行内被双向重排隔开的视觉段各是一个盒片段（按视觉顺序）。
                for (elem_id, parts) in std::mem::take(&mut line_frags.boxes) {
                    if elem_id != container_id {
                        fragments.entry(elem_id).or_default().extend(parts);
                    }
                }
            }
            // text-overflow 与 -webkit-line-clamp 的截断（只影响绘制，不改行盒几何）。
            // 放在本行文本片段项写入之后：截断副本与省略号片段项排在原片段项之后。
            self.finish_line_overflow(overflow_layout::LineOverflow {
                container_id,
                style: container_style,
                paint_start: line_paint_start,
                line_left: origin_x,
                line_width: max_width,
                edges,
                line_items,
                more_lines: !is_last_line,
                last_child: children.last().copied(),
                block_end: geoms[line_idx].bottom,
                axis: overflow_layout::LineAxis::Horizontal(geoms[line_idx]),
            });
            // 块包在行内：容器本身是行内盒，匿名块里的每行也是它的一个片段。
            if container_style.display == Display::Inline {
                let m = self.resolve_font_metrics(container_style);
                let top = container_style.padding[0] + container_style.border_width[0];
                let bottom = container_style.padding[2] + container_style.border_width[2];
                let rect = Rect {
                    x: snap_layout_unit(edges.0),
                    y: snap_layout_unit(geoms[line_idx].baseline - m.ascent - top),
                    width: snap_layout_unit((edges.1 - edges.0).max(0.)),
                    height: snap_layout_unit(m.ascent + m.descent + top + bottom),
                };
                if let Some(anchor) = self.anchor_line(line_items, rect) {
                    split_anchors.push(anchor);
                }
            }
            line_edges.push(edges);
        }

        // CSS Text 3 / Blink `Range::getClientRects()`：断行处被折叠的行尾空格在当前行尾
        // 与下一行首个逻辑字素簇的逻辑起点各产出零宽矩形。
        if !track.is_empty() {
            track.push((y - origin_y, self.display_items.len()));
            self.tracks.lines.insert(container_id, track);
            self.tracks.line_starts.insert(container_id, track_starts);
        }
        self.emit_wrapped_space_rects(
            &items,
            &lines,
            &line_edges,
            &geoms,
            &container_style,
            origin_x,
            max_width,
            first_line.as_ref().map(|f| &f.overlay),
        );

        for (id, parts) in fragments {
            // Blink `getBoundingClientRect()` 用 `gfx::RectF::Union` 合并各片段，空矩形（零宽或零高，
            // 如行尾折叠空白里只有起始标签的片段）不参与；全部为空时取第一段。
            let bounds = parts
                .iter()
                .copied()
                .filter(|r| r.width > 0. && r.height > 0.)
                .reduce(union_rect)
                .unwrap_or_else(|| *parts.first().expect("行内片段非空"));
            self.box_rects.insert(id, bounds);
            // 被剔除的行内盒在全部排版结束后改由后代片段项决定（见 `client_rects`）。
            // ruby / `<rt>` 跨行时同样每行一个片段。
            if matches!(
                self.style(id).display,
                Display::Inline | Display::Ruby | Display::RubyText
            ) {
                if parts.len() > 1 {
                    self.tracks.fragments.insert(id, parts);
                } else {
                    // 收缩包裹和弹性项目可能按新宽度重新排成单行。
                    self.tracks.fragments.remove(&id);
                }
            }
        }
        if container_style.display == Display::Inline {
            if let Some(&first) = children.first() {
                self.split_lines.insert(first, split_anchors);
            }
        }
        self.emit_collapsed_marks(&items, &collapsed, &lines, container_style.direction);
        self.place_inline_oof_marks(&items, &collapsed, &lines, &geoms, &container_style);
        if let Some(saved) = letter_overlay {
            self.lines.overlay = saved;
        }

        InlineResult {
            height: y - origin_y,
            line_count,
            first_baseline: geoms.first().map(|g| g.baseline),
            last_baseline: geoms.last().map(|g| g.baseline),
        }
    }

    /// 逐行求行盒高度与基线（CSS 2.1 §10.8）。`slots` 非空时各行先按浮动排除区下移。
    /// `first_line` 为首行样式时首行按首行样式求行高（支柱也取首行样式）。
    /// 返回各行几何、末行之后的块向位置与留给后继兄弟的注解空白。
    #[allow(clippy::too_many_arguments)]
    fn line_geoms(
        &mut self,
        container: NodeId,
        container_style: &ComputedStyle,
        lines: &[LineInfo],
        items: &[InlineItem],
        origin_y: f64,
        marker_width: Option<f64>,
        anonymous_after_sibling: bool,
        slots: &[floats::LineSlot],
        first_line: Option<&inline_lines::FirstLine>,
    ) -> (Vec<LineGeom>, f64, f64) {
        let mut geoms: Vec<LineGeom> = Vec::with_capacity(lines.len());
        let (annotations, annot_end) = self.line_annotations(
            container,
            lines,
            items,
            false,
            false,
            anonymous_after_sibling,
        );
        let mut y = origin_y;
        for (idx, line) in lines.iter().enumerate() {
            // 被浮动挤到下方的行整体下移（见 floats.rs）。
            y += slots.get(idx).map_or(0., |s| s.skip);
            y += annotations[idx].gap_before;
            let trim_end = trim_trailing_spaces(items, line.range.start, line.range.end);
            let merged = rejoin_cluster_fragments(&items[line.range.start..trim_end]);
            let line_items = merged.as_ref();
            // 注音行同样需要合并祖先行内盒。基文可以继承与段落不同的字号。
            let mut ext = match first_line.filter(|_| idx == 0) {
                Some(line_style) => {
                    let strut = line_style
                        .overlay
                        .get(&container)
                        .cloned()
                        .unwrap_or_else(|| container_style.clone());
                    self.with_overlay(line_style.overlay.clone(), |ctx| {
                        ctx.line_extent(line_items, container, &strut, line.hyphen_owner)
                    })
                }
                None => self.line_extent(line_items, container, container_style, line.hyphen_owner),
            };
            // 行内标记参与首行行盒。外置标记仅在自身基线更低时向下推开内容，
            // 标记基线以下的部分不扩大列表项的首行行距。
            if idx == 0 && container_style.display == Display::ListItem {
                let (marker, text) = container_style.marker_content();
                let visible = text.map_or(
                    container_style.list_style_type != ListStyleType::None,
                    |s| !s.is_empty(),
                );
                if visible && marker.font_size > 0. {
                    let metrics = self.marker_line_extent(container);
                    if marker_width.is_some() {
                        ext.unite(metrics);
                    } else if container_style.list_style_position == ListStylePosition::Outside {
                        ext.ascent = ext.ascent.max(metrics.ascent);
                    }
                }
            }
            let baseline = y + ext.ascent;
            geoms.push(LineGeom {
                top: y,
                bottom: baseline + ext.descent,
                baseline,
                over_rt_baseline: annotations[idx].over_offset.map(|offset| baseline + offset),
                under_rt_baseline: annotations[idx]
                    .under_offset
                    .map(|offset| baseline + offset),
            });
            y += ext.ascent + ext.descent;
        }
        y += annotations[lines.len()].gap_before;
        // 栏坐标排版：越过栏底的行移到下一栏的栏顶（见 floats.rs）。
        let tops: Vec<f64> = geoms.iter().map(|g| g.top).collect();
        let push = self.align_lines_to_columns(container_style, &tops, y);
        for (g, &d) in geoms.iter_mut().zip(&push) {
            if d != 0. {
                g.top += d;
                g.bottom += d;
                g.baseline += d;
                if let Some(b) = &mut g.over_rt_baseline {
                    *b += d;
                }
                if let Some(b) = &mut g.under_rt_baseline {
                    *b += d;
                }
            }
        }
        y += push.last().copied().unwrap_or(0.);
        (geoms, y, annot_end)
    }

    /// 逻辑位置 `after_item` 之后的光标：前一个已排版文本项的行内末端，否则下一个已排版文本项的起点。
    /// 返回 `(x, 所在字素簇矩形的 y)`。
    fn caret_after_item(
        &self,
        items: &[InlineItem],
        after_item: Option<usize>,
        direction: Direction,
        empty: Option<NodeId>,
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
        // 空元素与相邻项共享的祖先不跨越盒边；其余边缘（含边距）属于间隔。
        let outside_edges = |it: &InlineItem, elem: NodeId, side: usize| -> f64 {
            it.edges
                .iter()
                .filter(|edge| {
                    if edge.side != side {
                        return false;
                    }
                    let mut ancestor = self.dom.node(elem).parent;
                    while let Some(id) = ancestor {
                        if id == edge.elem {
                            return false;
                        }
                        ancestor = self.dom.node(id).parent;
                    }
                    true
                })
                .map(|edge| edge.advance)
                .sum()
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
                    let x = if let Some(elem) = empty {
                        match direction {
                            Direction::Ltr => x + outside_edges(&items[i], elem, 1),
                            Direction::Rtl => x - outside_edges(&items[i], elem, 3),
                        }
                    } else {
                        x
                    };
                    return Some((x, r.y));
                }
                i + 1
            }
            None => 0,
        };
        items.iter().skip(next_from).find_map(|it| {
            cluster_rect(it).map(|r| {
                let Some(elem) = empty else {
                    return match direction {
                        Direction::Ltr => (r.x, r.y),
                        Direction::Rtl => (r.x + r.width, r.y),
                    };
                };
                // 行首空元素位于下一元素的起始边缘之外，不能带上后者的内边距。
                // 从后一段的字形坐标还原基线，再按空元素自身字体计算顶边。
                let side = if direction == Direction::Ltr { 3 } else { 1 };
                let advance = outside_edges(it, elem, side);
                let x = match direction {
                    Direction::Ltr => r.x - advance,
                    Direction::Rtl => r.x + r.width + advance,
                };
                let baseline = r.y + self.resolve_font_metrics(self.style(it.owner_elem)).ascent;
                (
                    x,
                    baseline - self.resolve_font_metrics(self.style(elem)).ascent,
                )
            })
        })
    }

    /// 行内项 `idx` 在所在行中按 UAX #9 解析出的双向段方向（找不到所在行时取段落方向）。
    fn item_run_rtl(items: &[InlineItem], lines: &[LineInfo], idx: usize, base: Direction) -> bool {
        let Some(line) = lines.iter().find(|l| l.range.contains(&idx)) else {
            return base == Direction::Rtl;
        };
        let mut text = String::new();
        let mut pos = 0;
        for (i, it) in items[line.range.clone()].iter().enumerate() {
            if line.range.start + i == idx {
                pos = text.len();
            }
            text.push_str(&it.shaped_text);
        }
        bidi_visual_runs(&text, base)
            .iter()
            .find(|r| r.byte_start <= pos && pos < r.byte_end)
            .map_or(base == Direction::Rtl, |r| r.rtl)
    }

    fn place_inline_oof_marks(
        &mut self,
        items: &[InlineItem],
        marks: &[CollapsedMark],
        lines: &[LineInfo],
        geoms: &[LineGeom],
        container_style: &ComputedStyle,
    ) {
        for mark in marks {
            let CollapsedMark::OutOfFlow { elem, after_item } = *mark else {
                continue;
            };
            let after_item = after_item.map(|i| i.min(items.len().saturating_sub(1)));
            // 所在行：前一项所在的行；没有前一项时为首行。
            let line_idx = after_item
                .and_then(|i| lines.iter().position(|l| l.range.contains(&i)))
                .unwrap_or(0);
            let (Some(line), Some(geom)) = (lines.get(line_idx), geoms.get(line_idx)) else {
                continue;
            };
            // 不透明项取其后字符的级别；位于行尾时取前一字符。
            let next = after_item.map_or(line.range.start, |a| a + 1);
            let probe = if line.range.contains(&next) {
                next
            } else {
                after_item.unwrap_or(line.range.start)
            };
            let rtl = Self::item_run_rtl(items, lines, probe, container_style.direction);
            let prev = after_item.filter(|&a| line.range.contains(&a));
            let Some(x) = self.oof_inline_position(items, line, prev, rtl) else {
                continue;
            };
            // 锚定在本行第一个有几何的项上。
            let anchor = items[line.range.clone()]
                .iter()
                .find_map(|it| match it.payload {
                    InlinePayload::Text {
                        text_node_id,
                        cluster_idx,
                        ..
                    } => {
                        let rects = self
                            .text_clusters
                            .get(&text_node_id)?
                            .rects
                            .get(cluster_idx)?;
                        let r = *rects.last()?;
                        Some((
                            OofAnchor::Cluster(text_node_id, cluster_idx, rects.len() - 1),
                            r,
                        ))
                    }
                    InlinePayload::Atomic { elem_id } => {
                        Some((OofAnchor::Box(elem_id), *self.box_rects.get(&elem_id)?))
                    }
                    _ => None,
                });
            let (anchor, at) = anchor.unwrap_or((OofAnchor::Abs, zero_rect()));
            self.oof_static.insert(
                elem,
                OofStatic {
                    anchor,
                    dx: x - at.x,
                    dy: geom.top - at.y,
                    rtl,
                },
            );
        }
    }

    /// 定位阶段读取脱流盒的静态位置 `(x, y, rtl)`（见 [`OofStatic`]）。
    pub(super) fn oof_static_point(&self, id: NodeId) -> Option<(f64, f64, bool)> {
        let p = self.oof_static.get(&id)?;
        let (ax, ay) = match p.anchor {
            OofAnchor::Abs => (0., 0.),
            OofAnchor::Cluster(node, c, i) => {
                let r = self.text_clusters.get(&node)?.rects.get(c)?.get(i)?;
                (r.x, r.y)
            }
            OofAnchor::Box(elem) => {
                let r = self.box_rects.get(&elem)?;
                (r.x, r.y)
            }
        };
        Some((ax + p.dx, ay + p.dy, p.rtl))
    }

    /// 脱流盒在行内的落点：紧接前一项的行内末端（`rtl` 段为前一项的左缘），
    /// 没有前一项时取本行首项的行内起点。原子行内盒计入外边距。
    fn oof_inline_position(
        &self,
        items: &[InlineItem],
        line: &LineInfo,
        prev: Option<usize>,
        rtl: bool,
    ) -> Option<f64> {
        let geometry = |it: &InlineItem| -> Option<(Rect, f64, f64, Option<f64>)> {
            match it.payload {
                InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } => {
                    let r = *self
                        .text_clusters
                        .get(&text_node_id)?
                        .rects
                        .get(cluster_idx)?
                        .last()?;
                    let end = self
                        .cluster_caret_end
                        .get(&(text_node_id, cluster_idx))
                        .copied();
                    Some((r, 0., 0., end))
                }
                InlinePayload::Atomic { elem_id } => {
                    let r = *self.box_rects.get(&elem_id)?;
                    let [_, mr, _, ml] = self.style(elem_id).margin;
                    Some((r, ml, mr, None))
                }
                _ => None,
            }
        };
        if let Some(p) = prev {
            for it in items[line.range.start..=p].iter().rev() {
                if let Some((r, ml, mr, end)) = geometry(it) {
                    return Some(if rtl {
                        r.x - ml
                    } else {
                        // 光标落在未取整的字前进末端（LayoutUnit 向下截断）。
                        end.map_or(r.x + r.width + mr, floor_layout_unit)
                    });
                }
            }
        }
        let from = prev.map_or(line.range.start, |p| p + 1);
        items[from.min(line.range.end)..line.range.end]
            .iter()
            .find_map(|it| {
                let (r, ml, mr, _) = geometry(it)?;
                Some(if rtl { r.x + r.width + mr } else { r.x - ml })
            })
    }

    /// 为 [`CollapsedMark`] 产出零宽矩形（Blink：折叠空白映射到相邻光标位置；整个文本节点都被折叠时没有矩形）。
    fn emit_collapsed_marks(
        &mut self,
        items: &[InlineItem],
        marks: &[CollapsedMark],
        lines: &[LineInfo],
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
                    // 软换行前的首个空格只在与它同一文本节点的行片段上有光标。
                    // 其余被折叠的字符只映射到下一片段。若新行从另一节点开始，
                    // 原节点已结束，不能把首个空格在上一行的光标复制给它们。
                    if let Some(i) =
                        after_item.filter(|&i| items.get(i).is_some_and(InlineItem::is_space))
                    {
                        let same_node = |item: &InlineItem| {
                            matches!(item.payload,
                            InlinePayload::Text { text_node_id, .. } if text_node_id == text_node)
                        };
                        if same_node(&items[i])
                            && !items.get(i + 1).is_some_and(same_node)
                            && lines
                                .binary_search_by_key(&(i + 1), |line| line.range.start)
                                .is_ok()
                        {
                            continue;
                        }
                    }
                    // 若折叠的是下一文本节点的前导空白，其光标归属该节点第一个可见簇。
                    // 不可使用前一个整形段未经舍入的末端，尤其是不同字号的行内兄弟。
                    let leading = after_item.filter(|&i| {
                        matches!(items.get(i).map(|item| &item.payload),Some(InlinePayload::Text{text_node_id,..}) if *text_node_id!=text_node)
                    }).and_then(|i|Some((i+1,items.get(i+1)?))).and_then(|(next,it)|{
                        let InlinePayload::Text{text_node_id,cluster_idx:first,..}=it.payload else{return None};
                        if text_node_id!=text_node || first<=cluster_idx{return None;}
                        let r=self.text_clusters.get(&text_node)?.rects.get(first)?.first()?;
                        // 光标的行内起点随该簇所在双向段的方向（RTL 段在右缘）。
                        let rtl = Self::item_run_rtl(items, lines, next, direction);
                        Some((if rtl {r.x+r.width}else{r.x},r.y))
                    });
                    let Some((x, y)) = leading
                        .or_else(|| self.caret_after_item(items, after_item, direction, None))
                    else {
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
                CollapsedMark::OutOfFlow { .. } => {}
                CollapsedMark::EmptyInline { elem, after_item } => {
                    if self.box_rects.contains_key(&elem) {
                        continue;
                    }
                    let Some((x, y)) =
                        self.caret_after_item(items, after_item, direction, Some(elem))
                    else {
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

    fn x_height(&self, parent: &ComputedStyle) -> f64 {
        self.fonts
            .primary_font(&parent.font_family)
            .and_then(|font| font.rustybuzz_face(parent.font_weight))
            .and_then(|face| {
                Some(
                    f64::from(face.x_height()?) * parent.font_size / f64::from(face.units_per_em()),
                )
            })
            .unwrap_or(parent.font_size * 0.5)
    }

    /// 行内后代跟随祖先的基线整体移动；遇到行盒的块容器停止累积。
    fn inline_shift(&self, mut owner: NodeId, container: NodeId, line: Option<LineGeom>) -> f64 {
        let mut shift = 0.;
        while owner != container {
            let Some(parent) = self.dom.node(owner).parent else {
                break;
            };
            let style = self.style(owner);
            // bottom 对齐的是行框底部，不是父字体的墨迹底部。先合并普通基线，
            // 完成行高计算后再用该行的实际 descent 定位字形与祖先片段。
            if style.align_bottom {
                let descent = line.map_or_else(
                    || self.box_extent(self.style(container)).descent,
                    |g| g.bottom - g.baseline,
                );
                return shift + self.box_extent(style).descent - descent;
            }
            // top 与 bottom 对称（Blink `InlineBoxState` 的 kTop：行高确定后把盒的 ascent
            // 顶到行框顶部）：盒顶与行框顶对齐，不随祖先基线移动。
            if style.align_top {
                let ascent = line.map_or_else(
                    || self.box_extent(self.style(container)).ascent,
                    |g| g.baseline - g.top,
                );
                return shift + ascent - self.box_extent(style).ascent;
            }
            shift += if style.align_middle {
                // CSS 2.1 §10.8.1：普通行内元素按行高盒中点与父基线上半个 x-height 对齐。
                let extent = self.box_extent(style);
                snap_layout_unit(
                    (self.x_height(self.style(parent)) - extent.ascent + extent.descent) / 2.,
                )
            } else if style.align_text_bottom {
                // 行内后代的原子盒可以使该元素的基线以下范围超过自身文字行距。
                let mut descent = self.box_extent(style).descent;
                for child in &self.dom.node(owner).children {
                    if let Some(atom) = self.atomic_boxes.get(child) {
                        descent = descent.max(atom.margin_height - atom.baseline);
                    }
                }
                descent - self.resolve_font_metrics(self.style(parent)).descent
            } else if style.align_text_top {
                // Blink `kTextTop`：盒的 ascent（含半行距，行内后代的原子盒可撑高）
                // 对齐父元素主字体的上缘，与 text-bottom 对称。
                let mut ascent = self.box_extent(style).ascent;
                for child in &self.dom.node(owner).children {
                    if let Some(atom) = self.atomic_boxes.get(child) {
                        ascent = ascent.max(atom.baseline);
                    }
                }
                self.resolve_font_metrics(self.style(parent)).ascent - ascent
            } else {
                style.baseline_shift
            };
            owner = parent;
        }
        shift
    }

    /// 单个字号的 em 盒：字体度量已按 1em 归一化，末像素下标加一后再限定在字体框内。
    fn ruby_em_box(&self, style: &ComputedStyle) -> VExtent {
        let m = self.resolve_font_metrics(style);
        VExtent {
            ascent: (m.typo_ascent + 1.0).min(m.ascent),
            descent: (m.typo_descent + 1.0).min(m.descent),
        }
    }

    /// 由实际排字的行内片段决定基文或注音的 em 边界，避免把仅用来包裹小字的外层字号
    /// 也计入；没有文字片段时退回 `fallback`（`<ruby>` 或 `<rt>` 本身）的字号。
    fn ruby_run_extent(&self, items: &[InlineItem], fallback: NodeId) -> VExtent {
        let mut owners = items
            .iter()
            .filter(|it| it.is_plain_text())
            .map(|it| it.owner_elem);
        let mut last = owners.next().unwrap_or(fallback);
        let mut extent = self.ruby_em_box(self.style(last));
        for owner in owners {
            if owner != last {
                extent.unite(self.ruby_em_box(self.style(owner)));
                last = owner;
            }
        }
        extent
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
                let mut metrics = self.box_extent(self.style(e));
                let shift = self.inline_shift(e, container_id, None);
                metrics.ascent += shift;
                metrics.descent -= shift;
                ext.unite(metrics);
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
        // 行高 quirk（quirks / limited-quirks）下根盒与空行内盒不预放支柱，见 line_height_quirk.rs。
        let mut struts =
            line_height_quirk::LineStruts::new(self.mode.in_line_height_quirks(), line_items);
        let mut ext = self.initial_line_extent(&mut struts, container_id, container_style);
        let mut top_height: f64 = 0.;
        let mut bottom_height: f64 = 0.;
        let mut used: BTreeSet<(NodeId, String)> = BTreeSet::new();
        for it in line_items {
            if !self.unite_line_item_struts(
                &mut struts,
                it,
                container_id,
                container_style,
                &mut ext,
            ) {
                continue;
            }
            match &it.payload {
                InlinePayload::Atomic { elem_id } => {
                    if let Some(a) = self.atomic_boxes.get(elem_id) {
                        if self.style(*elem_id).align_top {
                            top_height = top_height.max(a.margin_height);
                            continue;
                        }
                        if self.style(*elem_id).align_bottom {
                            bottom_height = bottom_height.max(a.margin_height);
                            continue;
                        }
                        // 原子盒随所在行内盒的基线偏移（Blink 在父盒 `ApplyBaselineShift` 时
                        // 把子片段一并移动），按偏移后的位置计入行盒。
                        let owner = self.dom.node(*elem_id).parent.unwrap_or(container_id);
                        let shift = self.inline_shift(owner, container_id, None);
                        ext.unite(VExtent {
                            ascent: a.baseline + shift,
                            descent: a.margin_height - a.baseline - shift,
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
            self.unite_item_struts(
                &mut struts,
                owner,
                container_id,
                container_style,
                StrutSource::Text,
                &mut ext,
            );
        }
        let mut ext = Self::finish_line_extent(ext);
        ext.descent = ext.descent.max(top_height - ext.ascent);
        ext.ascent = ext.ascent.max(bottom_height - ext.descent);
        ext
    }

    /// 先把行内的 `inline-block` 原子盒在原点排版一遍，得到外边距盒尺寸与基线。
    fn measure_atomics(&mut self, items: &[InlineItem], avail_width: f64) {
        // 原子行内盒内部是独立格式化上下文，不得改写外层行盒待借用的注解空白。
        let saved_annot = (
            self.horizontal_annotation_space,
            self.horizontal_annotation_end,
        );
        for it in items {
            match &it.payload {
                InlinePayload::Atomic { elem_id } => self.layout_atomic(*elem_id, avail_width),
                // ruby 基文里的原子盒（含按原子盒处理的块）。
                InlinePayload::RubyColumn { base_items, .. } => {
                    for base in base_items {
                        if let InlinePayload::Atomic { elem_id } = base.payload {
                            self.layout_atomic(elem_id, avail_width);
                        }
                    }
                }
                _ => {}
            }
        }
        (
            self.horizontal_annotation_space,
            self.horizontal_annotation_end,
        ) = saved_annot;
    }

    /// 原子行内盒（`inline-block` / `inline-flex` / `<svg>`）：宽度 `auto` 时按 CSS 2.1 §10.3.9 收缩适应
    /// `min(max(min-content, 可用宽), max-content)`，并建立独立块/弹性格式化上下文。
    fn layout_atomic(&mut self, elem: NodeId, avail_width: f64) {
        let style = self.style(elem).clone();
        let [mt, mr, mb, ml] = style.margin;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        if style.display == Display::Inline && !crate::images::is_replaced(self.dom.tag_name(elem))
        {
            let metrics = self.resolve_font_metrics(&style);
            let ext = self.box_extent(&style);
            let [pt, _, pb, _] = style.padding;
            let [bt, _, bb, _] = style.border_width;
            self.box_rects.insert(
                elem,
                Rect {
                    x: ml,
                    y: ext.ascent - metrics.ascent - pt - bt,
                    width: hp,
                    height: metrics.ascent + metrics.descent + pt + pb + bt + bb,
                },
            );
            self.atomic_boxes.insert(
                elem,
                AtomicBox {
                    margin_width: ml + hp + mr,
                    margin_height: ext.ascent + ext.descent,
                    baseline: ext.ascent,
                },
            );
            return;
        }
        // 替换元素直接按包含块布局。预先覆盖宽度会重复计算约束，并破坏双 auto 的固有比例。
        let res = if crate::images::is_replaced(self.dom.tag_name(elem)) {
            self.layout_block(elem, 0., mt, avail_width, true)
        } else {
            let raw = match self.resolve_length_raw(style.width, Some(avail_width)) {
                Some(v) => Self::to_content_size(v, hp, style.box_sizing),
                None => match self.aspect_auto_width(
                    elem,
                    &style,
                    InlineSpace::fit_content(avail_width),
                ) {
                    Some(w) => w,
                    None => {
                        let (min_c, max_c) = self.intrinsic_widths(elem);
                        let avail_content = (avail_width - ml - mr - hp).max(0.0);
                        max_c.min(avail_content.max(min_c))
                    }
                },
            };
            self.prepare_size_keywords(elem);
            let intrinsic = self.size_intrinsic.get(&elem).copied();
            let content_w = self.clamp_content_width_with(raw, &style, avail_width, hp, intrinsic);
            // 竖排行内块的物理宽度是块尺寸：width 为 auto 时须由列内容决定，不能预先覆盖。
            let set_width_override = !style.writing_mode.is_vertical()
                || self
                    .resolve_length_raw(style.width, Some(avail_width))
                    .is_some();
            if set_width_override {
                self.width_override.insert(elem, content_w);
            }
            let containing = if style.vertical_padding.iter().any(Option::is_some) {
                avail_width
            } else {
                content_w + hp + ml + mr
            };
            // 行内块的基线按 kInlineBlock 算法求（见 layout_block 的弹性 / 网格分支）。
            let saved_inline_block = std::mem::replace(&mut self.inline_block_baseline, true);
            let res = self.layout_block(elem, 0., mt, containing, true);
            self.inline_block_baseline = saved_inline_block;
            if set_width_override {
                self.width_override.remove(&elem);
            }
            res
        };
        let rect = self.box_rects.get(&elem).copied().unwrap_or_else(zero_rect);
        let margin_height = mt + rect.height + mb;
        let baseline = if style.align_text_bottom {
            // text-bottom 对齐到父元素字体的下缘，原子盒使用外边距盒的下缘。
            let parent = self
                .dom
                .node(elem)
                .parent
                .map_or(&style, |id| self.style(id));
            margin_height - self.resolve_font_metrics(parent).descent
        } else if style.align_text_top {
            // text-top 对齐到父元素字体的上缘，原子盒使用外边距盒的上缘。
            let parent = self
                .dom
                .node(elem)
                .parent
                .map_or(&style, |id| self.style(id));
            self.resolve_font_metrics(parent).ascent
        } else if style.align_middle {
            // CSS 2.1 §10.8.1：行内盒的中心对齐到父基线以上半个 x-height。
            let parent = self
                .dom
                .node(elem)
                .parent
                .map(|id| self.style(id))
                .unwrap_or(&style);
            let x_height = self.x_height(parent);
            floor_layout_unit((margin_height + x_height) * 0.5)
        } else {
            // CSS Inline 3 `baseline-source: auto`：inline-block 取末基线，其余原子行内盒
            // （inline-flex / inline-grid）取首基线（Blink
            // `PhysicalBoxFragment::UseLastBaselineForInlineBaseline` 只对块容器为真）。
            // 表单控件先按控件的基线规则（边框盒底、外边距盒底或合成的空行）。
            // 其余块流行内块：块向可滚动的滚动容器（overflow hidden / scroll / auto）按 Blink
            // `PhysicalBoxFragment::ForceInlineBaselineSynthesis` 合成到外边距盒底；clip 与
            // visible 不是滚动容器，取最后一行的基线。
            let flex_or_grid =
                style.grid.active || matches!(style.display, Display::InlineFlex | Display::Flex);
            let force_synthesis = style.display == Display::InlineBlock
                && !style.grid.active
                && crate::style::forms::scrolls_block(&style);
            self.control_baseline(&style, rect, mt, res.last_baseline)
                .unwrap_or_else(|| {
                    let inline_baseline = if flex_or_grid {
                        res.first_baseline
                    } else if force_synthesis {
                        None
                    } else {
                        res.last_baseline
                    };
                    inline_baseline.map_or(margin_height, |b| mt + b) + style.baseline_shift
                })
        };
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
    /// 内在宽度本体；入口为 `overflow_layout` 中的 `intrinsic_widths`（尺寸包含、滚动条占位）。
    fn intrinsic_widths_flow(&mut self, id: NodeId) -> (f64, f64) {
        if self.style(id).table.role == crate::style::TableRole::Table {
            return self.table_intrinsic(id);
        }
        let style = self.style(id).clone();
        // 表单控件的默认内容宽度（文本框按字宽、下拉框按最宽选项等）。
        if let Some(w) = self.control_inline_size(id) {
            return (w, w);
        }
        if crate::images::is_replaced(self.dom.tag_name(id)) {
            let w = self
                .replaced_content_size(id, &style, self.viewport_width)
                .0;
            return (w, w);
        }
        let raw_children = self.dom.node(id).children.clone();
        if self.dom.tag_name(id) == Some("details") {
            let is_open = self.dom.attr(id, "open").is_some();
            let first_summary = raw_children
                .iter()
                .copied()
                .find(|&c| self.dom.tag_name(c) == Some("summary"));
            let mut min_w: f64 = 0.0;
            let mut max_w: f64 = 0.0;
            if let Some(s) = first_summary {
                let (mn, mx) = self.outer_intrinsic_contribution(s);
                min_w = min_w.max(mn);
                max_w = max_w.max(mx);
            }
            if is_open {
                let rest: Vec<NodeId> = raw_children
                    .iter()
                    .copied()
                    .filter(|&c| Some(c) != first_summary)
                    .collect();
                let flat = self.flatten_display_contents_readonly(&rest);
                for entry in self.flow_entries(&flat) {
                    let (mn, mx) = match entry {
                        FlowEntry::Block(c) => self.outer_intrinsic_contribution(c),
                        FlowEntry::Anonymous(nodes) => self.inline_intrinsic(id, &nodes),
                    };
                    min_w = min_w.max(mn);
                    max_w = max_w.max(mx);
                }
            }
            return (min_w, max_w);
        }
        let children = self.flatten_display_contents_readonly(&raw_children);
        if style.grid.active {
            return self.intrinsic_grid(id, &style, &children);
        }
        if matches!(style.display, Display::Flex | Display::InlineFlex) {
            return self.flex_intrinsic_widths(id, &style, &children);
        }
        let has_block_child = children.iter().any(|&c| self.is_block_level(c));
        let marker_w = self.inside_marker_width(id);
        if !has_block_child {
            return self.inline_intrinsic_with_marker(id, &children, marker_w);
        }
        let mut min_w: f64 = marker_w.unwrap_or(0.0);
        let mut max_w: f64 = marker_w.unwrap_or(0.0);
        let mut first_marker = marker_w;
        // Blink `BlockLayoutAlgorithm::ComputeMinMaxSizes`：相邻的浮动（以及紧随其后的一个
        // 新格式化上下文）在 max-content 下排在同一「行」，宽度相加；clear 与普通流块另起一行。
        let (mut float_left, mut float_right): (f64, f64) = (0., 0.);
        for entry in self.flow_entries(&children) {
            let (mn, mx) = match entry {
                FlowEntry::Block(c) => {
                    first_marker = None;
                    let (float, clear) = {
                        let cs = self.style(c);
                        (cs.float, cs.clear)
                    };
                    let new_fc = self.establishes_independent_fc(c);
                    let (mn, mx) = self.outer_intrinsic_contribution(c);
                    if float != FloatSide::None || new_fc {
                        if clear != FloatSide::None {
                            max_w = max_w.max(float_left + float_right);
                        }
                        if matches!(clear, FloatSide::Left | FloatSide::Both) {
                            float_left = 0.;
                        }
                        if matches!(clear, FloatSide::Right | FloatSide::Both) {
                            float_right = 0.;
                        }
                    }
                    match float {
                        FloatSide::Left => float_left += mx.max(0.),
                        FloatSide::Right => float_right += mx.max(0.),
                        _ => {
                            let beside = if new_fc { float_left + float_right } else { 0. };
                            max_w = max_w.max(float_left + float_right).max(mx + beside);
                            float_left = 0.;
                            float_right = 0.;
                        }
                    }
                    min_w = min_w.max(mn);
                    continue;
                }
                FlowEntry::Anonymous(nodes) => {
                    max_w = max_w.max(float_left + float_right);
                    float_left = 0.;
                    float_right = 0.;
                    let (mut mn, mut mx) =
                        self.inline_intrinsic_with_marker(id, &nodes, first_marker.take());
                    // 并入行内内容的浮动（Blink `InlineNode::ComputeMinMaxSizes`）：max-content 下
                    // 与行内容排在同一行、宽度相加，min-content 取各自的 min-content。
                    let floats: Vec<NodeId> = nodes
                        .iter()
                        .copied()
                        .filter(|&n| self.is_float_box(n))
                        .collect();
                    for f in floats {
                        let (fmn, fmx) = self.outer_intrinsic_contribution(f);
                        mn = mn.max(fmn);
                        mx += fmx.max(0.);
                    }
                    (mn, mx)
                }
            };
            min_w = min_w.max(mn);
            max_w = max_w.max(mx);
        }
        (min_w, max_w.max(float_left + float_right))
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
        let hp = cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3];
        let mbp = cs.margin[1] + cs.margin[3] + hp;
        let (mut mn, mut mx) = match self.resolve_length_raw(cs.width, None) {
            Some(v) => {
                let w = Self::to_content_size(v, hp, cs.box_sizing);
                (w, w)
            }
            None if self.is_orthogonal_vertical_auto_width(c) => {
                // 正交盒试排得到边框盒，先换回内容尺寸，再统一应用最小 / 最大宽度。
                let w = (self.measure_orthogonal_block(c).width - hp).max(0.0);
                (w, w)
            }
            None => self.aspect_contribution_widths(c),
        };
        if let Some(max_w) =
            self.resolve_max_size_content(cs.max_width, None, hp, cs.box_sizing, None)
        {
            mn = mn.min(max_w);
            mx = mx.min(max_w);
        }
        if let Some(min_w) =
            self.resolve_min_size_content(cs.min_width, None, hp, cs.box_sizing, None)
        {
            mn = mn.max(min_w);
            mx = mx.max(min_w);
        }
        (mn + mbp, mx + mbp)
    }

    /// 行内内容的 (min-content, max-content)：分别在 0 宽与无限宽下断行取最宽行。
    fn inline_intrinsic(&mut self, container_id: NodeId, children: &[NodeId]) -> (f64, f64) {
        self.inline_intrinsic_with_marker(container_id, children, None)
    }

    fn inline_intrinsic_with_marker(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        marker_width: Option<f64>,
    ) -> (f64, f64) {
        let container_style = self.style(container_id).clone();
        let mut items: Vec<InlineItem> = Vec::new();
        let mut buf = String::new();
        let mut prev_ws = true;
        if let Some(mw) = marker_width {
            let buf_start = buf.len();
            buf.push('\u{FFFC}');
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: container_id,
                shaped_text: "\u{FFFC}".to_owned(),
                buf_start,
                buf_end: buf.len(),
                payload: InlinePayload::ListMarker { width: mw },
            });
        }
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
            let lines = ctx.compute_line_breaks(
                container_id,
                &items,
                &buf,
                &container_style,
                limit,
                false,
                use_min,
            );
            let mut w: f64 = 0.0;
            for line in &lines {
                let end = trim_trailing_spaces(&items, line.range.start, line.range.end);
                let indent = line_indent(&container_style, limit, line.range.start == 0);
                let mut lw = ctx.measure_line_inline_size_at(
                    &items[line.range.start..end],
                    false,
                    ParagraphContext::around(&items, line.range.start, end).with_tab_origin(indent),
                    line.trim_start,
                );
                lw += indent;
                if let Some(o) = line.hyphen_owner {
                    lw += ctx.hyphen_advance(o);
                }
                // 与行内定位采用同一 LayoutUnit 精度。若按最近值取整，收缩包裹的盒子
                // 会比实际行宽窄一个单位，居中起点发生负偏移并传给后续 flex 项。
                w = w.max(ceil_layout_unit(lw));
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
        if self.style(container_id).display == Display::None {
            self.box_rects.insert(container_id, zero_rect());
            return 0.0;
        }
        let children = self.dom.node(container_id).children.clone();
        self.layout_inline_vertical_nodes(
            container_id,
            &children,
            content_x,
            content_y,
            max_height,
            explicit_width,
            writing_mode,
        )
    }

    /// 竖排行内格式化上下文：排版 `container_id` 的一组子节点（整个块容器或竖排弹性容器的一个匿名项目）。
    #[allow(clippy::too_many_arguments)]
    fn layout_inline_vertical_nodes(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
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

        let saved_anchors = self.inline_float_anchors.replace(Vec::new());
        self.collect_inline_children(
            container_id,
            children,
            true,
            &mut items,
            &mut logical_buf,
            &mut prev_was_space,
        );
        let mut float_anchors =
            std::mem::replace(&mut self.inline_float_anchors, saved_anchors).unwrap_or_default();

        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                logical_buf.truncate(popped.buf_start);
            }
        }
        for anchor in &mut float_anchors {
            anchor.1 = anchor.1.min(items.len());
        }
        let is_lr = writing_mode == WritingMode::VerticalLr;
        if items.is_empty() {
            // 只有浮动：都是前导浮动，从本容器的块起始边放置。
            let base = self.vertical_flow_base;
            let mut floats = Vec::new();
            for &(f, _) in &float_anchors {
                let (start, size) =
                    self.place_vertical_float(f, base, content_y, max_height, writing_mode);
                floats.push((f, start - base, size));
            }
            // 自然宽度为 0；建立 BFC 的容器随后按浮动范围加宽（见 `layout_vertical_block`）。
            let total = explicit_width.unwrap_or(0.0);
            self.align_vertical_block_children(&floats, content_x, total, is_lr);
            return 0.0;
        }

        // 实际布局前以确定的可用高度排版原子子树。断行和最终定位共享这次排版结果。
        for item in &items {
            if let InlinePayload::Atomic { elem_id } = item.payload {
                let style = self.style(elem_id).clone();
                let [mt, mr, mb, ml] = style.margin;
                if style.writing_mode == WritingMode::HorizontalTb {
                    self.layout_orthogonal_horizontal_block(elem_id, 0., 0., &style);
                } else {
                    self.layout_orthogonal_vertical_block(elem_id, 0., 0., &style, false);
                }
                let rect = self.box_rects[&elem_id];
                self.atomic_boxes.insert(
                    elem_id,
                    AtomicBox {
                        margin_width: ml + rect.width + mr,
                        margin_height: mt + rect.height + mb,
                        baseline: 0.,
                    },
                );
            }
        }

        let line_height = self.resolve_line_height(&container_style);
        let font_metrics = self.resolve_font_metrics(&container_style);
        let font_box_width = font_metrics.line_height_normal;
        // 行距按 `CalculateLeadingSpace` 分配：over 侧取向下取整的半行距，余数（包括不足
        // 1px 的部分）给 under 侧。over 侧通常在右（左侧是 under 半行距）；`sideways-lr` 的
        // over 侧在左。
        let leading = line_height - font_box_width;
        let left_half_leading = if crate::writing_modes::sideways_over_is_right(&container_style) {
            leading - (leading / 2.0).floor()
        } else {
            (leading / 2.0).floor()
        };

        // 与竖排 BFC 中的浮动相交，或行内内容中间有浮动时，逐列求可用高度断列。
        let base = self.vertical_flow_base;
        let (lines, slots, column_floats) = if max_height.is_finite()
            && (!float_anchors.is_empty()
                || self.vertical_floats_extent().is_some_and(|end| end > base))
        {
            let widths = |this: &Self, lines: &[LineInfo]| -> Vec<(f64, f64)> {
                let (annotations, _) =
                    this.line_annotations(container_id, lines, &items, true, is_lr, false);
                this.vertical_column_widths(lines, &items, line_height)
                    .into_iter()
                    .enumerate()
                    .map(|(i, w)| (annotations.get(i).map_or(0., |a| a.gap_before), w))
                    .collect()
            };
            self.break_columns_around_floats(
                container_id,
                &items,
                &logical_buf,
                &container_style,
                content_y,
                max_height,
                line_height,
                writing_mode,
                &float_anchors,
                &widths,
            )
        } else {
            // 竖排与横排共用同一套断行：贪心断行、Blink `HandleRuby` 的 ruby 柱跨行拆分与
            // `text-wrap-style` 重排。竖排没有折叠空白标记。
            let lines = self.wrap_inline_lines(
                container_id,
                &mut items,
                &logical_buf,
                max_height,
                true,
                &mut [],
                None,
            );
            // 行内向尺寸不定时没有逐列区间可言：段内浮动都从本容器的块起始边放置。
            let mut floats = Vec::new();
            for &(f, _) in &float_anchors {
                let (start, size) =
                    self.place_vertical_float(f, base, content_y, max_height, writing_mode);
                floats.push((f, start - base, size));
            }
            (lines, Vec::new(), floats)
        };
        let col_count = lines.len();
        let (annotations, annot_end) =
            self.line_annotations(container_id, &lines, &items, true, is_lr, false);
        self.vertical_annotation_end = annot_end;
        let mut extra = 0.0;
        // 每列的行盒伸展（Blink `InlineBoxState` 行盒度量，见 vertical_line_box.rs）：
        // 主基线 central 或 alphabetic，计入各层行内盒的字号与行高、`line-height: normal`
        // 时实际用到的字体，以及原子行内盒。
        let ifc_baseline = crate::writing_modes::font_baseline(&container_style);
        let over_is_right = crate::writing_modes::sideways_over_is_right(&container_style);
        let column_extents: Vec<vertical_line_box::ColumnExtent> = lines
            .iter()
            .map(|line| {
                // 行高 quirk：只含原子盒的列不放根盒支柱（line_height_quirk.rs）。
                let strut_size = self.vertical_column_strut(
                    &items[line.range.clone()],
                    &container_style,
                    line_height,
                );
                self.vertical_column_extent(
                    &items[line.range.clone()],
                    container_id,
                    &container_style,
                    strut_size > 0.0,
                )
            })
            .collect();
        let column_widths: Vec<f64> = column_extents.iter().map(|e| e.width()).collect();
        // 容器自身（根行内盒）的伸展：列内容以它的行高盒为参照定位（`col_x`）。
        let (root_over, root_under) = self.vertical_box_height(&container_style, ifc_baseline);
        // `sideways-lr` 的行内方向自下而上：先按自上而下排，最后整体沿 y 轴镜像。
        let reversed = crate::writing_modes::is_inline_reversed(&container_style);
        let mirror_sum = 2.0 * content_y + max_height;
        let mirror_start = self.display_items.len();
        let mirror_snapshot = if reversed {
            let mut nodes = BTreeSet::new();
            collect_item_text_nodes(&items, &mut nodes);
            nodes
                .into_iter()
                .filter_map(|n| {
                    self.text_clusters
                        .get(&n)
                        .map(|tc| (n, tc.rects.iter().map(Vec::len).collect::<Vec<usize>>()))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        // 浮动逐列区间：列被推过浮动时的块向下移量也计入自然宽度。
        let natural_w = column_widths.iter().sum::<f64>()
            + annotations.iter().map(|a| a.gap_before).sum::<f64>()
            + slots.iter().take(col_count).map(|s| s.skip).sum::<f64>();
        let total_w = explicit_width.unwrap_or(natural_w);
        // 首 / 末列的 central 基线（Blink 竖排 `GetFontBaseline` 为 central）：列内 em 盒中线，
        // 记为距内容块起点（rl 为右缘、lr 为左缘）的物理距离。
        let mut column_baselines: Option<(f64, f64)> = None;

        // 竖排每列各是一个行盒：跨列的行内盒每列一个片段（与横排跨行相同）。
        let mut column_parts: BTreeMap<NodeId, Vec<Rect>> = BTreeMap::new();
        self.reset_text_items(&items);
        // 与横排相同，记录每个行盒的逻辑块起点（相对块起始侧的内容边）和首个绘制项，
        // 供竖排分栏按行盒断开。
        let mut track = Vec::new();
        let mut track_starts = Vec::new();
        for (col_idx, line) in lines.iter().enumerate() {
            let range = &line.range;
            let width = column_widths[col_idx];
            let slot = slots.get(col_idx).copied();
            extra += annotations[col_idx].gap_before + width + slot.map_or(0., |s| s.skip);
            if self.tracks.enabled {
                track.push((extra - width, self.display_items.len()));
                track_starts.push(line_start_offset(&items, range.start));
            }
            // rl 从右侧累计列宽；lr 从左侧累计。
            let col_offset = if is_lr {
                extra - width
            } else {
                total_w - extra
            };
            // 列主基线距 over 侧为本列 over 伸展；`col_x` 是根行内盒行高盒的左边。
            let extent = column_extents[col_idx];
            let col_x = if over_is_right {
                content_x + col_offset + extent.under - root_under
            } else {
                content_x + col_offset + extent.over - root_over
            };
            let trim_end = trim_trailing_spaces(&items, range.start, range.end);
            let merged = rejoin_cluster_fragments(&items[range.start..trim_end]);
            let col_items = merged.as_ref();
            if col_items.is_empty() {
                continue;
            }
            let central_x = col_x + left_half_leading + font_box_width / 2.0;
            let central = if is_lr {
                central_x - content_x
            } else {
                content_x + total_w - central_x
            };
            let first = column_baselines.map_or(central, |(f, _)| f);
            column_baselines = Some((first, central));
            // 竖排的行内方向沿 y 轴。强制换列前一列和末列都按 text-align-last 处理。
            let is_last = col_idx + 1 == col_count
                || col_items.last().is_some_and(InlineItem::is_forced_break);
            let align = if is_last {
                container_style
                    .text_align_last
                    .unwrap_or(container_style.text_align)
            } else {
                container_style.text_align
            };
            let indent = line_indent(&container_style, max_height, col_idx == 0);
            // 浮动逐列排除区：本列在自己的可用高度内对齐。
            let (content_y, max_height) = match slot {
                Some(s) => (content_y + s.offset, s.width),
                None => (content_y, max_height),
            };
            let content_y = if container_style.direction == Direction::Ltr {
                content_y + indent
            } else {
                content_y
            };
            let max_height = (max_height - indent).max(0.);
            // 列内各项按 UAX #9 重排后的视觉顺序沿列摆放（与横排 `place_single_line` 同一重排）。
            let visual = self.line_visual_runs(col_items, container_id, &container_style);
            let relocated = self.place_vertical_edges_visually(
                col_items,
                &visual,
                container_id,
                vertical_pass_sides(&container_style)[0],
            );
            let col_items = relocated.as_ref();
            // 竖排同样两端对齐：扩展机会与横排共用 `JustificationContext`，按逻辑顺序求出，
            // 与横排一样按视觉顺序领取余数。
            let should_justify = align == TextAlign::Justify
                && (!is_last || container_style.text_align_last == Some(TextAlign::Justify));
            let justify_slots = if should_justify {
                self.justification_slots(col_items, false)
            } else {
                Vec::new()
            };
            let col_para = ParagraphContext::around(&items, range.start, trim_end);
            let col_height =
                self.measure_line_inline_size_at(col_items, true, col_para, line.trim_start);
            let compress_end =
                self.end_trim(col_items, col_para, Some(col_height), max_height, true);
            let justify_extra = if !justify_slots.is_empty() && max_height > col_height {
                max_height - col_height
            } else {
                0.0
            };
            let mut visual_rank = vec![0_usize; col_items.len()];
            for (rank, (li, _)) in visual.visual_items().into_iter().enumerate() {
                visual_rank[li] = rank;
            }
            let justify_space = cjk_spacing_layout::spread_justification(
                &justify_slots,
                justify_extra,
                col_items.len(),
                &|li| visual_rank[li],
            );
            let col_y = if align == TextAlign::Start && container_style.direction == Direction::Ltr
            {
                content_y
            } else {
                let height = ceil_layout_unit(col_height + justify_extra);
                snap_layout_unit(compute_horizontal_start_x(
                    content_y,
                    max_height,
                    height,
                    align,
                    container_style.direction,
                ))
            };
            let paint_start = self.display_items.len();
            let mut inline_elem_bounds: BTreeMap<NodeId, Rect> = BTreeMap::new();
            let before = self.cluster_rect_counts(col_items);
            let col_end = self.place_single_vertical_column(
                col_items,
                ParagraphContext::around(&items, range.start, trim_end),
                &container_style,
                col_x,
                col_y,
                font_box_width,
                left_half_leading,
                line.trim_start,
                compress_end,
                &justify_space,
                &visual,
                &mut inline_elem_bounds,
            );
            if visual.has_rtl {
                self.display_items.record_visual_line(paint_start);
            }
            self.record_texts_since(col_items, &before);
            // text-overflow 与 -webkit-line-clamp 的截断：竖排的行内轴为 y，块轴结束侧
            // 在 rl 为列的左缘、lr 为列的右缘。
            let col_left = content_x + col_offset;
            self.finish_line_overflow(overflow_layout::LineOverflow {
                container_id,
                style: &container_style,
                paint_start,
                line_left: content_y,
                line_width: max_height,
                edges: (col_y, col_end),
                line_items: col_items,
                more_lines: col_idx + 1 < col_count,
                last_child: self.dom.node(container_id).children.last().copied(),
                block_end: if is_lr { col_left + width } else { col_left },
                axis: overflow_layout::LineAxis::Vertical {
                    center_x: snap_layout_unit(col_x + left_half_leading)
                        + snap_layout_unit(font_box_width) / 2.0,
                },
            });
            // 自下而上的列在镜像后起点在底边，不按列顶吸附基线。
            if !reversed {
                self.display_items
                    .record_vertical_column(paint_start, col_y);
            }
            for (elem_id, rect) in inline_elem_bounds {
                if elem_id != container_id {
                    // 行内方向自下而上时，片段沿列方向镜像（与绘制项的 mirror_inline_axis 同一镜像和）。
                    let rect = if reversed {
                        Rect {
                            y: snap_layout_unit(mirror_sum - (rect.y + rect.height)),
                            ..rect
                        }
                    } else {
                        rect
                    };
                    // 竖排行内盒的块轴（物理左右）边框与内边距计入盒片段，与横排盒片段的块向
                    // 尺寸包含上下边框与内边距同理（Blink `InlineBoxState` 的盒片段块向尺寸 =
                    // 文字度量 + 块轴两侧的边框与内边距，书写模式无关）。外边距不计入。
                    let rect = match self.styles.get(&elem_id) {
                        Some(style)
                            if style.display == Display::Inline
                                && !crate::images::is_replaced(self.dom.tag_name(elem_id)) =>
                        {
                            let left = style.padding[3] + style.border_width[3];
                            let right = style.padding[1] + style.border_width[1];
                            Rect {
                                x: snap_layout_unit(rect.x - left),
                                width: snap_layout_unit(rect.width + left + right),
                                ..rect
                            }
                        }
                        _ => rect,
                    };
                    column_parts.entry(elem_id).or_default().push(rect);
                }
            }
        }
        if !track.is_empty() {
            track.push((natural_w, self.display_items.len()));
            self.tracks.lines.insert(container_id, track);
            self.tracks.line_starts.insert(container_id, track_starts);
        }

        for (elem_id, parts) in column_parts {
            let bounds = parts
                .iter()
                .copied()
                .reduce(union_rect)
                .expect("竖排行内片段非空");
            self.box_rects.insert(elem_id, bounds);
            if matches!(
                self.style(elem_id).display,
                Display::Inline | Display::Ruby | Display::RubyText
            ) {
                if parts.len() > 1 {
                    self.tracks.fragments.insert(elem_id, parts);
                } else {
                    self.tracks.fragments.remove(&elem_id);
                }
            }
        }
        // 段内浮动的块向位置在总宽确定后换算成物理 x（与块级子盒同一公式）。
        self.align_vertical_block_children(&column_floats, content_x, total_w, is_lr);

        self.emit_vertical_space_rects(&items);
        if reversed {
            self.mirror_inline_axis(mirror_start, mirror_sum, &mirror_snapshot, &items);
        }
        match column_baselines {
            Some(b) => {
                self.vertical_baselines.insert(container_id, b);
            }
            None => {
                self.vertical_baselines.remove(&container_id);
            }
        }
        natural_w
    }

    /// 折叠空白仍有 DOM Range。列内折叠到相邻光标，换列处跨越两个文本片段，
    /// 只有属于同一 DOM 文本节点的列末、列首才能产生对应的零高度矩形。
    fn emit_vertical_space_rects(&mut self, items: &[InlineItem]) {
        let text_nodes: BTreeSet<_> = items
            .iter()
            .filter_map(|item| match item.payload {
                InlinePayload::Text { text_node_id, .. } => Some(text_node_id),
                _ => None,
            })
            .collect();
        for node in text_nodes {
            let Some(tc) = self.text_clusters.get_mut(&node) else {
                continue;
            };
            let mut start = 0;
            while start < tc.rects.len() {
                if !tc.rects[start].is_empty() {
                    start += 1;
                    continue;
                }
                let mut end = start + 1;
                while end < tc.rects.len() && tc.rects[end].is_empty() {
                    end += 1;
                }
                let before = start.checked_sub(1).and_then(|i| {
                    let r = *tc.rects[i].last()?;
                    let y = self
                        .cluster_caret_end
                        .get(&(node, i))
                        .copied()
                        .unwrap_or(r.y + r.height);
                    Some(Rect {
                        y: floor_layout_unit(y),
                        height: 0.0,
                        ..r
                    })
                });
                let after = tc.rects.get(end).and_then(|rs| rs.first()).map(|&r| {
                    let y = self
                        .vertical_caret_start
                        .get(&(node, end))
                        .copied()
                        .unwrap_or(r.y);
                    Rect {
                        y: floor_layout_unit(y),
                        height: 0.0,
                        ..r
                    }
                });
                for i in start..end {
                    if !tc.slices[i]
                        .text
                        .chars()
                        .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
                    {
                        continue;
                    }
                    // 连续空白只有首个占据换列断点；其余已折叠到下一列的起点。
                    if let Some(r) = before.filter(|previous| {
                        i == start || after.is_none_or(|next| previous.x == next.x)
                    }) {
                        tc.rects[i].push(r);
                    }
                    if let Some(r) = after {
                        if before.is_none_or(|prev| prev.x != r.x) {
                            tc.rects[i].push(r);
                        }
                    }
                }
                start = end;
            }
        }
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
        items: &[InlineItem],
        logical_buf: &str,
        container_style: &ComputedStyle,
        max_inline_size: f64,
        vertical: bool,
        for_min_content: bool,
    ) -> Vec<LineInfo> {
        self.compute_line_breaks_ext(
            container_id,
            items,
            logical_buf,
            container_style,
            max_inline_size,
            max_inline_size,
            vertical,
            for_min_content,
            None,
        )
    }

    /// [`Self::compute_line_breaks`] 的完整形式。
    ///
    /// - `indent_base`：解析 `text-indent` 百分比的行内尺寸。`text-wrap: balance` 以缩窄后的
    ///   可用宽度断行时（Blink `OverrideAvailableWidth`），缩进仍相对原可用宽度；
    /// - `probe`：记下贪心断行经过的全部断行机会与溢出行，供打分断行与二分平衡使用
    ///   （见 `text_wrap.rs`）。
    #[allow(clippy::too_many_arguments)]
    fn compute_line_breaks_ext(
        &self,
        container_id: NodeId,
        items: &[InlineItem],
        logical_buf: &str,
        container_style: &ComputedStyle,
        max_inline_size: f64,
        indent_base: f64,
        vertical: bool,
        for_min_content: bool,
        mut probe: Option<&mut BreakProbe>,
    ) -> Vec<LineInfo> {
        let lang = self.dom.effective_lang(container_id);
        // quirks 下 auto 宽单元格求内容尺寸时图片与相邻文字粘连（sticky_images.rs）。
        let sticky_images =
            for_min_content && self.is_sticky_images_quirk_for_content_size(container_id);
        let sticky_text =
            sticky_images.then(|| self.text_content_for_sticky_images(items, logical_buf));
        let logical_buf: &str = sticky_text.as_deref().unwrap_or(logical_buf);
        // CSS Text 的 word-break 适用于行内内容。保留整个段落的字符上下文，每种用到的取值
        // 各求一份整段断点底稿（逐元素过滤之前，容器取值排第一），再按各行内元素的样式
        // 过滤。行首重切词典段时只改底稿，再对受影响的区间重新过滤，过滤规则只有一处。
        use crate::style::WordBreak;
        let opportunities = |mode: WordBreak| {
            line_break_opportunities_with_white_space(
                logical_buf,
                container_style.line_break,
                mode,
                container_style.white_space,
                lang.as_deref(),
            )
        };
        let mut drafts = vec![(
            container_style.word_break,
            opportunities(container_style.word_break),
        )];
        for mode in [WordBreak::Normal, WordBreak::KeepAll, WordBreak::BreakAll] {
            if mode != container_style.word_break
                && items
                    .iter()
                    .any(|item| self.style(item.owner_elem).word_break == mode)
            {
                drafts.push((mode, opportunities(mode)));
            }
        }
        let mut break_bytes = BTreeSet::new();
        self.apply_inline_break_styles(
            items,
            container_style,
            &drafts,
            0,
            0..=logical_buf.len(),
            &mut break_bytes,
        );
        let hyphen_points = if vertical {
            BTreeMap::new()
        } else {
            self.hyphenation_opportunities(items, logical_buf, &break_bytes)
        };
        // 断在 `idx` 之后时若需插入连字符，返回连字符的样式元素。
        let hyphen_after = |line_start: usize, idx: usize| -> Option<NodeId> {
            if idx + 1 >= items.len() {
                return None;
            }
            if items[idx].is_soft_hyphen() {
                let owner = items[idx].owner_elem;
                return (self.style(owner).hyphens != Hyphens::None).then_some(owner);
            }
            let point = hyphen_points.get(&items[idx].buf_end)?;
            // Blink `ShouldHyphenate`：段落最后一个词只有在它是行首词（或整段只有这一个词）时才断字。
            if point.last_word_of_paragraph && items[line_start].buf_start < point.word_start {
                return None;
            }
            Some(point.owner)
        };
        // Blink `AppendCandidates` 对每个词列出全部断字点，不套用 `ShouldHyphenate` 的段末词规则。
        let hyphen_candidate = |idx: usize| -> Option<NodeId> {
            if idx + 1 >= items.len() {
                return None;
            }
            if items[idx].is_soft_hyphen() {
                let owner = items[idx].owner_elem;
                return (self.style(owner).hyphens != Hyphens::None).then_some(owner);
            }
            hyphen_points
                .get(&items[idx].buf_end)
                .map(|point| point.owner)
        };

        let mut lines: Vec<LineInfo> = Vec::new();
        // CSS Text 3 §5：`white-space: nowrap` 禁止软断行，只按强制 `<br>` 分行。
        if matches!(
            container_style.white_space,
            WhiteSpace::Nowrap | WhiteSpace::Pre
        ) {
            let mut s: usize = 0;
            while s < items.len() {
                while s < items.len() && items[s].is_space() {
                    s += 1;
                }
                if s >= items.len() {
                    break;
                }
                let mut e = s;
                while e < items.len() {
                    let forced = items[e].is_forced_break();
                    e += 1;
                    if forced {
                        break;
                    }
                }
                lines.push(LineInfo {
                    range: s..e,
                    trim_start: self.line_start_trim(items, s),
                    hyphen_owner: None,
                });
                s = e;
            }
            return lines;
        }
        let mut line_start: usize = 0;
        // CSS Text 的原子行内盒边界有独立断行机会；UAX #14 在 U+FFFC 与标点
        // 相邻时会漏掉它们。空行内盒边距的占位项不属于原子对象。
        let atomic = |item: &InlineItem| {
            matches!(item.payload, InlinePayload::Atomic { .. }) && item.shaped_text == "\u{fffc}"
        };
        // UAX #14 LB11 / LB12 / LB12a：词连接符（WJ）与不断行粘连符（GL）两侧不断行，
        // 优先于原子盒边界的断行机会。
        let glue = |ch: Option<char>| {
            use icu_properties::{maps, LineBreak};
            ch.is_some_and(|ch| {
                matches!(
                    maps::line_break().get(ch),
                    LineBreak::WordJoiner | LineBreak::Glue
                )
            })
        };
        let atomic_break = |left: &InlineItem, right: &InlineItem| {
            if sticky_images {
                if let Some(can) = self.sticky_atomic_break(left, right, atomic) {
                    return can;
                }
            }
            (atomic(left) && !glue(right.shaped_text.chars().next()))
                || (atomic(right) && !glue(left.shaped_text.chars().next_back()))
        };

        while line_start < items.len() {
            while line_start < items.len() && items[line_start].is_space() {
                line_start += 1;
            }
            if line_start >= items.len() {
                break;
            }
            // Blink 在每行开头重设 ICU 断行器的起点，行首所在的词典段从这里重新切分。
            // 重切的是各 word-break 底稿，受影响的区间再经同样的逐元素过滤。
            if !lines.is_empty() {
                let at = items[line_start].buf_start;
                let mut changed: Option<(usize, usize)> = None;
                for (mode, draft) in &mut drafts {
                    if let Some(range) = crate::text::resegment_dictionary_at_line_start(
                        logical_buf,
                        at,
                        container_style.line_break,
                        *mode,
                        lang.as_deref(),
                        draft,
                    ) {
                        changed = Some(changed.map_or((range.start, range.end), |(lo, hi)| {
                            (lo.min(range.start), hi.max(range.end))
                        }));
                    }
                }
                if let Some((lo, hi)) = changed {
                    self.apply_inline_break_styles(
                        items,
                        container_style,
                        &drafts,
                        line_start,
                        lo..=hi,
                        &mut break_bytes,
                    );
                }
            }

            // 本行起点之后记下的断行机会来自上一行越界后的试探，按本行的行首状态重新求。
            if let Some(probe) = probe.as_deref_mut() {
                probe.candidates.retain(|&offset, _| offset <= line_start);
            }
            let indent = line_indent(container_style, indent_base, lines.is_empty());
            // 浮动逐行排除区给出的本行宽度（缩进百分比仍相对整个内容宽度）。
            let line_size = if for_min_content {
                max_inline_size
            } else {
                // 竖排同样经由逐行区间读取本列的可用高度（vertical_floats.rs）。
                self.line_width_at(lines.len(), max_inline_size)
            };
            // 制表位原点：缩进 + 浮动让出的偏移（Blink `position_` 从缩进起算，见 `tab_stops`）。
            let float_offset = if for_min_content || vertical {
                0.
            } else {
                self.line_float_offset(
                    lines.len(),
                    max_inline_size,
                    container_style.direction == Direction::Rtl,
                )
            };
            let max_inline_size = (line_size - indent).max(0.);
            // `box-decoration-break: clone`：续行开头先放下仍开着的行内盒的起始边
            // （Blink `RecalcClonedBoxDecorations` 把它计入 position_）。
            let cloned_start = if vertical || lines.is_empty() {
                0.
            } else {
                self.cloned_start_size(container_id, items, line_start)
            };
            let max_inline_size = (max_inline_size - cloned_start).max(0.);
            let tab_origin = indent + float_offset + cloned_start;
            let fits = |w: f64| w <= max_inline_size + (1.0 / 64.0);
            // 行首开标点挤压会改变整行宽度，候选测量与最终排布使用同一判定。
            let trim_start = self.line_start_trim(items, line_start);
            let mut best: Option<(usize, Option<NodeId>)> = None;
            let mut first_overflow: Option<(usize, Option<NodeId>)> = None;
            // 是否因后一个断行机会放不下而结束本行（区别于到段尾或强制换行）。
            let mut overflowed = false;
            // 行内项 `idx` 之后是否为（未被连字符推迟的）断行机会。
            let soft_break_after = |idx: usize| {
                break_bytes.contains(&items[idx].buf_end)
                    && !(idx == line_start
                        && self.style(items[idx].owner_elem).word_break == WordBreak::BreakAll
                        && container_style.line_break != crate::style::LineBreak::Anywhere
                        && crate::text::joins_initial_hyphen(
                            &items[idx].shaped_text,
                            &logical_buf[items[idx].buf_end..],
                        ))
            };
            let mut idx = line_start;
            while idx < items.len() {
                let next_idx = idx + 1;
                let forced = items[idx].is_forced_break()
                    || items[idx].ends_line_in_ruby()
                    // 接续排版在上一段排版的行首处断行（固有尺寸的测量不受影响）。
                    || (max_inline_size.is_finite()
                        && !for_min_content
                        && self.resumes_line_at(container_id, items, next_idx));
                let hyphen = hyphen_after(line_start, idx);
                // anywhere 可在 SHY 前断行，但已有更早合法断点时，应先把连字符的
                // 宽度计入当前候选。放不下就退回前一断点，不把零宽 SHY 推到行首。
                let defer_to_hyphen = best.is_some()
                    && container_style.line_break == crate::style::LineBreak::Anywhere
                    && items.get(next_idx).is_some_and(|next| {
                        next.is_soft_hyphen()
                            && self.style(next.owner_elem).hyphens != Hyphens::None
                    });
                let is_break_after = next_idx == items.len()
                    || forced
                    || atomic_break(&items[idx], &items[next_idx])
                    || (!defer_to_hyphen && soft_break_after(idx))
                    || hyphen.is_some();
                if let Some(probe) = probe.as_deref_mut() {
                    let candidate_hyphen = hyphen.or_else(|| hyphen_candidate(idx));
                    if !forced && (is_break_after || candidate_hyphen.is_some()) {
                        probe.candidates.insert(next_idx, candidate_hyphen);
                    }
                }
                if is_break_after {
                    let mut fit_end =
                        hang_trailing_white_space(items, logical_buf, line_start, next_idx);
                    // CSS Text §4.1.3：pre-wrap 软折行时，行尾保留的空格悬挂；
                    // 它们仍然在当前行生成矩形，break-spaces 则必须占用可用宽度。
                    if next_idx < items.len() && !forced {
                        while fit_end > line_start {
                            let tail = &items[fit_end - 1];
                            if tail.shaped_text != " "
                                || self.style(tail.owner_elem).white_space != WhiteSpace::PreWrap
                            {
                                break;
                            }
                            fit_end -= 1;
                        }
                    }
                    let mut w = self.measure_line_inline_size_at(
                        &items[line_start..fit_end],
                        vertical,
                        ParagraphContext::around(items, line_start, fit_end)
                            .with_tab_origin(tab_origin),
                        trim_start,
                    );
                    if let Some(owner) = hyphen {
                        w += self.hyphen_advance(owner);
                    }
                    if fits(w)
                        || (!for_min_content
                            && hyphen.is_none()
                            && self.end_trim(
                                &items[line_start..fit_end],
                                ParagraphContext::around(items, line_start, fit_end),
                                Some(w),
                                max_inline_size,
                                vertical,
                            ))
                    {
                        best = Some((next_idx, hyphen));
                        if forced {
                            break;
                        }
                    } else {
                        if best.is_none() {
                            first_overflow = Some((next_idx, hyphen));
                        }
                        overflowed = true;
                        break;
                    }
                }
                idx = next_idx;
            }

            let (end, hyphen_owner) = match best {
                Some((end, None)) if overflowed => (
                    break_at_non_hangable_run_end(items, logical_buf, line_start, end),
                    None,
                ),
                Some(b) => b,
                None => {
                    // Blink `HandleOverflow` 让本行溢出或以词内断行重试，二者都关闭打分断行与
                    // 二分平衡（`disable_score_line_break_` / `disable_bisect_line_break_`）。
                    if let Some(probe) = probe.as_deref_mut() {
                        probe.overflow_starts.insert(line_start);
                    }
                    // 第一个合法断点就超宽：`overflow-wrap: break-word / anywhere` 时在词内
                    // 按字素簇截断，否则整个不可断词放进本行（溢出）。
                    let allow_midword = match container_style.overflow_wrap {
                        OverflowWrap::Anywhere => true,
                        OverflowWrap::BreakWord => !for_min_content,
                        OverflowWrap::Normal => false,
                    };
                    // Blink `ShapingLineBreaker::ShapeLine`：溢出时从候选断点
                    // `max(candidate_break, start + 1)` 起找下一个断行机会，候选断点之前（与行首
                    // 同在一个字形簇里）的机会被跳过。min-content 走 Blink
                    // `HandleTextForFastMinContent`，逐个断行机会量词宽，不经过这一步。
                    let (legal_end, legal_hyphen) = match first_overflow {
                        Some((end, hyphen)) if !vertical && !for_min_content => {
                            let floor =
                                self.overflow_break_floor(items, line_start, end, max_inline_size);
                            if end > floor {
                                (end, hyphen)
                            } else {
                                (floor..items.len())
                                    .find_map(|idx| {
                                        let next_idx = idx + 1;
                                        let hyphen = hyphen_after(line_start, idx);
                                        (next_idx == items.len()
                                            || items[idx].is_forced_break()
                                            || items[idx].ends_line_in_ruby()
                                            || atomic_break(&items[idx], &items[next_idx])
                                            || soft_break_after(idx)
                                            || hyphen.is_some())
                                        .then_some((next_idx, hyphen))
                                    })
                                    .unwrap_or((items.len(), None))
                            }
                        }
                        other => other.unwrap_or((items.len(), None)),
                    };
                    if allow_midword && legal_end > line_start + 1 {
                        let mut fit_end = line_start + 1;
                        while fit_end < legal_end {
                            let w = self.measure_line_inline_size_at(
                                &items[line_start..=fit_end],
                                vertical,
                                ParagraphContext::around(items, line_start, fit_end + 1)
                                    .with_tab_origin(tab_origin),
                                trim_start,
                            );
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
                trim_start,
                hyphen_owner,
            });
            line_start = end;
        }
        lines
    }

    /// Blink `ShapingLineBreaker::ShapeLine` 溢出时的断点下限：返回允许在其后断行的最小行内项下标。
    ///
    /// Blink 先取候选断点 `candidate_break = ShapeResult::CachedOffsetForPosition(行首 x + 可用宽度)`，
    /// 即 x 位置不超过该值的最后一个字符；首个合法断点放不下（溢出）时改从
    /// `max(candidate_break, start + 1)` 起找下一个断行机会。字符的 x 位置按
    /// `ShapeResult::ComputePositionData`：同一字形簇（HarfBuzz cluster）的字符共用簇首 x，
    /// 没有自己字形的字符沿用前一个字形的 x，均取 LayoutUnit 上取整。于是可用宽度很小时，与行首
    /// 同在一个字形簇里（或其后紧跟零宽字形）的字符都不超过阈值，簇内更早的断行机会被跳过；行从
    /// 簇中间开始时行首 x 仍是簇首 x。break-all 下 SA 字素簇内每个标量前都是断行机会，窄行里
    /// 实际取用哪一个由此决定，结果取决于字体的整形。
    ///
    /// x 位置取自与行首同元素、不含空格的连续文本（Blink 的 `ShapeResult` 覆盖整个文本项，字形簇
    /// 不会跨过空格）：向前最多回溯 [`OVERFLOW_CLUSTER_WINDOW`] 项找到簇首，向后整形到首个溢出断点
    /// 之后同样多项。`overflow_end` 是首个溢出的合法断点（断在 `overflow_end - 1` 之后）。从右到左
    /// 的文字与竖排不在此建模，返回 `line_start`（不加限制）。
    fn overflow_break_floor(
        &self,
        items: &[InlineItem],
        line_start: usize,
        overflow_end: usize,
        available: f64,
    ) -> usize {
        let first = &items[line_start];
        if !first.is_plain_text() || first.is_space() {
            return line_start;
        }
        let owner = first.owner_elem;
        if self.style(owner).direction == Direction::Rtl {
            return line_start;
        }
        let same_text = |item: &InlineItem| {
            item.is_plain_text() && !item.is_space() && item.owner_elem == owner
        };
        let mut window_start = line_start;
        while window_start > 0
            && line_start - window_start < OVERFLOW_CLUSTER_WINDOW
            && same_text(&items[window_start - 1])
        {
            window_start -= 1;
        }
        let limit = (overflow_end + OVERFLOW_CLUSTER_WINDOW).min(items.len());
        let mut window_end = line_start + 1;
        while window_end < limit && same_text(&items[window_end]) {
            window_end += 1;
        }
        let indices: Vec<usize> = (window_start..window_end).collect();
        let subruns = self.split_indexed_style_font_runs(items, &indices, false);

        // (行内项下标, 字符在行内项文本中的字节偏移, x 位置)，按逻辑顺序。
        let mut chars: Vec<(usize, usize, f64)> = Vec::new();
        let mut total = 0.0_f64;
        let mut last_x = 0.0_f64;
        for sub in &subruns {
            let first_idx = sub.item_indices[0];
            let end_idx = sub.item_indices.last().map_or(first_idx, |&last| last) + 1;
            // `items` 是整段行内项：段内两侧的文字就是整形前后文（与断行测量同一机制）。
            let (before, after) = line_shape_context(
                items,
                first_idx,
                end_idx,
                ParagraphContext::around(items, 0, items.len()),
            );
            let shaped = self.measure_subrun(
                sub,
                false,
                prev_line_char(items, first_idx),
                next_line_char(items, end_idx),
                &items[first_idx],
                (before.as_str(), after.as_str()),
                false,
            );
            let starts: Vec<usize> = sub.text.char_indices().map(|(at, _)| at).collect();
            let mut xs = vec![0.0_f64; starts.len()];
            let mut next = 0usize;
            for glyph in &shaped.glyphs {
                let ci = starts.partition_point(|&at| at < glyph.cluster_byte);
                if ci >= starts.len() {
                    continue;
                }
                // 字形簇顺序倒退（双向重排等）时不按从左到右的位置表求值。
                if ci + 1 < next {
                    return line_start;
                }
                if next <= ci {
                    for x in &mut xs[next..ci] {
                        *x = last_x;
                    }
                    last_x = ceil_layout_unit(total);
                    xs[ci] = last_x;
                }
                total += glyph.x_advance;
                next = ci + 1;
            }
            for x in xs.iter_mut().skip(next) {
                *x = last_x;
            }
            for (&at, &x) in starts.iter().zip(&xs) {
                let local = sub.local_ranges.partition_point(|&(_, end)| end <= at);
                if let (Some(&item), Some(&(item_start, _))) =
                    (sub.item_indices.get(local), sub.local_ranges.get(local))
                {
                    chars.push((item, at - item_start, x));
                }
            }
        }
        let Some(start_x) = chars
            .iter()
            .find(|&&(item, _, _)| item == line_start)
            .map(|&(_, _, x)| x)
        else {
            return line_start;
        };
        // Blink `AvailableWidthToFit()` 另加 1 个 LayoutUnit 的容差。
        let threshold = start_x + available + 1.0 / 64.0;
        // 整个窗口都放得下时不是字形簇造成的溢出，不加限制。
        if threshold >= total {
            return line_start;
        }
        let Some(&(item, offset, _)) = chars.iter().rev().find(|&&(_, _, x)| x <= threshold) else {
            return line_start;
        };
        // 候选断点是字符 `offset` 之前的位置：它是行内项首字符时可断在前一项之后。
        let floor = if offset == 0 {
            item.saturating_sub(1)
        } else {
            item
        };
        floor.max(line_start)
    }

    /// 按各行内元素的样式过滤整段断点底稿，结果写入 `out` 在 `span` 内的部分。
    ///
    /// `drafts` 是各 word-break 取值的整段断点（容器取值排第一）。断点只按其左侧元素的样式
    /// 选用对应底稿，不能把 span 边界直接当成可断位置；容器允许换行时，相邻两项都禁止换行
    /// （`nowrap` / `pre`）的边界不可断。`first` 是 `buf_end` 可能落在 `span` 内的第一个行内项
    /// （行内项按逻辑顺序排列，`buf_end` 单调不减）。
    fn apply_inline_break_styles(
        &self,
        items: &[InlineItem],
        container_style: &ComputedStyle,
        drafts: &[(crate::style::WordBreak, BTreeSet<usize>)],
        first: usize,
        span: std::ops::RangeInclusive<usize>,
        out: &mut BTreeSet<usize>,
    ) {
        let (lo, hi) = (*span.start(), *span.end());
        let stale: Vec<usize> = out.range(span.clone()).copied().collect();
        for b in stale {
            out.remove(&b);
        }
        out.extend(drafts[0].1.range(span.clone()).copied());
        let end = first
            + items[first..]
                .iter()
                .take_while(|item| item.buf_end <= hi)
                .count();
        let affected = &items[first..end];
        for (mode, draft) in &drafts[1..] {
            for item in affected {
                if item.buf_end < lo || self.style(item.owner_elem).word_break != *mode {
                    continue;
                }
                if draft.contains(&item.buf_end) {
                    out.insert(item.buf_end);
                } else {
                    out.remove(&item.buf_end);
                }
            }
        }
        if matches!(
            container_style.white_space,
            WhiteSpace::Nowrap | WhiteSpace::Pre
        ) {
            return;
        }
        for pair in items[first..(end + 1).min(items.len())].windows(2) {
            if pair[0].buf_end < lo || pair[0].buf_end > hi {
                continue;
            }
            if pair.iter().all(|item| {
                matches!(
                    self.style(item.owner_elem).white_space,
                    WhiteSpace::Nowrap | WhiteSpace::Pre
                )
            }) {
                out.remove(&pair[0].buf_end);
            }
        }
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
            // Blink `GetHyphenationWithLimits`：按元素的 `hyphenate-limit-chars` 设置长度限制。
            let hyphenator = hyphenator.with_limits(self.style(owner).hyphenate.limits());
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

    /// Blink `ComputedStyle::HyphenString`：`hyphenate-character` 给了字符串就用它；
    /// 否则主字体有 U+2010 则用它，没有用 U+002D。
    fn hyphen_text<'s>(&self, style: &'s ComputedStyle) -> (&'s str, Option<&LoadedFont>) {
        let primary = self.fonts.primary_font(&style.font_family);
        let has_hyphen = primary.is_some_and(|f| f.has_glyph('\u{2010}'));
        (style.hyphenate.hyphen_string(has_hyphen), primary)
    }

    /// 字形局部先按基线倾斜，再应用纵中横压缩或侧写旋转。字形原点和 L1 前进量不变。
    fn glyph_transform(
        &self,
        style: &ComputedStyle,
        family: &str,
        mut linear: crate::frame::Linear,
    ) -> crate::frame::Linear {
        // 已完成字体匹配的样式：是否合成斜体由所选实例决定（Blink
        // `CSSSegmentedFontFace` + `FontCustomPlatformData`），切变量固定为 Skia 的 1/4。
        if style.font_match.bound {
            if self
                .fonts
                .get(family)
                .is_some_and(|font| font.synthetic_italic())
            {
                let skew = crate::fonts::font_match::SYNTHETIC_ITALIC_SKEW;
                linear[2] -= linear[0] * skew;
                linear[3] -= linear[1] * skew;
            }
            return linear;
        }
        if style.synthesize_style && style.font_skew != 0. {
            let slanted = self
                .fonts
                .get(family)
                .and_then(|font| font.rustybuzz_face(style.font_weight))
                .is_some_and(|face| face.is_italic() || face.is_oblique());
            if !slanted {
                linear[2] -= linear[0] * style.font_skew;
                linear[3] -= linear[1] * style.font_skew;
            }
        }
        linear
    }

    /// 行尾连字符的行进宽度。
    fn hyphen_advance(&self, owner: NodeId) -> f64 {
        self.shaped_hyphen(owner)
            .iter()
            .map(|run| run.total_advance)
            .sum()
    }

    /// Blink `HyphenResult::Shape`：按元素字体整形连字符串。主字体能覆盖整串时只用主字体
    /// （默认的 U+2010 / U+002D 走这条）；否则按字素簇沿 font-family 回退栈分段整形，
    /// 对应 HarfBuzzShaper 的逐段字体回退。空串（`hyphenate-character: ""`）返回空。
    fn shaped_hyphen(&self, owner: NodeId) -> Vec<crate::text::ShapedRun> {
        let style = self.style(owner);
        let (text, primary) = self.hyphen_text(style);
        let lang = self.dom.effective_lang(owner);
        let opts = ShapeOptions {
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
            font: crate::font_features::FontContext::new(style, self.fonts),
        };
        let segments = crate::style::hyphenate_style::font_segments(text, primary, |ch| {
            self.fonts.resolve_for_char(&style.font_family, ch)
        });
        segments
            .into_iter()
            .map(|(range, font)| shape_run(&text[range], font, opts))
            .collect()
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
        first_line: Option<&BTreeMap<NodeId, ComputedStyle>>,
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
            let (line_start_x, line_end_x) = line_edges[line_idx];
            // 折行空格从上一个逻辑字素簇的末端开始。双向文本中这个位置
            // 可能在行中间，且方向未必与容器相同。
            let end_x = trim_end
                .checked_sub(1)
                .filter(|&i| i >= range.start)
                .and_then(|i| {
                    let InlinePayload::Text {
                        text_node_id,
                        cluster_idx,
                        ..
                    } = items[i].payload
                    else {
                        return None;
                    };
                    let tc = self.text_clusters.get(&text_node_id)?;
                    let r = tc.rects.get(cluster_idx)?.last()?;
                    let content: String = items[range.start..trim_end]
                        .iter()
                        .map(|it| it.shaped_text.as_str())
                        .collect();
                    let rtl = bidi_visual_runs(&content, container_style.direction)
                        .iter()
                        .any(|run| run.rtl && run.byte_end == content.len());
                    Some(if rtl {
                        r.x
                    } else {
                        floor_layout_unit(
                            *self.cluster_caret_end.get(&(text_node_id, cluster_idx))?,
                        )
                    })
                })
                .unwrap_or(match container_style.direction {
                    Direction::Ltr => line_end_x,
                    Direction::Rtl => line_start_x,
                });
            let next_start_x = self.next_line_logical_caret_x(
                items,
                &lines[line_idx + 1].range,
                origin_x,
                max_width,
                container_style.direction,
            );

            // Range 只会与本 DOM 文本节点的片段相交。空格在节点边界时，不能
            // 把前一个或下一个节点的光标当成它自己的零宽矩形。
            let text_node = |item: &InlineItem| match item.payload {
                InlinePayload::Text { text_node_id, .. } => Some(text_node_id),
                _ => None,
            };
            let previous = items[range.start..trim_end].last().and_then(text_node);
            let next = items
                .get(lines[line_idx + 1].range.start)
                .and_then(text_node);
            let next_first =
                items
                    .get(lines[line_idx + 1].range.start)
                    .and_then(|it| match it.payload {
                        InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            ..
                        } => Some((text_node_id, cluster_idx)),
                        _ => None,
                    });
            for ws in &items[trim_end..range.end] {
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    is_space: true,
                    ..
                } = ws.payload
                {
                    // 行尾的零宽矩形属于本行：首行按首行样式（`::first-line`）取字体度量；
                    // 下一行行首的矩形取普通样式。
                    let line_style = first_line
                        .filter(|_| line_idx == 0)
                        .and_then(|o| o.get(&ws.owner_elem))
                        .unwrap_or_else(|| self.style(ws.owner_elem));
                    let m = self.resolve_font_metrics(line_style);
                    let height = snap_layout_unit(m.ascent + m.descent);
                    let m_next = self.resolve_font_metrics(self.style(ws.owner_elem));
                    let height_next = snap_layout_unit(m_next.ascent + m_next.descent);
                    // 单独包裹在行内元素里的折行空白不产生文本矩形，但行内盒本身
                    // 仍在上一行的逻辑光标处有零宽片段。非空片段会在定位结束时覆盖它。
                    if previous != Some(text_node_id)
                        && next != Some(text_node_id)
                        && self.style(ws.owner_elem).display == Display::Inline
                    {
                        // 前一个文字片段的右边框和内边距也在此空元素之前。
                        let x = if previous.is_some() {
                            self.caret_after_item(
                                items,
                                trim_end.checked_sub(1),
                                container_style.direction,
                                Some(ws.owner_elem),
                            )
                            .map_or(end_x, |(x, _)| x)
                        } else {
                            end_x
                        };
                        self.box_rects.entry(ws.owner_elem).or_insert(Rect {
                            x,
                            y: snap_layout_unit(geoms[line_idx].baseline - m.ascent),
                            width: 0.,
                            height,
                        });
                    }
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        if previous == Some(text_node_id) {
                            tc.rects[cluster_idx].push(Rect {
                                x: end_x,
                                y: snap_layout_unit(geoms[line_idx].baseline - m.ascent),
                                width: 0.0,
                                height,
                            });
                        }
                        if next == Some(text_node_id) {
                            let rect = Rect {
                                x: next_start_x,
                                y: snap_layout_unit(geoms[line_idx + 1].baseline - m_next.ascent),
                                width: 0.0,
                                height: height_next,
                            };
                            tc.rects[cluster_idx].push(rect);
                            // 下一行首个文字子项被省略号截断时另有一份截断副本片段，
                            // 它同样从这个位置开始（见 `copy_truncated_child_rects`）。
                            if next_first
                                .is_some_and(|k| self.overflow.truncated_copy_starts.contains(&k))
                            {
                                tc.rects[cluster_idx].push(rect);
                            }
                        }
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
            floor_layout_unit(
                self.cluster_caret_end
                    .get(&(text_node_id, cluster_idx))
                    .copied()
                    .unwrap_or(rect.x + rect.width),
            )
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
            if self.is_out_of_flow(child) {
                if !vertical && self.style(child).original_display_inline {
                    if let Some(log) = self.collapse_log.as_mut() {
                        log.push(CollapsedMark::OutOfFlow {
                            elem: child,
                            after_item: items.len().checked_sub(1),
                        });
                    }
                }
                continue;
            }
            // 行内内容中间的浮动：记下它之前的行内项数，由断行逐行放置（floats.rs）。
            // 浮动对空白折叠透明，前后的空格照常折叠。
            if self.is_float_box(child) {
                if let Some(anchors) = self.inline_float_anchors.as_mut() {
                    anchors.push((child, items.len()));
                }
                continue;
            }
            match &self.dom.node(child).kind {
                NodeKind::Element { tag, .. } => {
                    let is_br = tag == "br";
                    let is_replaced = crate::images::is_replaced(Some(tag.as_str()));
                    let cstyle = self.style(child).clone();
                    if cstyle.display == Display::None {
                        self.box_rects.insert(child, zero_rect());
                    } else if cstyle.display == Display::Contents {
                        self.box_rects.insert(child, zero_rect());
                        let grand = self.dom.node(child).children.clone();
                        self.collect_inline_children(
                            elem_id,
                            &grand,
                            vertical,
                            items,
                            buf,
                            prev_was_space,
                        );
                    } else if is_br {
                        // 强制断行前可折叠的空格没有字宽，整个尾串映射到行末。
                        // 保留带边缘的行内项，避免丢失盒的边距和装饰。
                        if !vertical
                            && items
                                .last()
                                .is_some_and(|it| it.is_space() && it.edges.is_empty())
                        {
                            let tail = items.pop().unwrap();
                            buf.truncate(tail.buf_start);
                            if let (
                                Some(log),
                                InlinePayload::Text {
                                    text_node_id,
                                    cluster_idx,
                                    ..
                                },
                            ) = (self.collapse_log.as_mut(), tail.payload)
                            {
                                let before = items.len().checked_sub(1);
                                for mark in log.iter_mut().rev() {
                                    let (CollapsedMark::Space { after_item, .. }
                                    | CollapsedMark::EmptyInline { after_item, .. }
                                    | CollapsedMark::OutOfFlow { after_item, .. }) = mark;
                                    if *after_item != Some(items.len()) {
                                        break;
                                    }
                                    *after_item = before;
                                }
                                log.push(CollapsedMark::Space {
                                    text_node: text_node_id,
                                    cluster_idx,
                                    owner: tail.owner_elem,
                                    after_item: before,
                                });
                            }
                        }
                        // `<br>`：强制断行（UAX #14 BK），其后的行首空白照常折叠。
                        let buf_start = buf.len();
                        buf.push('\n');
                        items.push(InlineItem {
                            edges: Vec::new(),
                            owner_elem: elem_id,
                            shaped_text: String::new(),
                            buf_start,
                            buf_end: buf.len(),
                            payload: InlinePayload::ForcedBreak {
                                elem_id: child,
                                cluster: None,
                            },
                        });
                        *prev_was_space = true;
                    } else if matches!(cstyle.display, Display::InlineBlock | Display::InlineFlex)
                        || is_replaced
                        || (!vertical && self.ruby_base_depth > 0 && self.is_block_box(child))
                    {
                        // 原子行内盒：整体参与断行，按 U+FFFC 参与 UAX #14 / UAX #9。
                        let buf_start = buf.len();
                        buf.push('\u{FFFC}');
                        items.push(InlineItem {
                            edges: Vec::new(),
                            owner_elem: elem_id,
                            shaped_text: "\u{FFFC}".to_owned(),
                            buf_start,
                            buf_end: buf.len(),
                            payload: InlinePayload::Atomic { elem_id: child },
                        });
                        *prev_was_space = false;
                    } else if cstyle.display == Display::Ruby {
                        let before = items.len();
                        self.collect_ruby_columns(child, vertical, items, buf, prev_was_space);
                        if items.len() == before {
                            // 没有任何 ruby 柱的 `<ruby>` 与空行内盒一样只留开闭标签（Blink 为空
                            // 行内盒生成盒片段），它和其中同样为空的 `<rb>` 等取光标位置。
                            self.log_empty_inline_tree(child, before.checked_sub(1));
                        }
                    } else if vertical
                        && cstyle.text_combine_upright == TextCombineUpright::All
                        && !crate::writing_modes::is_horizontal_typographic(&cstyle)
                    {
                        // Blink `LayoutTextCombine::IsSupportedMode`：sideways-* 是横排排版模式，不做纵中横。
                        self.collect_text_combine(child, items, buf, prev_was_space);
                    } else {
                        let before = items.len();
                        self.collect_inline_items(child, vertical, items, buf, prev_was_space);
                        if vertical && cstyle.display == Display::Inline && items.len() > before {
                            // 竖排行内盒的行内轴边缘（物理上下边）：与横排相同按盒的方向分到
                            // 逻辑首末片段——排版时的上边（行左）对 LTR 盒是起始边、对 RTL 盒是
                            // 结束边；`sideways-lr` 先自上而下排再镜像，排版时的上边是物理下边。
                            // 双向重排后再挂到盒在列内视觉范围的两端（`place_vertical_edges_visually`）。
                            let end = items.len() - 1;
                            let [pass_top, pass_bottom] = vertical_pass_sides(&cstyle);
                            let (first, last) = if cstyle.direction == Direction::Ltr {
                                (before, end)
                            } else {
                                (end, before)
                            };
                            for (side, at) in [(pass_top, first), (pass_bottom, last)] {
                                let advance = cstyle.margin[side]
                                    + cstyle.padding[side]
                                    + cstyle.border_width[side];
                                if advance != 0.0 {
                                    items[at].edges.push(InlineEdge {
                                        elem: child,
                                        side,
                                        advance,
                                    });
                                }
                            }
                        }
                        if !vertical && cstyle.display == Display::Inline && items.len() > before {
                            // CSS Inline §2：外边距参与行进，边框与内边距另计入 getBoundingClientRect。
                            // 这里按逻辑方向分配，后续 bidi 重排时盒边与对应字素一起排列。
                            let end = items.len() - 1;
                            for side in [3, 1] {
                                let advance = cstyle.margin[side]
                                    + cstyle.padding[side]
                                    + cstyle.border_width[side];
                                if advance != 0.0 || cstyle.margin[side] != 0.0 {
                                    let first = (side == 3) == (cstyle.direction == Direction::Ltr);
                                    items[if first { before } else { end }].edges.push(
                                        InlineEdge {
                                            elem: child,
                                            side,
                                            advance,
                                        },
                                    );
                                }
                            }
                        }
                        if !vertical
                            && items.len() == before
                            && cstyle.display == Display::Inline
                            && [1, 3].iter().any(|&side| {
                                cstyle.margin[side] != 0.
                                    || cstyle.padding[side] != 0.
                                    || cstyle.border_width[side] != 0.
                            })
                        {
                            // 空行内盒也有两个实体边缘。用无断点的占位符参与行内测量，
                            // 保留原始 DOM 文本和跨边界空白折叠状态。
                            let start = buf.len();
                            buf.push('\u{2060}');
                            items.push(InlineItem {
                                owner_elem: elem_id,
                                edges: Vec::new(),
                                payload: InlinePayload::Atomic { elem_id: child },
                                shaped_text: "\u{2060}".into(),
                                buf_start: start,
                                buf_end: buf.len(),
                            });
                        }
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
                    // 大小写映射有跨字素簇的上下文（Final_Sigma、希腊语大写），按整个文本节点映射。
                    let mut mapped = if boundaries.is_some() {
                        Vec::new()
                    } else {
                        transform_text_node(&slices, style.text_transform, lang.as_deref())
                    };
                    for (cluster_idx, slice) in slices.iter().enumerate() {
                        let is_ws = slice
                            .text
                            .chars()
                            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
                        if is_ws
                            && slice.text == "\n"
                            && !matches!(style.white_space, WhiteSpace::Normal | WhiteSpace::Nowrap)
                        {
                            // 保留换行符本身的零宽 Range；连续换行各自占一行。
                            let buf_start = buf.len();
                            buf.push('\n');
                            items.push(InlineItem {
                                edges: Vec::new(),
                                owner_elem: elem_id,
                                shaped_text: String::new(),
                                buf_start,
                                buf_end: buf.len(),
                                payload: InlinePayload::ForcedBreak {
                                    elem_id: child,
                                    cluster: Some(cluster_idx),
                                },
                            });
                            *prev_was_space = true;
                            continue;
                        }
                        // 保留的空格作为普通字素整形，不能被块首、行首和行末的折叠逻辑吞掉。
                        if is_ws
                            && matches!(
                                style.white_space,
                                WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
                            )
                        {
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
                                edges: Vec::new(),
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
                        let transformed = if let Some(starts) = &boundaries {
                            capitalize_cluster(
                                &slice.text,
                                !starts.contains(&slice.byte_start),
                                lang.as_deref(),
                            )
                        } else {
                            std::mem::take(&mut mapped[cluster_idx])
                        };
                        // break-all 下 SA 字素簇内每个标量前都是断行机会（Blink 类对表）。
                        // 拆成多个行内项，同一行上的片段仍合并整形；窄行里取用哪一个由
                        // `overflow_break_floor` 按字形簇判定。
                        let split = if !vertical
                            && style.word_break == crate::style::WordBreak::BreakAll
                            && style.line_break != crate::style::LineBreak::Anywhere
                        {
                            crate::text::complex_break_offsets(&transformed)
                        } else {
                            Vec::new()
                        };
                        let text = if is_shy { "" } else { &transformed };
                        let mut from = 0;
                        for to in split.into_iter().chain(std::iter::once(text.len())) {
                            let buf_start = buf.len();
                            let fragment = &text[from..to];
                            // U+00AD 本身没有墨迹，但断行算法必须看见它。抹掉它会使前一个字母
                            // 与软连字符共用 buf_end，从而凭空多出一个不计连字符宽度的断点。
                            // hyphens:none 仍按未插入过软连字符的单词断行。
                            if is_shy && style.hyphens != Hyphens::None {
                                buf.push('\u{00ad}');
                            } else {
                                buf.push_str(fragment);
                            }
                            items.push(InlineItem {
                                edges: Vec::new(),
                                owner_elem: elem_id,
                                shaped_text: fragment.to_owned(),
                                buf_start,
                                buf_end: buf.len(),
                                payload: InlinePayload::Text {
                                    text_node_id: child,
                                    cluster_idx,
                                    is_space: false,
                                    is_soft_hyphen: is_shy,
                                },
                            });
                            from = to;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 对齐 Blink `LineBreaker::HandleRuby` 与 `HandleOverflow` 对 ruby 柱的重试：先按完整列
    /// 试排，再逐行检查被推到下一行行首、或在行首仍放不下的 ruby 柱。非整块（见
    /// [`RubySubLine::is_monolithic`]）的列在基文与注音两条子行里分别截断：前半列排入当前行并
    /// 结束该行，后半列成为下一行行首的新列，可以再次拆分。只在基文与注音都是纯文本时拆分。
    ///
    /// 横排与竖排共用：`vertical` 时按竖排前进量测量行内尺寸与基文、注音子行。`indent_base`
    /// 是解析 `text-indent` 百分比的原可用宽度（`text-wrap: balance` 缩窄 `width` 时不变）。
    #[allow(clippy::too_many_arguments)]
    fn break_ruby_lines(
        &self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        width: f64,
        indent_base: f64,
        vertical: bool,
        collapsed: &mut [CollapsedMark],
    ) -> Vec<LineInfo> {
        let style = self.style(container);
        let layout = |items: &[InlineItem]| {
            self.compute_line_breaks_ext(
                container,
                items,
                text,
                style,
                width,
                indent_base,
                vertical,
                false,
                None,
            )
        };
        let mut lines = layout(items);
        if !width.is_finite() {
            return lines;
        }
        let is_ruby = |item: &InlineItem| matches!(item.payload, InlinePayload::RubyColumn { .. });
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i].range.clone();
            // Blink `AvailableWidthToFit()`：可用宽度另加 1 个 LayoutUnit 的容差。
            let indent = line_indent(style, indent_base, line.start == 0);
            let tab_origin = if vertical { 0.0 } else { indent };
            let available = (self.line_width_at(i, width) - indent).max(0.0) + 1.0 / 64.0;
            let mut split: Option<(usize, InlineItem, InlineItem)> = None;
            // 行首 ruby 柱：自身比整行宽，或其后不可断开的内容使本行溢出。
            if is_ruby(&items[line.start]) {
                let end = trim_trailing_spaces(items, line.start, line.end);
                let used = self.measure_line_inline_size(
                    &items[line.start..end],
                    vertical,
                    ParagraphContext::around(items, line.start, end).with_tab_origin(tab_origin),
                );
                split = self
                    .split_ruby_column(
                        &items[line.start],
                        available,
                        0.0,
                        used > available,
                        true,
                        vertical,
                    )
                    .map(|(left, right)| (line.start, left, right));
            }
            // 行末：下一行以 ruby 柱开头，且本行不是因强制断行或在 ruby 柱内断开而结束。
            let next_start = lines.get(i + 1).map(|l| l.range.start);
            if split.is_none()
                && line.end > line.start
                && next_start == Some(line.end)
                && is_ruby(&items[line.end])
                && !items[line.end - 1].is_forced_break()
                && !items[line.end - 1].ends_line_in_ruby()
            {
                // Blink `RemainingAvailableWidth()`：行内已有内容（含其后的空格）之后的剩余宽度。
                let remaining = available
                    - self.measure_line_inline_size_at(
                        &items[line.clone()],
                        vertical,
                        ParagraphContext::around(items, line.start, line.end)
                            .with_tab_origin(tab_origin),
                        lines[i].trim_start,
                    );
                if remaining > 0.0 {
                    let pair = [items[line.end - 1].clone(), items[line.end].clone()];
                    let start_overhang = self
                        .measure_ruby_column(&pair, 1, vertical, &[])
                        .start_overhang;
                    split = self
                        .split_ruby_column(
                            &items[line.end],
                            remaining,
                            start_overhang,
                            true,
                            false,
                            vertical,
                        )
                        .map(|(left, right)| (line.end, left, right));
                }
            }
            if let Some((index, left, right)) = split {
                items.splice(index..=index, [left, right]);
                for mark in &mut *collapsed {
                    let (CollapsedMark::Space { after_item, .. }
                    | CollapsedMark::EmptyInline { after_item, .. }
                    | CollapsedMark::OutOfFlow { after_item, .. }) = mark;
                    if let Some(after) = after_item {
                        if *after >= index {
                            *after += 1;
                        }
                    }
                }
                lines = layout(items);
            }
            i += 1;
        }
        lines
    }

    /// 按 Blink `HandleRuby` 拆分一个 ruby 柱，返回（排入当前行的前半列, 后半列）。
    ///
    /// - `available`：放置该列时的剩余宽度（已含 1 个 LayoutUnit 容差）；
    /// - `start_overhang`：该列可探入前方文字的量，整列放得下时才计入；
    /// - `pushed`：整列放得下时，其后不可断开的内容仍使本行溢出（Blink 回退到该列并以
    ///   `retry_size` 重试）；
    /// - `first_on_line`：该列是行内首项，重试也缩不短时不能再向前回退，接受拆分结果；
    /// - `vertical`：竖排时基文与注音子行按竖排前进量整形（Blink 断行器只看行内尺寸，与书写
    ///   方向无关）。
    fn split_ruby_column(
        &self,
        item: &InlineItem,
        available: f64,
        start_overhang: f64,
        pushed: bool,
        first_on_line: bool,
        vertical: bool,
    ) -> Option<(InlineItem, InlineItem)> {
        let InlinePayload::RubyColumn {
            ruby_elem,
            is_first_in_ruby,
            is_last_in_ruby,
            base_items,
            rt_elem: Some(rt_elem),
            rt_items,
            ..
        } = &item.payload
        else {
            return None;
        };
        if !base_items
            .iter()
            .chain(rt_items)
            .all(InlineItem::is_plain_text)
        {
            return None;
        }
        let ruby_style = self.style(*ruby_elem);
        // Blink `IsMonolithicRuby`：不自动换行（`auto_wrap_` 为假）时整列不可拆。
        if matches!(ruby_style.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre) {
            return None;
        }
        let base = self.ruby_sub_line(base_items, *ruby_elem, 0, vertical);
        // 注音子行以 `WhitespaceState::kLeading` 开始：行首空格折叠，不占宽度、不作断点。
        let lead = rt_items.iter().take_while(|it| it.is_space()).count();
        let ann = self.ruby_sub_line(rt_items, *rt_elem, lead, vertical);
        if base.is_monolithic(&ann) {
            return None;
        }
        let (base_size, ann_size) = (base.width(base.len()), ann.width(ann.len()));
        let ruby_size = base_size.max(ann_size);
        // 以 LayoutUnit 定点整数复现 Blink 的 `a * b / c`（乘、除各自向零截断）。
        let lu = |v: f64| (v * 64.0).round() as i64;
        let scale = |a: f64, b: f64, c: f64| -> f64 {
            if lu(c) <= 0 {
                return 0.0;
            }
            (64 * (lu(a) * lu(b) / 64) / lu(c)) as f64 / 64.0
        };
        // 一次截断：基文按 `base_target` 断行；基文被截断时注音按 `annotation_limit` 断行，
        // 基文完整放下时注音也完整放下。返回（基文项数, 注音项数, 基文宽, 列宽）。
        let attempt = |base_target: f64, annotation_limit: &dyn Fn(f64) -> f64| {
            let kb = base.break_at(base_target);
            let base_width = base.width(kb);
            let ka = if kb < base.len() {
                ann.break_at(annotation_limit(base_width))
            } else {
                ann.len()
            };
            (kb, ka, base_width, base_width.max(ann.width(ka)))
        };
        // `HandleOverflow` 回退到该列时以已排基文宽 `retry_size` 重试：基文目标比它少 1px，
        // 注音按新基文宽占原基文宽的比例截断。
        let retry =
            |retry_size: f64| attempt(retry_size - 1.0, &|width| scale(ann_size, width, base_size));
        // 重试缩短了基文即结束本行；缩不短时只有行内首项接受拆分（无法再向前回退）。
        let accept_retry = |retry_size: f64| {
            let r = retry(retry_size);
            ((r.2 > 0.0 && r.2 != retry_size) || (first_on_line && r.0 < base.len())).then_some(r)
        };
        let chosen = if ruby_size <= available + start_overhang {
            if !pushed {
                return None;
            }
            accept_retry(base_size)
        } else {
            let first = attempt(scale(available, base_size, ruby_size), &|_| {
                scale(available, ann_size, ruby_size)
            });
            if first.0 < base.len() && first.3 <= available {
                Some(first)
            } else {
                // 整列（基文未被截断）或前半列仍超出可用宽度：`HandleOverflowIfNeeded` 回退重试。
                accept_retry(first.2)
            }
        }?;
        let (kb, ka, _, _) = chosen;
        if kb == 0 || kb >= base.len() {
            return None;
        }
        // 注音断点前的折叠空格在两行各留一个零宽矩形：前半列保留到断点，后半列从空格起。
        let space_start = (lead..ka)
            .rev()
            .take_while(|&j| rt_items[j].is_space())
            .last()
            .unwrap_or(ka);
        let byte = base_items[kb].buf_start - base_items[0].buf_start;
        if !item.shaped_text.is_char_boundary(byte) {
            return None;
        }
        let mut left = item.clone();
        let mut right = item.clone();
        right.shaped_text = left.shaped_text.split_off(byte);
        left.buf_end = left.buf_start + byte;
        right.buf_start = left.buf_end;
        left.payload = InlinePayload::RubyColumn {
            ruby_elem: *ruby_elem,
            is_first_in_ruby: *is_first_in_ruby,
            is_last_in_ruby: false,
            base_items: base_items[..kb].to_vec(),
            rt_elem: Some(*rt_elem),
            rt_items: rt_items[..ka].to_vec(),
            ends_line: true,
        };
        right.payload = InlinePayload::RubyColumn {
            ruby_elem: *ruby_elem,
            is_first_in_ruby: false,
            is_last_in_ruby: *is_last_in_ruby,
            base_items: base_items[kb..].to_vec(),
            rt_elem: Some(*rt_elem),
            rt_items: rt_items[space_start..].to_vec(),
            ends_line: false,
        };
        Some((left, right))
    }

    /// 以 max-content 方式整形 ruby 基文或注音子行（Blink `CreateSubLineInfo`），记录各项前进宽度、
    /// 字形数与按该元素样式求得的断行机会。`lead` 之前的项是已折叠的行首空格。
    fn ruby_sub_line(
        &self,
        items: &[InlineItem],
        elem: NodeId,
        lead: usize,
        vertical: bool,
    ) -> RubySubLine {
        let style = self.style(elem);
        let run = self.shape_ruby_run(&items[lead..], vertical);
        let mut text = String::new();
        let mut ends = Vec::with_capacity(items.len() - lead);
        for it in &items[lead..] {
            text.push_str(&it.shaped_text);
            ends.push(text.len());
        }
        let opportunities = line_break_opportunities_with_white_space(
            &text,
            style.line_break,
            style.word_break,
            style.white_space,
            self.dom.effective_lang(elem).as_deref(),
        );
        RubySubLine {
            lead,
            breaks: ends.iter().map(|end| opportunities.contains(end)).collect(),
            glyphs: run.shaped.iter().map(|(_, s)| s.glyphs.len()).sum(),
            items: items[lead..].to_vec(),
            advances: run.advances,
        }
    }

    /// 求各行之间为注解（注音、着重号）留出的间距与末行留给后继的空白：注解超出行盒的
    /// 部分可以借用相邻行的空白，剩余部分才会推开两行。返回每行之前的附加间距（末项为末行
    /// 之后），以及末行在块轴结束侧留下、可供后继兄弟块首行借用的空白（不含本盒内边距，
    /// 由块盒排版并入）。空注音不参与避让。
    ///
    /// `lr` 表示 `vertical-lr`：块轴从物理左侧（line-under）推进到右侧（line-over）。
    /// `after_sibling` 表示这些行属于前面已有流内兄弟的匿名块（`container` 是其父盒）。
    fn line_annotations(
        &self,
        container: NodeId,
        lines: &[LineInfo],
        items: &[InlineItem],
        vertical: bool,
        lr: bool,
        after_sibling: bool,
    ) -> (Vec<LineAnnotations>, f64) {
        let mut rows = vec![LineAnnotations::default(); lines.len() + 1];
        let style = self.style(container);
        let fm = self.resolve_font_metrics(style);
        let lh = self.resolve_line_height(style);
        // 横排半行距与行盒一致，按 ascent + descent 计算（不含行间距 line gap）；
        // 竖排列宽取 `line-height: normal` 的字体盒。
        let font_box = if vertical {
            fm.line_height_normal
        } else {
            fm.ascent + fm.descent
        };
        let leading = lh - font_box;
        let before = (leading / 2.0).floor();
        let after = leading - before;
        let (start_blank, end_blank) = if vertical {
            let pad = ((fm.line_height_normal - style.font_size) / 2.0).floor();
            (pad + before, pad + after)
        } else {
            (
                (fm.ascent - fm.typo_ascent - 1.0).max(0.0) + before,
                (fm.descent - fm.typo_descent - 1.0).max(0.0) + after,
            )
        };
        if !items.iter().any(|it| {
            matches!(it.payload, InlinePayload::RubyColumn { .. })
                || (it.is_plain_text() && self.style(it.owner_elem).emphasis_mark().is_some())
        }) {
            let end = if lines.is_empty() { 0.0 } else { end_blank };
            return (rows, end);
        }
        let edge = match (vertical, lr) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 3,
        };
        // 前一流内兄弟末行下侧的富余、其结束侧内边距与二者之间的折叠外边距相加后
        // 也可借用（块排版传入）；本盒起始边有边框时隔断。
        let carried = if vertical {
            self.vertical_annotation_space
        } else {
            self.horizontal_annotation_space
        };
        // 匿名块没有自己的内边距与边框：前面已有兄弟时首行只借用传入的空白，父盒的
        // 起始内边距、外边距与边框都在前一兄弟之前，不再计入也不隔断。
        let mut previous = if after_sibling {
            carried
        } else {
            // 首行可用包含块起始边的折叠外边距；末行则需要把注音计入自身高度。
            let mut previous = style.padding[edge] + style.margin[edge].max(0.0);
            let mut cur = container;
            while let Some(parent) = self.dom.node(cur).parent {
                if self.dom.tag_name(parent).is_none() {
                    break;
                }
                // 只有首个流内子盒能借用祖先的起始外边距，后续兄弟不能跨过已有内容。
                if self
                    .dom
                    .node(parent)
                    .children
                    .iter()
                    .take_while(|&&id| id != cur)
                    .any(|&id| match &self.dom.node(id).kind {
                        NodeKind::Text(text) => !text.trim().is_empty(),
                        NodeKind::Element { .. } => {
                            self.style(id).display != Display::None && !self.is_out_of_flow(id)
                        }
                        _ => false,
                    })
                {
                    break;
                }
                let parent_style = self.style(parent);
                if parent_style.padding[edge] > 0.0 || parent_style.border_width[edge] > 0.0 {
                    break;
                }
                previous = previous.max(style.padding[edge] + parent_style.margin[edge]);
                cur = parent;
            }
            if style.border_width[edge] == 0.0 {
                previous = previous.max(carried + style.padding[edge]);
            }
            previous
        };
        let mut prev_has_under = false;
        for (i, line) in lines.iter().enumerate() {
            let extent = (!vertical).then(|| {
                self.line_extent(
                    &items[line.range.clone()],
                    container,
                    style,
                    line.hyphen_owner,
                )
            });
            let mut start = start_blank;
            let mut end = end_blank;
            let mut has_over = false;
            let mut has_under = false;
            let mut base_descent = 0.0_f64;
            let mut under_rt: Option<VExtent> = None;
            // 横排按 Blink `ComputeAnnotationOverflow` 由行内各项的 em 盒与注音求上下留白。
            let horizontal = extent.map(|line_box| {
                self.horizontal_annotation_overflow(
                    &items[line.range.clone()],
                    container,
                    line_box,
                    style.font_size,
                )
            });
            if let Some(overflow) = &horizontal {
                start = overflow.start;
                end = overflow.end;
                has_over = overflow.has_over;
                has_under = overflow.has_under;
                rows[i].over_offset = overflow.over_offset;
                rows[i].under_offset = overflow.under_offset;
            }
            for item in items[line.range.clone()]
                .iter()
                .filter(|_| horizontal.is_none())
            {
                // 着重号和同侧注音共用行间区域。着重号采用半个 em 的标记盒，按整像素
                // 向外取整；同一行内多个标记取最大占用量，不累加、不扩大字素选择框。
                if item.is_plain_text() {
                    let base = self.style(item.owner_elem);
                    if base.emphasis_mark().is_some()
                        && item
                            .shaped_text
                            .chars()
                            .next()
                            .is_some_and(crate::style::emphasis_style::can_receive_emphasis)
                    {
                        let extent = (base.font_size / 2.).ceil();
                        let under = if vertical {
                            base.emphasis_left
                        } else {
                            base.emphasis_under
                        };
                        if under {
                            has_under = true;
                            end = end.min(end_blank - extent);
                        } else {
                            has_over = true;
                            start = start.min(start_blank - extent);
                        }
                    }
                    continue;
                }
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
                if rt_items.is_empty() {
                    continue;
                }
                let rt_style = self.style(*rt);
                let under = self.style(*ruby_elem).ruby_position == RubyPosition::Under;
                let available = if vertical {
                    let dist =
                        (style.font_size / 2.0).ceil() + 2.0 * (rt_style.font_size / 2.0).ceil();
                    fm.line_height_normal / 2.0 + if under { after } else { before } - dist
                } else {
                    // 基文与注音的 em 盒按实际排字片段的字号合并：内嵌行内盒改了字号时，
                    // 不能沿用 ruby / rt 元素自身的字号。
                    let rt_box = self.ruby_run_extent(rt_items, *rt);
                    let base = self.ruby_run_extent(base_items, *ruby_elem);
                    if under {
                        base_descent = base_descent.max(base.descent);
                        under_rt.get_or_insert(rt_box).unite(rt_box);
                        continue;
                    }
                    let line = extent.expect("横排行盒");
                    line.ascent - base.ascent - rt_box.ascent - rt_box.descent
                };
                if under {
                    has_under = true;
                    end = end.min(available);
                } else {
                    has_over = true;
                    start = start.min(available);
                }
            }
            // 横排同行的下置注音共享基线。叠加最大基文下沿与注音升部，
            // 只补足行距容纳不下的部分；空注音可以对齐，但不独自撑高行盒。
            if let (Some(line), Some(rt)) = (extent, under_rt) {
                let offset = base_descent + rt.ascent;
                rows[i].under_offset = Some(offset);
                end = end.min(line.descent - offset - rt.descent);
                has_under = true;
            }
            // over / under 是物理侧；按块轴推进方向换成「先遇到的一侧」与「后遇到的一侧」。
            let (lead, lead_has, trail, trail_has) = if lr {
                (end, has_under, start, has_over)
            } else {
                (start, has_over, end, has_under)
            };
            if prev_has_under || lead_has {
                rows[i].gap_before = (-previous - lead).max(0.0);
            }
            previous = trail;
            prev_has_under = trail_has;
        }
        if prev_has_under {
            rows[lines.len()].gap_before = (-previous).max(0.0);
        }
        (rows, previous.max(0.0))
    }

    /// 将 `<ruby>` 内部子节点成对收集为 `RubyColumn`（基文 + 可选 `<rt>`，跳过 `<rp>`）。
    /// 为不产生任何行内项的元素及其流内后代元素记下 [`CollapsedMark::EmptyInline`]
    /// （先后代后自身，与 `collect_inline_items` 递归时的顺序一致）。
    fn log_empty_inline_tree(&mut self, elem: NodeId, after_item: Option<usize>) {
        let children = self.dom.node(elem).children.clone();
        for child in children {
            if self.dom.tag_name(child).is_some()
                && !self.is_out_of_flow(child)
                && self.style(child).display != Display::None
            {
                self.log_empty_inline_tree(child, after_item);
            }
        }
        if let Some(log) = self.collapse_log.as_mut() {
            log.push(CollapsedMark::EmptyInline { elem, after_item });
        }
    }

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
            if self.is_out_of_flow(child) {
                continue;
            }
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
                        // 直接位于 `<ruby>` 下的流内块同 `<rb>` 里的块，按原子行内盒处理。
                        self.ruby_base_depth += 1;
                        if !vertical && self.is_block_box(child) {
                            self.collect_inline_children(
                                ruby_id,
                                std::slice::from_ref(&child),
                                vertical,
                                &mut cur_base,
                                &mut base_buf,
                                &mut base_prev_ws,
                            );
                        } else {
                            self.collect_inline_items(
                                child,
                                vertical,
                                &mut cur_base,
                                &mut base_buf,
                                &mut base_prev_ws,
                            );
                        }
                        self.ruby_base_depth -= 1;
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
                    let mut mapped =
                        transform_text_node(&slices, ruby_style.text_transform, lang.as_deref());
                    for (cluster_idx, slice) in slices.iter().enumerate() {
                        let is_ws = slice
                            .text
                            .chars()
                            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
                        if is_ws && (cur_base.is_empty() || base_prev_ws) {
                            continue;
                        }
                        base_prev_ws = is_ws;
                        let transformed = if is_ws {
                            " ".to_owned()
                        } else {
                            std::mem::take(&mut mapped[cluster_idx])
                        };
                        let bs = base_buf.len();
                        base_buf.push_str(&transformed);
                        let be = base_buf.len();
                        cur_base.push(InlineItem {
                            edges: Vec::new(),
                            owner_elem: ruby_id,
                            shaped_text: transformed,
                            buf_start: bs,
                            buf_end: be,
                            payload: InlinePayload::Text {
                                text_node_id: child,
                                cluster_idx,
                                is_space: is_ws,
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
                edges: Vec::new(),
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
                    ends_line: false,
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
        *prev_was_space = false;
        if children.is_empty() {
            let buf_start = buf.len();
            buf.push('\u{FFFC}');
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: tcy_id,
                shaped_text: String::new(),
                buf_start,
                buf_end: buf.len(),
                payload: InlinePayload::TextCombine {
                    elem_id: tcy_id,
                    root: tcy_id,
                    children,
                },
            });
            return;
        }
        // Blink 给每段相邻的 `LayoutText`（同一父元素下）各包一个 `LayoutTextCombine`：
        // 被内层行内元素隔开的文字各自组合成一个 1em 的组合盒。
        let mut start = 0;
        while start < children.len() {
            let owner = children[start].owner_elem;
            let mut end = start + 1;
            while end < children.len() && children[end].owner_elem == owner {
                end += 1;
            }
            let run: Vec<InlineItem> = children[start..end].to_vec();
            let shaped_text: String = run.iter().map(|c| c.shaped_text.as_str()).collect();
            let buf_start = buf.len();
            buf.push('\u{FFFC}');
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: owner,
                shaped_text,
                buf_start,
                buf_end: buf.len(),
                payload: InlinePayload::TextCombine {
                    elem_id: owner,
                    root: tcy_id,
                    children: run,
                },
            });
            start = end;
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
            // 单位为数字的行高先按 LayoutUnit 量化字号，再乘行高倍数并截断。
            // 例如 16.1px × 1.75 对应 16.09375 × 1.75 → 28.15625px。
            LineHeight::Number(n) => {
                let em = snap_layout_unit(style.font_size) as f32;
                floor_layout_unit(f64::from(em * n as f32))
            }
            LineHeight::LengthPx(px) => snap_layout_unit(px),
        }
    }

    /// 整形测量单行（或单列）候选切片的总行进尺寸（水平为宽，竖排为高）。
    fn measure_line_inline_size(
        &self,
        line_items: &[InlineItem],
        vertical: bool,
        para: ParagraphContext<'_>,
    ) -> f64 {
        self.measure_line_inline_size_at(line_items, vertical, para, false)
    }

    /// 同 [`Self::measure_line_inline_size`]，`trim_start` 为真时行首开标点按
    /// `text-spacing-trim` 挤压后测量。
    fn measure_line_inline_size_at(
        &self,
        line_items: &[InlineItem],
        vertical: bool,
        para: ParagraphContext<'_>,
        trim_start: bool,
    ) -> f64 {
        self.measure_line_with_tabs(line_items, vertical, para, trim_start, None)
    }

    /// 横排一行内各制表符的字形前进量（未取整，见 [`Self::tab_distance`]），按 `line_items`
    /// 下标对齐，非制表符为 0。与 [`Self::measure_line_inline_size_at`] 同一趟从左到右累加。
    fn line_tab_distances(
        &self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        trim_start: bool,
    ) -> Vec<f64> {
        let mut tabs = vec![0.0; line_items.len()];
        if !line_items.iter().any(tab_stops::is_preserved_tab) {
            return tabs;
        }
        self.measure_line_with_tabs(line_items, false, para, trim_start, Some(&mut tabs));
        tabs
    }

    /// 测量的实现。制表符的位置对齐 Blink 断行器的 `position_`：从左到右累加此前各项的
    /// 行内尺寸（含盒边），起点为 `para.tab_origin`；每个制表符只求一次，整行线性。
    /// `tabs` 给出时记下各制表符未取整的前进量。
    fn measure_line_with_tabs(
        &self,
        line_items: &[InlineItem],
        vertical: bool,
        para: ParagraphContext<'_>,
        trim_start: bool,
        mut tabs: Option<&mut [f64]>,
    ) -> f64 {
        if line_items.is_empty() {
            return 0.0;
        }
        let edges_of = |item: &InlineItem| -> f64 { item.edges.iter().map(|e| e.advance).sum() };
        let edge_total: f64 = line_items.iter().map(edges_of).sum();
        // `total` 只累加内容尺寸；`edge_prefix` 为 `line_items[..edge_upto]` 的盒边之和。
        let mut total = 0.0;
        let (mut edge_prefix, mut edge_upto) = (0.0, 0_usize);
        // 各项之后的下一个制表符下标（横排且行内有制表符时才需要）。
        let next_tab: Vec<Option<usize>> =
            if vertical || !line_items.iter().any(tab_stops::is_preserved_tab) {
                Vec::new()
            } else {
                let mut next = vec![None; line_items.len()];
                let mut upcoming = None;
                for k in (0..line_items.len()).rev() {
                    next[k] = upcoming;
                    if tab_stops::is_preserved_tab(&line_items[k]) {
                        upcoming = Some(k);
                    }
                }
                next
            };
        // 制表符位置不计其前 ruby 探入该制表符（及其后）的末端探出：Blink 断行器量到制表符
        // 时，前面 ruby 的末端探出尚未提交。记下「只看到下一个制表符之前」与「看到整行」
        // 两种量法之差，加到下一个制表符的位置上；整行尺寸仍按后者累加。
        let mut tab_overhang = 0.0;
        let mut i: usize = 0;
        while i < line_items.len() {
            if !vertical && tab_stops::is_preserved_tab(&line_items[i]) {
                while edge_upto < i {
                    edge_prefix += edges_of(&line_items[edge_upto]);
                    edge_upto += 1;
                }
                let position = para.tab_origin
                    + edge_prefix
                    + total
                    + std::mem::take(&mut tab_overhang)
                    + line_items[i].edge_width(3);
                let distance = self.tab_distance(&line_items[i], position);
                if let Some(tabs) = tabs.as_deref_mut() {
                    tabs[i] = distance;
                }
                total += ceil_layout_unit(distance);
                i += 1;
                continue;
            }
            match &line_items[i].payload {
                InlinePayload::Text { .. } => {
                    let start = i;
                    while i < line_items.len()
                        && line_items[i].is_plain_text()
                        && (vertical || !tab_stops::is_preserved_tab(&line_items[i]))
                    {
                        i += 1;
                    }
                    let indices: Vec<usize> = (start..i).collect();
                    let subruns =
                        self.split_indexed_style_font_runs(line_items, &indices, vertical);
                    // Blink 断行器给每个文本项结果记 `ShapeResultView::SnappedWidth()`
                    // （LayoutUnit 上取整），再与可用宽度 + 1 LayoutUnit 比较。
                    // 跨元素合并整形的子段也要按所属元素分段取整，不能在跨越盒边时合并余数；
                    // 行末的最后一段同样取整。
                    let mut width = 0.0;
                    let mut owner = None;
                    for sub in subruns {
                        // 与最终字形排布一致：相邻标点的压缩取决于该字体/样式子段
                        // 的直接邻字，不能把整段首尾的上下文套到每一个子段。
                        let first = sub.item_indices[0];
                        let end = sub.item_indices.last().expect("子段非空") + 1;
                        let (before, after) = line_shape_context(line_items, first, end, para);
                        let mut shaped = self.measure_subrun(
                            &sub,
                            vertical,
                            prev_line_char(line_items, first),
                            next_line_char(line_items, end),
                            &line_items[sub.item_indices[0]],
                            (before.as_str(), after.as_str()),
                            trim_start && first == 0,
                        );
                        let sub_style = self.style(sub.owner_elem);
                        self.apply_text_autospace(
                            &mut shaped,
                            &sub,
                            line_items,
                            end,
                            vertical && sub.upright,
                            !vertical && sub_style.direction == Direction::Rtl,
                        );
                        if vertical {
                            owner = Some(sub.owner_elem);
                            width += shaped.total_advance;
                            continue;
                        }
                        for g in &shaped.glyphs {
                            let local = sub
                                .local_ranges
                                .partition_point(|&(_, end)| end <= g.cluster_byte);
                            let item_owner = sub
                                .item_indices
                                .get(local)
                                .map_or(sub.owner_elem, |&k| line_items[k].owner_elem);
                            if owner.is_some_and(|id| id != item_owner) {
                                total += ceil_layout_unit(width);
                                width = 0.0;
                            }
                            owner = Some(item_owner);
                            width += g.x_advance;
                        }
                    }
                    total += if vertical {
                        width
                    } else {
                        ceil_layout_unit(width)
                    };
                }
                InlinePayload::RubyColumn { .. } => {
                    let m = self.measure_ruby_column(line_items, i, vertical, para.after);
                    if let Some(&Some(tab)) = next_tab.get(i) {
                        let before_tab =
                            self.measure_ruby_column(&line_items[..tab], i, vertical, &[]);
                        tab_overhang += before_tab.advance - m.advance;
                    }
                    total += m.advance;
                    i += 1;
                }
                InlinePayload::TextCombine { elem_id, .. } => {
                    total += self.style(*elem_id).font_size;
                    i += 1;
                }
                InlinePayload::ForcedBreak { .. } => i += 1,
                InlinePayload::Atomic { elem_id } => {
                    total += self.atomic_boxes.get(elem_id).map_or(0.0, |a| {
                        if vertical {
                            a.margin_height
                        } else {
                            a.margin_width
                        }
                    });
                    i += 1;
                }
                InlinePayload::ListMarker { width } => {
                    total += *width;
                    i += 1;
                }
            }
        }
        edge_total + total
    }

    /// 切分双向段后从原始文本节点回溯首个有明确 Script 的字符，跨越软换行。
    fn script_context(&self, first: &InlineItem) -> Option<char> {
        use icu_properties::{maps, Script};
        let script = maps::script();
        let strong = |ch: char| {
            !matches!(
                script.get(ch),
                Script::Common | Script::Inherited | Script::Unknown
            )
        };
        if first.shaped_text.chars().next().is_some_and(strong) {
            return None;
        }
        let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } = first.payload
        else {
            return None;
        };
        let tc = self.text_clusters.get(&text_node_id)?;
        let offset = tc.slices.get(cluster_idx)?.byte_start;
        let NodeKind::Text(raw) = &self.dom.node(text_node_id).kind else {
            return None;
        };
        raw[..offset].chars().rev().find(|&ch| strong(ch))
    }

    /// CSS Text 的行末标点压缩。使用当前字体实际提供的 halt 调整量，
    /// 不用固定的半个 em 猜测，也不在普通全宽标点放得下时触发。
    /// 竖排时直立的收尾标点改用 `vhal`（Blink `HanKerning` 按缓冲区方向选特性）。
    fn end_trim(
        &self,
        items: &[InlineItem],
        para: ParagraphContext<'_>,
        measured: Option<f64>,
        available: f64,
        vertical: bool,
    ) -> bool {
        let Some(last) = items.last() else {
            return false;
        };
        let style = self.style(last.owner_elem);
        if !last.is_plain_text()
            || !should_trim_end(style.text_spacing_trim)
            || style.direction == Direction::Rtl
        {
            return false;
        }
        let Some(ch) = last.shaped_text.chars().next() else {
            return false;
        };
        if ch.is_ascii()
            || measured.is_some_and(|width| {
                width <= available + 1. / 64. || width > available + style.font_size
            })
        {
            return false;
        }
        let Some(font) = pick_font_for_cluster(self.fonts, &style.font_family, &last.shaped_text)
        else {
            return false;
        };
        let lang = self.dom.effective_lang(last.owner_elem);
        let axis_vertical = vertical && is_vertical_upright(ch);
        let opts = ShapeOptions {
            font_size: style.font_size,
            font_weight: style.font_weight,
            lang: lang.as_deref(),
            rtl: false,
            vertical: axis_vertical,
            letter_spacing: style.letter_spacing,
            word_spacing: style.word_spacing,
            han_kerning: false,
            prev_char: None,
            next_char: None,
            extra_features: &[],
            font: crate::font_features::FontContext::new(style, self.fonts),
        };
        if !crate::text::allows_end_trim(ch, font, opts) {
            return false;
        }
        let width =
            measured.unwrap_or_else(|| self.measure_line_inline_size(items, vertical, para));
        if width <= available + 1. / 64. || width > available + style.font_size {
            return false;
        }
        let features = [rustybuzz::Feature::new(
            rustybuzz::ttf_parser::Tag::from_bytes(if axis_vertical { b"vhal" } else { b"halt" }),
            1,
            ..,
        )];
        let full = shape_run(&last.shaped_text, font, opts).total_advance;
        let compressed = shape_run(
            &last.shaped_text,
            font,
            ShapeOptions {
                extra_features: &features,
                ..opts
            },
        )
        .total_advance;
        width - full + compressed <= available + 1. / 64.
    }

    #[allow(clippy::too_many_arguments)]
    fn measure_subrun(
        &self,
        sub: &StyledFontSubrun,
        vertical: bool,
        prev_char: Option<char>,
        next_char: Option<char>,
        first: &InlineItem,
        context: (&str, &str),
        trim_line_start: bool,
    ) -> crate::text::ShapedRun {
        let style = self.style(sub.owner_elem);
        let start_feature = trim_line_start
            .then(|| {
                cjk_spacing_layout::line_start_trim_feature(&sub.text, vertical && sub.upright)
            })
            .flatten();
        let Some(font) = self.fonts.get(&sub.font_family) else {
            return crate::text::ShapedRun {
                font_family: sub.font_family.clone(),
                total_advance: 0.0,
                glyphs: Vec::new(),
            };
        };
        let lang = self.dom.effective_lang(sub.owner_elem);
        let shape_vert = vertical && sub.upright;
        let script = if vertical {
            None
        } else {
            self.script_context(first)
        };
        let shape = |text: &str,
                     rtl: bool,
                     prev_char: Option<char>,
                     next_char: Option<char>,
                     before: &str,
                     after: &str,
                     features: &[rustybuzz::Feature]| {
            crate::text::shape_context_run_within(
                text,
                font,
                ShapeOptions {
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    rtl,
                    vertical: shape_vert,
                    lang: lang.as_deref(),
                    letter_spacing: style.letter_spacing,
                    word_spacing: style.word_spacing,
                    han_kerning: (!vertical || sub.upright)
                        && should_trim_adjacent(style.text_spacing_trim),
                    prev_char,
                    next_char,
                    extra_features: features,
                    font: crate::font_features::FontContext::new(style, self.fonts),
                },
                script,
                before,
                after,
            )
        };
        let base_rtl = style.direction == Direction::Rtl;
        // 直立文字恒自上而下整形，与双向层级无关；侧转文字与横排一样按层级方向整形
        // （竖排列排布时按视觉段整形，见 `place_vertical_text_slice`）。
        if shape_vert {
            return shape(
                &sub.text,
                false,
                prev_char,
                next_char,
                context.0,
                context.1,
                start_feature.as_slice(),
            );
        }
        // 横排按 UAX #9 解析出的方向逐段整形（Blink `InlineItemsBuilder` 在双向层级边界切分
        // 文本项，每项按自身层级的方向整形，断行器累加各项宽度），与排布时的视觉段一致；
        // 不能把 rtl 段落里的 LTR 文字整段按 RTL 整形。
        let mut runs = crate::text::bidi_visual_runs(&sub.text, style.direction);
        if runs.len() <= 1 {
            let rtl = runs.first().map_or(base_rtl, |r| r.rtl);
            return shape(
                &sub.text,
                rtl,
                prev_char,
                next_char,
                context.0,
                context.1,
                start_feature.as_slice(),
            );
        }
        runs.sort_by_key(|r| r.byte_start);
        let mut out = crate::text::ShapedRun {
            font_family: font.family.clone(),
            total_advance: 0.0,
            glyphs: Vec::new(),
        };
        for run in runs {
            let (a, b) = (run.byte_start, run.byte_end);
            let text = &sub.text[a..b];
            let prev = if a == 0 {
                prev_char
            } else {
                sub.text[..a].chars().next_back()
            };
            let next = if b == sub.text.len() {
                next_char
            } else {
                sub.text[b..].chars().next()
            };
            let before = if a == 0 { context.0 } else { &sub.text[..a] };
            let after = if b == sub.text.len() {
                context.1
            } else {
                &sub.text[b..]
            };
            let features: &[rustybuzz::Feature] = if a == 0 {
                start_feature.as_slice()
            } else {
                &[]
            };
            let mut part = shape(text, run.rtl, prev, next, before, after, features);
            for g in &mut part.glyphs {
                g.cluster_byte += a;
            }
            out.total_advance += part.total_advance;
            out.glyphs.extend(part.glyphs);
        }
        out
    }

    /// 基文、注音与同行普通文本复用整形结果，布局与绘制使用同一批字形。
    fn shape_ruby_run(&self, items: &[InlineItem], vertical: bool) -> RubyRun {
        let mut out = RubyRun {
            advances: vec![0.0; items.len()],
            ..Default::default()
        };
        if items.is_empty() {
            return out;
        }
        // 原子盒不整形，按外边距盒宽度前进。
        let mut indices: Vec<usize> = Vec::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            if let InlinePayload::Atomic { elem_id } = it.payload {
                out.advances[i] = self
                    .atomic_boxes
                    .get(&elem_id)
                    .map_or(0.0, |a| a.margin_width);
            } else {
                indices.push(i);
            }
        }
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
                        && should_trim_adjacent(style.text_spacing_trim),
                    prev_char: None,
                    next_char: None,
                    extra_features: &[],
                    font: crate::font_features::FontContext::new(style, self.fonts),
                },
            );
            let advs = distribute_glyph_advances(
                &shaped.glyphs,
                &sub.local_ranges,
                &sub.text_owners(items),
                false,
                shape_vert,
            );
            for (&li, adv) in sub.item_indices.iter().zip(advs) {
                out.advances[li] = adv;
            }
            out.shaped.push((sub, shaped));
        }
        out
    }

    /// 测量 `line_items[idx]` 对应的 `RubyColumn` 的基文/注音宽度、space-around 分配与探出量。
    ///
    /// `following` 是本行之后的段落内容（含行尾被裁掉的空格）。Blink 处理 ruby 柱之后的
    /// 第一个文本项时就提交末端探出（`CommitPendingEndOverhang`），即使该文本随后折到下一行，
    /// 所以位于行末的 ruby 柱仍按其后的文本计算末端探出。
    fn measure_ruby_column(
        &self,
        line_items: &[InlineItem],
        idx: usize,
        vertical: bool,
        following: &[InlineItem],
    ) -> MeasuredRuby {
        self.measure_ruby_column_with(line_items, idx, vertical, following, true)
    }

    /// 同 [`Self::measure_ruby_column`]；`with_start` 为假时不求首端探出（见 `ruby_overhang`）。
    fn measure_ruby_column_with(
        &self,
        line_items: &[InlineItem],
        idx: usize,
        vertical: bool,
        following: &[InlineItem],
        with_start: bool,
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

        // 基文末尾可折叠的空格在行内保留，只有该列实际位于行尾时才折叠。
        let base_items = if line_items[idx + 1..].iter().all(|it| it.is_forced_break()) {
            &base_items[..trim_trailing_spaces(base_items, 0, base_items.len())]
        } else {
            base_items.as_slice()
        };
        let rt_items = visible_ruby_text(rt_items);
        let mut base = self.shape_ruby_run(base_items, vertical);
        let mut rt = self.shape_ruby_run(rt_items, vertical);
        let base_nat = base.advances.iter().sum::<f64>();
        let rt_nat = rt.advances.iter().sum::<f64>();
        // 显式块尺寸也参与列宽。嵌套块内部按自己的 text-align 排列文字。
        let block_width = |id: NodeId| -> Option<f64> {
            if self.dom.tag_name(id).is_none() || !self.is_block_level(id) {
                return None;
            }
            let style = self.style(id);
            self.resolve_length_raw(if vertical { style.height } else { style.width }, None)
        };
        let base_extent = self
            .dom
            .node(*ruby_elem)
            .children
            .iter()
            .copied()
            .filter(|&id| self.dom.tag_name(id) == Some("rb"))
            .flat_map(|id| self.dom.node(id).children.iter().copied())
            .filter_map(block_width)
            .fold(0.0, f64::max);
        let rt_extent = rt_elem.map_or(0.0, |id| {
            self.dom
                .node(id)
                .children
                .iter()
                .copied()
                .filter_map(block_width)
                .fold(0.0, f64::max)
        });
        let col_size = ceil_layout_unit(base_nat.max(rt_nat).max(rt_extent).max(base_extent));
        let align = self.style(*ruby_elem).ruby_align;
        let block_align = |items: &[InlineItem], default| {
            let Some(first) = items
                .first()
                .filter(|it| block_width(it.owner_elem).is_some())
            else {
                return default;
            };
            let style = self.style(first.owner_elem);
            use crate::style::RubyAlign;
            match style.text_align_last.unwrap_or(style.text_align) {
                TextAlign::Center => RubyAlign::Center,
                TextAlign::Justify => RubyAlign::SpaceBetween,
                _ => RubyAlign::Start,
            }
        };
        base.justify(base_items, col_size, block_align(base_items, align), None);
        // Blink `ApplyJustificationInternal`：注音首尾合计内缩不超过两个注音字号。
        let rt_inset_cap = rt_elem.map(|id| floor_layout_unit(2.0 * self.style(id).font_size));
        rt.justify(
            rt_items,
            col_size,
            block_align(
                rt_items,
                rt_elem.map_or(align, |id| self.style(id).ruby_align),
            ),
            rt_inset_cap,
        );

        let base_fs = self.style(*ruby_elem).font_size;
        let rt_fs = rt_elem.map_or(base_fs * 0.5, |id| self.style(id).font_size);

        // Blink `GetOverhang` / `CanApplyStartOverhang` / `CommitPendingEndOverhang`，见 `ruby_overhang`。
        let (start_overhang, end_overhang) = if rt_nat > base_nat {
            self.ruby_column_overhang(&ruby_overhang::RubyOverhangQuery {
                line_items,
                idx,
                vertical,
                following,
                ruby_elem: *ruby_elem,
                is_first_in_ruby: *is_first_in_ruby,
                is_last_in_ruby: *is_last_in_ruby,
                base_items,
                rt_items,
                space: col_size - ceil_layout_unit(base_nat),
                align,
                rt_font_size: rt_fs,
                with_start,
            })
        } else {
            (0.0, 0.0)
        };

        let base_width = if base_items.is_empty()
            || rt_extent > 0.0
            || base_extent > 0.0
            || align == crate::style::RubyAlign::Start
        {
            col_size
        } else {
            ceil_layout_unit(base.advances.iter().sum()).min(col_size)
        };
        MeasuredRuby {
            col_size: if rt_items.is_empty() || rt_extent > 0.0 {
                col_size
            } else {
                ceil_layout_unit(rt.advances.iter().sum()).min(col_size)
            },
            start_overhang,
            end_overhang,
            advance: (base_width - start_overhang - end_overhang).max(0.0),
            base,
            rt,
        }
    }

    /// 按 Blink `InlineItemsBuilder::EnterBlock` / `EnterInline` 把块容器与行内祖先的
    /// `direction` / `unicode-bidi` 注入为双向控制符后运行 UAX #9。没有任何上下文时与直接对
    /// 行文本运行等价，走原来的快速路径。
    fn line_bidi_runs(
        &self,
        line_items: &[InlineItem],
        item_byte_ranges: &[(usize, usize)],
        line_str: &str,
        container_id: NodeId,
        container_style: &ComputedStyle,
    ) -> Vec<crate::text::VisualBidiRun> {
        use crate::writing_modes::{block_contexts, inline_contexts, BidiContext};
        let block = block_contexts(container_id, container_style);
        let mut any = !block.is_empty();
        let mut chains: Vec<Vec<BidiContext>> = Vec::with_capacity(line_items.len());
        for it in line_items {
            let mut ancestors: Vec<NodeId> = Vec::new();
            let mut cur = Some(it.owner_elem);
            while let Some(id) = cur {
                if id == container_id {
                    break;
                }
                // 只有行内盒（Blink `LayoutInline`）注入控制符；原子盒与块盒不参与。
                if self
                    .styles
                    .get(&id)
                    .is_some_and(|s| s.display == Display::Inline)
                {
                    ancestors.push(id);
                }
                cur = self.dom.node(id).parent;
            }
            let mut chain = block.clone();
            for &id in ancestors.iter().rev() {
                inline_contexts(id, &self.styles[&id], &mut chain);
            }
            any |= chain.len() > block.len();
            chains.push(chain);
        }
        if !any {
            return bidi_visual_runs(line_str, container_style.direction);
        }
        let pieces: Vec<((usize, usize), &[BidiContext])> = item_byte_ranges
            .iter()
            .copied()
            .zip(chains.iter().map(Vec::as_slice))
            .collect();
        crate::writing_modes::bidi_runs_with_contexts(line_str, &pieces, container_style.direction)
    }

    /// 一行（竖排为一列）按 UAX #9 重排后的视觉顺序（Blink `LogicalLineBuilder::BidiReorder`）：
    /// 视觉段从行左到行右排列，各段内的行内项保持逻辑顺序，`rtl` 段由调用方倒序摆放。
    /// 横排的行左是左边；竖排的行左是排版时的上边（Blink 行内排版恒以 LTR 的书写方向换算物理
    /// 坐标，`sideways-lr` 先自上而下排再镜像）。
    fn line_visual_runs(
        &self,
        line_items: &[InlineItem],
        container_id: NodeId,
        container_style: &ComputedStyle,
    ) -> LineVisualOrder {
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
        let mut bidi_runs = self.line_bidi_runs(
            line_items,
            &item_byte_ranges,
            &line_str,
            container_id,
            container_style,
        );
        let has_rtl = bidi_runs.iter().any(|run| run.rtl);
        if bidi_runs.is_empty() {
            bidi_runs.push(crate::text::VisualBidiRun {
                byte_start: 0,
                byte_end: 0,
                rtl: container_style.direction == Direction::Rtl,
            });
        }
        let line_str_len = line_str.len();
        // UAX #9 L1：行尾的 `<br>`（Blink 文本内容里的换行符，段落分隔符）重置为段落嵌入层级，
        // 自成一段落在基础方向的视觉行尾；不能并入行尾那个逻辑段（例如 RTL 段落末尾的拉丁文）。
        let trailing_break = (line_str_len > 0)
            .then(|| line_items.len().checked_sub(1))
            .flatten()
            .filter(|&last| {
                line_items[last].is_forced_break() && item_byte_ranges[last].0 == line_str_len
            });
        let break_run = trailing_break.map(|_| {
            let rtl = container_style.direction == Direction::Rtl;
            let run = crate::text::VisualBidiRun {
                byte_start: line_str_len,
                byte_end: line_str_len,
                rtl,
            };
            if rtl {
                bidi_runs.insert(0, run);
                0
            } else {
                bidi_runs.push(run);
                bidi_runs.len() - 1
            }
        });

        let mut runs: Vec<LineVisualRun> = Vec::with_capacity(bidi_runs.len());
        for (run_idx, bidi_run) in bidi_runs.into_iter().enumerate() {
            let mut items: Vec<usize> = Vec::new();
            for (idx, &(bs, be)) in item_byte_ranges.iter().enumerate() {
                let in_range = if trailing_break == Some(idx) {
                    Some(run_idx) == break_run
                } else if Some(run_idx) == break_run {
                    false
                } else if bs < be {
                    // 项按首字节归段：跨段的项（例如层级不同的字符合成的 ruby 柱）不会被丢掉。
                    bs >= bidi_run.byte_start && bs < bidi_run.byte_end
                } else {
                    // 零长度项（`<br>` 等）归入其逻辑位置所在的段；位于行尾时归入以行尾结束的段。
                    bs >= bidi_run.byte_start
                        && (bs < bidi_run.byte_end
                            || (bs == line_str_len && bidi_run.byte_end == line_str_len))
                };
                if in_range {
                    items.push(idx);
                }
            }
            if !items.is_empty() {
                runs.push(LineVisualRun {
                    rtl: bidi_run.rtl,
                    items,
                });
            }
        }
        LineVisualOrder { runs, has_rtl }
    }

    /// `unicode-bidi: plaintext` 块容器中一行的基础方向（Blink `LineBreaker::ComputeBaseDirection`）：
    /// 段落以强制断行（`<br>`、保留的换行）分隔，取段首到段尾首个强字符，没有时为 LTR；
    /// 首段按 UAX #9 P2 跳过隔离内容。非 plaintext 容器返回 `None`。
    ///
    /// `paragraph` 记住上一次求得的段 `[start, end]` 与方向：同一段的后续行直接复用，不再
    /// 每行回扫到段首、重拼整段文本（行数 × 段长）。
    fn plaintext_line_direction(
        &self,
        items: &[InlineItem],
        line_start: usize,
        container_style: &ComputedStyle,
        paragraph: &mut Option<(usize, usize, Direction)>,
    ) -> Option<Direction> {
        if container_style.unicode_bidi != crate::writing_modes::UnicodeBidi::Plaintext {
            return None;
        }
        if let Some((start, end, dir)) = *paragraph {
            if (start..=end).contains(&line_start) {
                return Some(dir);
            }
        }
        let is_break = |it: &InlineItem| it.is_forced_break() || it.shaped_text.contains('\n');
        let start = items[..line_start.min(items.len())]
            .iter()
            .rposition(is_break)
            .map_or(0, |i| i + 1);
        let end = items[start..]
            .iter()
            .position(is_break)
            .map_or(items.len(), |i| start + i);
        let text: String = items[start..end]
            .iter()
            .map(|it| it.shaped_text.as_str())
            .collect();
        let dir = crate::writing_modes::first_strong_direction(&text, start == 0)
            .unwrap_or(Direction::Ltr);
        *paragraph = Some((start, end, dir));
        Some(dir)
    }

    /// 排布一行（不含注音列）：UAX #9 视觉重排、逐段整形、对齐与两端对齐、原子盒与 `<br>`、
    /// 行内盒在一行上的水平盒边（外边距、边框、内边距）按物理方向挂到该盒在**视觉顺序**里
    /// 最左（line-left，物理左边 3）或最右（line-right，物理右边 1）的后代项上。
    ///
    /// 行内项构建时盒边按逻辑顺序挂在盒的首项 / 末项上，对应的物理侧按盒的 `direction` 取。
    /// 双向重排后逻辑首末项不一定在视觉两端：`direction: rtl` 的盒里只有一段 LTR 文字时，
    /// 起始边（右）挂在逻辑首项上，而它在视觉上是最左的字，盒边就落到了字之间。Blink
    /// `InlineLayoutStateStack`（inline_box_state.cc）在重排之后按盒的视觉范围放盒边：
    /// `BoxData` 的 line-left 边在盒最左的子项之前，line-right 边在最右的子项之后。
    /// 没有需要移动的盒边时返回 `None`。
    fn edges_at_visual_extremes(
        &self,
        line_items: &[InlineItem],
        order: &LineVisualOrder,
        container: NodeId,
    ) -> Option<Vec<InlineItem>> {
        if line_items.iter().all(|it| it.edges.is_empty()) {
            return None;
        }
        let visual = order.visual_items();
        let mut rank = vec![usize::MAX; line_items.len()];
        for (pos, &(li, _)) in visual.iter().enumerate() {
            if li < rank.len() {
                rank[li] = pos;
            }
        }
        let mut moves: Vec<(usize, usize, usize)> = Vec::new();
        for (from, item) in line_items.iter().enumerate() {
            if rank[from] == usize::MAX {
                continue;
            }
            for (k, edge) in item.edges.iter().enumerate() {
                let inside = visual
                    .iter()
                    .map(|&(li, _)| li)
                    .filter(|&li| self.item_inside(&line_items[li], edge.elem, container));
                let target = match edge.side {
                    3 => inside.min_by_key(|&li| rank[li]),
                    1 => inside.max_by_key(|&li| rank[li]),
                    _ => None,
                };
                if let Some(to) = target.filter(|&to| to != from) {
                    moves.push((from, k, to));
                }
            }
        }
        if moves.is_empty() {
            return None;
        }
        let mut out = line_items.to_vec();
        let mut taken: Vec<Vec<usize>> = vec![Vec::new(); out.len()];
        for &(from, k, to) in &moves {
            let edge = line_items[from].edges[k];
            out[to].edges.push(edge);
            taken[from].push(k);
        }
        for (i, ks) in taken.into_iter().enumerate() {
            if ks.is_empty() {
                continue;
            }
            let kept: Vec<InlineEdge> = line_items[i]
                .edges
                .iter()
                .enumerate()
                .filter(|(k, _)| !ks.contains(k))
                .map(|(_, e)| *e)
                .collect();
            // 本项原有的盒边在前，移来的盒边追加在后。
            let moved_in: Vec<InlineEdge> = out[i].edges[line_items[i].edges.len()..].to_vec();
            out[i].edges = kept.into_iter().chain(moved_in).collect();
        }
        Some(out)
    }

    /// 行尾连字符；每个字素簇的矩形取其所属行内盒主字体的 ascent / descent（Blink 文本片段高度）。
    #[allow(clippy::too_many_arguments)]
    fn place_single_line(
        &mut self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        next_item: Option<&InlineItem>,
        container_id: NodeId,
        container_style: &ComputedStyle,
        origin_x: f64,
        geom: LineGeom,
        max_width: f64,
        is_last_line: bool,
        trim_start: bool,
        hyphen_owner: Option<NodeId>,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
        line_frags: &mut client_rects::LineFragments,
    ) -> (f64, f64) {
        // 1–2. UAX #9 双向视觉重排：按视觉段（从左到右）列出各段的行内项。
        let order = self.line_visual_runs(line_items, container_id, container_style);
        // 行内盒的 line-left / line-right 盒边挂到该盒在视觉顺序里最左 / 最右的项上。
        let relocated = self.edges_at_visual_extremes(line_items, &order, container_id);
        let line_items: &[InlineItem] = relocated.as_deref().unwrap_or(line_items);
        let LineVisualOrder {
            runs: visual_runs,
            has_rtl,
        } = order;

        // 3. 按视觉段 × 样式/字体分段并整形，得到每个可见项的前进宽度与字形。
        enum PieceKind {
            Text {
                owner: NodeId,
                font_family: String,
                font_size: f64,
                font_weight: u16,
                color: [u8; 4],
                glyphs: Vec<(PositionedGlyph, char)>,
                /// 与 `glyphs` 同序：每个字形所属的 `line_items` 下标（两端对齐按项分配间距）。
                glyph_items: Vec<usize>,
                /// 与 `glyphs` 一一对应：合成小型大写字形的绘制字号（`None` 用 `font_size`）。
                glyph_sizes: Vec<Option<f64>>,
                /// 每个字形的 HarfBuzz cluster（`sub.text` 内的字节偏移），供行内截断按簇处理。
                clusters: Vec<usize>,
            },
            Atomic(NodeId, usize),
            /// （`<br>` 元素, 所在盒, 文本簇下标, `line_items` 下标）。
            Break(NodeId, NodeId, Option<usize>, usize),
            ListMarker,
        }
        struct PlacedVisualPiece {
            kind: PieceKind,
            edges: [f64; 2],
            /// 本段内按视觉从左到右排列的 `(line_item_idx, advance_width)`。
            cluster_advances: Vec<(usize, f64)>,
            total_advance: f64,
        }

        let compress_end = self.end_trim(
            line_items,
            para,
            Some(self.measure_line_inline_size_at(line_items, false, para, trim_start)),
            max_width,
            false,
        );
        // 制表符前进量随行内位置变化，整行一趟求齐。
        let tab_distances = self.line_tab_distances(line_items, para, trim_start);
        let mut pieces: Vec<(bool, bool, PlacedVisualPiece)> = Vec::new();
        let mut line_width: f64 = 0.0;

        for bidi_run in visual_runs {
            let run_indices = bidi_run.items;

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
                        let mut feature: Vec<rustybuzz::Feature> = Vec::new();
                        if trim_start && first_li == 0 {
                            feature.extend(cjk_spacing_layout::line_start_trim_feature(
                                &sub.text, false,
                            ));
                        }
                        if compress_end && last_li + 1 == line_items.len() {
                            feature.push(rustybuzz::Feature::new(
                                rustybuzz::ttf_parser::Tag::from_bytes(b"halt"),
                                1,
                                sub.local_ranges.last().expect("非空").0..,
                            ));
                        }
                        let (before, after) =
                            line_shape_context(line_items, first_li, last_li + 1, para);
                        let mut shaped = crate::text::shape_context_run_within(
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
                                han_kerning: should_trim_adjacent(style.text_spacing_trim),
                                prev_char: prev_line_char(line_items, first_li),
                                next_char: next_line_char(line_items, last_li + 1),
                                extra_features: feature.as_slice(),
                                font: crate::font_features::FontContext::new(&style, ctx.fonts),
                            },
                            ctx.script_context(&line_items[first_li]),
                            &before,
                            &after,
                        );
                        ctx.apply_text_autospace(
                            &mut shaped,
                            &sub,
                            line_items,
                            last_li + 1,
                            false,
                            bidi_run.rtl,
                        );
                        let item_advs = distribute_glyph_advances(
                            &shaped.glyphs,
                            &sub.local_ranges,
                            &sub.text_owners(line_items),
                            bidi_run.rtl,
                            false,
                        );
                        // 整形跨越无边距的行内边界，绘制仍按各自的颜色和装饰拆分。
                        // 连字只绘一次，字素几何继续由整段的 cluster 分配。
                        let mut start = 0;
                        let mut glyphs = shaped.glyphs;
                        if bidi_run.rtl {
                            glyphs.reverse();
                        }
                        let mut glyphs = glyphs.into_iter().peekable();
                        while start < sub.item_indices.len() {
                            let owner = line_items[sub.item_indices[start]].owner_elem;
                            let text_owner = line_items[sub.item_indices[start]].paint_owner();
                            let mut end = start + 1;
                            while end < sub.item_indices.len()
                                && line_items[sub.item_indices[end]].paint_owner() == text_owner
                            {
                                end += 1;
                            }
                            let mut cluster_advances: Vec<_> = sub.item_indices[start..end]
                                .iter()
                                .copied()
                                .zip(item_advs[start..end].iter().copied())
                                .collect();
                            let mut painted = Vec::new();
                            let mut glyph_items = Vec::new();
                            let mut glyph_sizes = Vec::new();
                            let mut painted_clusters = Vec::new();
                            let byte_end = sub.local_ranges[end - 1].1;
                            while let Some(g) = glyphs.next_if(|g| g.cluster_byte < byte_end) {
                                glyph_sizes.push(g.synthetic_size);
                                painted_clusters.push(g.cluster_byte);
                                let ch = sub
                                    .text
                                    .get(g.cluster_byte..)
                                    .and_then(|text| text.chars().next())
                                    .unwrap_or_default();
                                let local = sub
                                    .local_ranges
                                    .partition_point(|&(_, end)| end <= g.cluster_byte);
                                glyph_items.push(
                                    sub.item_indices
                                        .get(local)
                                        .copied()
                                        .unwrap_or(sub.item_indices[start]),
                                );
                                painted.push((
                                    PositionedGlyph {
                                        glyph_id: g.glyph_id,
                                        x: g.x_offset,
                                        y: g.y_offset,
                                        x_advance: g.x_advance,
                                        y_advance: g.y_advance,
                                    },
                                    ch,
                                ));
                            }
                            if bidi_run.rtl {
                                cluster_advances.reverse();
                                painted.reverse();
                                glyph_items.reverse();
                                glyph_sizes.reverse();
                                painted_clusters.reverse();
                            }
                            let paint_style = ctx.style(owner);
                            let mut edges = [0.0; 2];
                            for &(j, _) in &cluster_advances {
                                edges[0] += line_items[j].edge_width(3);
                                edges[1] += line_items[j].edge_width(1);
                            }
                            out.push(PlacedVisualPiece {
                                edges,
                                kind: PieceKind::Text {
                                    owner,
                                    font_family: sub.font_family.clone(),
                                    font_size: style.font_size,
                                    font_weight: style.font_weight,
                                    color: paint_style.glyph_color(),
                                    glyphs: painted,
                                    glyph_items,
                                    glyph_sizes,
                                    clusters: painted_clusters,
                                },
                                cluster_advances,
                                total_advance: item_advs[start..end].iter().sum(),
                            });
                            start = end;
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
                            edges: [line_items[li].edge_width(3), line_items[li].edge_width(1)],
                            kind: PieceKind::Atomic(elem_id, li),
                            cluster_advances: Vec::new(),
                            total_advance: w,
                        });
                    }
                    InlinePayload::ForcedBreak { elem_id, cluster } => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        run_pieces.push(PlacedVisualPiece {
                            edges: [line_items[li].edge_width(3), line_items[li].edge_width(1)],
                            kind: PieceKind::Break(elem_id, line_items[li].owner_elem, cluster, li),
                            cluster_advances: Vec::new(),
                            total_advance: 0.0,
                        });
                    }
                    InlinePayload::ListMarker { width } => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        run_pieces.push(PlacedVisualPiece {
                            edges: [line_items[li].edge_width(3), line_items[li].edge_width(1)],
                            kind: PieceKind::ListMarker,
                            cluster_advances: Vec::new(),
                            total_advance: width,
                        });
                    }
                    // 保留的制表符：按制表位前进，不绘制字形（见 `tab_stops`）。
                    _ if tab_stops::is_preserved_tab(&line_items[li]) => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        let owner = line_items[li].owner_elem;
                        let style = self.style(owner);
                        let font_family = self
                            .fonts
                            .primary_font(&style.font_family)
                            .map(|f| f.family.clone())
                            .unwrap_or_default();
                        let (font_size, font_weight, color) =
                            (style.font_size, style.font_weight, style.glyph_color());
                        let w = ceil_layout_unit(tab_distances[li]);
                        run_pieces.push(PlacedVisualPiece {
                            edges: [line_items[li].edge_width(3), line_items[li].edge_width(1)],
                            kind: PieceKind::Text {
                                owner,
                                font_family,
                                font_size,
                                font_weight,
                                color,
                                glyphs: Vec::new(),
                                glyph_items: Vec::new(),
                                glyph_sizes: Vec::new(),
                                clusters: Vec::new(),
                            },
                            cluster_advances: vec![(li, w)],
                            total_advance: w,
                        });
                    }
                    _ => text_group.push(li),
                }
            }
            flush_text(self, &mut text_group, &mut run_pieces);
            if bidi_run.rtl {
                run_pieces.reverse();
            }
            // 同一文本片段内部的字体回退不产生新的布局盒；累加未取整的
            // 前进宽度，到片段末端再转为 LayoutUnit，避免多次回退持续右移。
            let mut run_pieces = run_pieces.into_iter().peekable();
            let mut fragment_width = 0.0;
            let run_start = pieces.len();
            while let Some(mut p) = run_pieces.next() {
                let mut ends_fragment = false;
                if let PieceKind::Text { .. } = &p.kind {
                    fragment_width += p.total_advance;
                    // 同一元素内的两个文本节点也会被折叠为空的 span 分隔。
                    // 保持整形连续，但各自持有独立的行内片段原点。
                    // 制表符是独立的文本项（Blink `kControl`），前后各自取整。
                    let text_node = |part: &PlacedVisualPiece| {
                        part.cluster_advances.first().map(|&(li, _)| {
                            (
                                line_items[li].paint_owner(),
                                tab_stops::is_preserved_tab(&line_items[li]),
                            )
                        })
                    };
                    if run_pieces.peek().and_then(text_node) != text_node(&p) {
                        ends_fragment = true;
                        p.total_advance += ceil_layout_unit(fragment_width) - fragment_width;
                        fragment_width = 0.0;
                    }
                }
                line_width += p.edges[0] + p.total_advance + p.edges[1];
                pieces.push((pieces.len() == run_start, ends_fragment, p));
            }
        }

        let hyphen = hyphen_owner
            .map(|owner| (owner, self.shaped_hyphen(owner)))
            .filter(|(_, runs)| !runs.is_empty());
        if let Some((_, runs)) = &hyphen {
            line_width += ceil_layout_unit(runs.iter().map(|r| r.total_advance).sum::<f64>());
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
        // 扩展机会按 `text-justify` 与 Blink `JustificationContext` 求出（auto 时空白与 CJK
        // 表意文字 / 符号前后都有机会）。Blink 的 ShapeResultSpacing 以 16.16 定点均分额外空间，
        // 最后一处领取余数；余数按视觉片段顺序归最后一处，与原有按片段领取一致。
        let justify_slots = if should_justify {
            self.justification_slots(line_items, hyphen.is_some())
        } else {
            Vec::new()
        };
        let extra = if !justify_slots.is_empty() && max_width > line_width {
            max_width - line_width
        } else {
            0.0
        };
        let justify_space: Vec<(f64, f64)> = {
            let mut visual_rank = vec![0_usize; line_items.len()];
            let mut rank = 0_usize;
            for (_, _, piece) in &pieces {
                if let PieceKind::Atomic(_, li) = piece.kind {
                    visual_rank[li] = rank;
                    rank += 1;
                }
                for &(li, _) in &piece.cluster_advances {
                    visual_rank[li] = rank;
                    rank += 1;
                }
            }
            cjk_spacing_layout::spread_justification(
                &justify_slots,
                extra,
                line_items.len(),
                &|li| visual_rank[li],
            )
        };
        let aligned_width = line_width + extra;
        let start_x = compute_horizontal_start_x(
            origin_x,
            max_width,
            aligned_width,
            effective_align,
            container_style.direction,
        );

        // 5. 写入每个字素簇的矩形、行内元素包围盒及显示列表字形 run。
        let visual_start = self.display_items.len();
        let mut cursor_x = start_x;
        // CSS 居中时剩余行宽以 LayoutUnit 做整数除法。只对齐片段原点，
        // 片段内部字形保持整形精度，避免每个字形再次舍入。
        let paint_dx = if effective_align == TextAlign::Center {
            floor_layout_unit(start_x - origin_x) - (start_x - origin_x)
        } else {
            0.0
        };
        let mut paint_pen: Option<(NodeId, NodeId, f64, f64)> = None;
        let mut previous_face = None;
        let mut previous_item: Option<usize> = None;
        for (starts_run, ends_fragment, piece) in pieces {
            // 视觉槽所在的行内盒链：不在链上的盒在视觉顺序里被隔断（bidi 切段）。
            let slot_owner = match &piece.kind {
                PieceKind::Text { owner, .. } => *owner,
                PieceKind::Atomic(elem_id, _) => {
                    self.dom.node(*elem_id).parent.unwrap_or(container_id)
                }
                PieceKind::Break(_, owner, _, _) => *owner,
                PieceKind::ListMarker => container_id,
            };
            line_frags.enter_slot(&self.inline_chain(slot_owner, container_id), starts_run);
            if starts_run || piece.edges[0] != 0.0 || !matches!(piece.kind, PieceKind::Text { .. })
            {
                paint_pen = None;
            }
            let piece_start_x = cursor_x + piece.edges[0];
            // 制表符是独立的控制项（Blink `kControl`），不绘制字形；其后的文字另起片段原点，
            // 不能沿用制表符之前的笔尖（笔尖只随字形前进，跨过制表符会丢掉它的宽度）。
            let is_tab_piece = piece
                .cluster_advances
                .first()
                .is_some_and(|&(li, _)| tab_stops::is_preserved_tab(&line_items[li]));
            match piece.kind {
                PieceKind::Atomic(elem_id, li) => {
                    let a = self.atomic_boxes.get(&elem_id).copied();
                    // 两端对齐的前置扩展把原子盒向后推，后置扩展留在其后（Blink `spacing_before`）。
                    let (justify_before, justify_after) = justify_space[li];
                    let piece_start_x = piece_start_x + justify_before;
                    if let Some(a) = a {
                        // 原子盒在 (0, 0) 处按外边距盒排过一次，这里整体平移到行内位置。
                        self.shift_subtree_x(elem_id, piece_start_x);
                        let y = if self.style(elem_id).align_top {
                            geom.top
                        } else if self.style(elem_id).align_bottom {
                            geom.bottom - a.margin_height
                        } else {
                            // 随所在行内盒的基线偏移一起移动。
                            let owner = self.dom.node(elem_id).parent.unwrap_or(container_id);
                            geom.baseline
                                - self.inline_shift(owner, container_id, Some(geom))
                                - a.baseline
                        };
                        self.shift_subtree_y(elem_id, y);
                        let owner = self.dom.node(elem_id).parent.unwrap_or(container_id);
                        self.record_line_ancestors(
                            inline_elem_bounds,
                            line_frags,
                            owner,
                            container_id,
                            [piece_start_x, piece_start_x + a.margin_width],
                            geom,
                            &line_items[li].edges,
                        );
                    }
                    cursor_x = piece_start_x + piece.total_advance + justify_after + piece.edges[1];
                    continue;
                }
                PieceKind::Break(br_id, owner, cluster, li) => {
                    let box_baseline =
                        geom.baseline - self.inline_shift(owner, container_id, Some(geom));
                    // quirk 下所在盒没有文字度量时，片段是盒基线上的空矩形（line_height_quirk.rs）。
                    let (ascent, descent) = if self.control_without_text_metrics(
                        line_items,
                        li,
                        container_id,
                        container_style,
                    ) {
                        (0.0, 0.0)
                    } else {
                        let m = self.resolve_font_metrics(self.style(owner));
                        (m.ascent, m.descent)
                    };
                    let rect = Rect {
                        x: snap_layout_unit(piece_start_x),
                        y: snap_layout_unit(box_baseline - ascent),
                        width: 0.0,
                        height: snap_layout_unit(ascent + descent),
                    };
                    if let Some(idx) = cluster {
                        if let Some(tc) = self.text_clusters.get_mut(&br_id) {
                            tc.rects[idx].push(rect);
                        }
                    } else {
                        self.box_rects.insert(br_id, rect);
                    }
                    continue;
                }
                PieceKind::ListMarker => {
                    cursor_x = piece_start_x + piece.total_advance + piece.edges[1];
                    continue;
                }
                PieceKind::Text { .. } => {}
            }
            let PieceKind::Text {
                owner,
                font_family,
                font_size,
                font_weight,
                color,
                glyphs,
                glyph_items,
                glyph_sizes,
                clusters,
            } = piece.kind
            else {
                continue;
            };

            // 文字片段的样式属于元素；绘制项跟随文本节点移动。匿名块平移不能将文本节点当作样式所有者。
            let paint_owner = piece
                .cluster_advances
                .first()
                .map_or(owner, |&(li, _)| line_items[li].paint_owner());
            let baseline_y = snap_layout_unit(
                geom.baseline - self.inline_shift(owner, container_id, Some(geom)),
            );
            let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(glyphs.len());
            // 每个视觉片段从自己的布局原点起笔，前一段未量化的尾数不能带入
            // 下一个双向段。片段内部和同一段的字体回退则保留完整整形精度。
            // 注释和脱流后代可以把一个元素的文字分成多个 DOM 节点。
            // 它们没有占用行内空间，同一视觉段应沿用原点与笔尖，避免重复量化。
            let face = self
                .fonts
                .get(&font_family)
                .map(|font| font.family.as_str());
            let (mut gx, piece_origin) = paint_pen
                .filter(|&(prev, previous_node, _, _)| {
                    // 装饰的起止点也会分割绘制片段。整形仍连续，但下一个片段
                    // 应从自身的布局边缘起笔，避免累积前一装饰段的分数尾差。
                    // 生成内容中的计数器、后继字符串及宿主文字各有独立布局片段。
                    // 整形仍可连续，跨片段渲染则从各自量化后的起点开始。
                    if previous_node != paint_owner
                        && (crate::style::generated::is_generated(self.dom, owner)
                            || crate::style::generated::is_generated(self.dom, prev))
                    {
                        return false;
                    }
                    // 字体回退本身不截断笔尖；但在 DOM 片段边界同时切换
                    // 文字系统时，下一段整形有独立的 LayoutUnit 起点。
                    if previous_node != paint_owner && previous_face != face {
                        if let (Some(left), Some(&(right, _))) =
                            (previous_item, piece.cluster_advances.first())
                        {
                            if crosses_script_boundary(&line_items[left], &line_items[right]) {
                                return false;
                            }
                        }
                    }
                    // 跨元素边界一律从本片段的布局起点重启，与两侧是否同一字体无关。
                    // Blink 的每个 `InlineItem` 各自产生一个文本 `FragmentItem`：断行器以
                    // `ShapeResultView::SnappedWidth()`（LayoutUnit 上取整）累加行内位置，
                    // `TextFragmentPainter` 再从该片段的 LayoutUnit 原点起笔。字体回退只在
                    // 同一 `InlineItem` 内（`HarfBuzzShaper` 按 `FontFallbackList` /
                    // `SegmentedFontData` 的 unicode-range 分段）保留连续笔尖；
                    // `This <span>&amp;</span> That` 的符号与后文各有独立的量化原点，
                    // 而单个文本节点 `This &amp; That` 中的回退段沿用精确笔尖。
                    prev == owner && self.uninterrupted_text(owner, previous_node, paint_owner)
                })
                .map_or(
                    (piece_start_x + paint_dx, piece_start_x + paint_dx),
                    |(_, _, origin, x)| (x, origin),
                );
            previous_item = piece.cluster_advances.last().map(|&(li, _)| li);
            // pre-wrap 保留的行首空格是一段独立的缩进。使正文起笔与下方
            // 字素簇的片段边界一致，不能把空格的分数尾差带入后续文字。
            let mut indent = self.style(owner).white_space == WhiteSpace::PreWrap
                && piece.cluster_advances.first().is_some_and(|&(li, _)| {
                    line_items[li].shaped_text == " "
                        && line_items[..li].iter().all(|it| it.shaped_text == " ")
                });
            // 行内截断以 HarfBuzz 簇为单位：记录每个字形的笔位、前进量与所属簇。
            let mut unit_pens: Vec<(f64, f64, usize)> = Vec::with_capacity(glyphs.len());
            for (k, ((glyph, ch), &cluster)) in glyphs.iter().zip(&clusters).enumerate() {
                let mut g = glyph.clone();
                let space = *ch == ' ';
                if indent && !space {
                    gx = ceil_layout_unit(gx - piece_start_x) + piece_start_x;
                    indent = false;
                }
                // 字形笔尖和 DOM 字素簇使用相同的两端对齐分配，不能等到段尾再补。
                // Blink `ApplySpacingOrExpansion`：扩展加在字素簇边界那个字形上，前置扩展
                // 同时作为该字形的偏移。
                let li = glyph_items[k];
                if glyph_items.get(k + 1) != Some(&li) {
                    let (before, after) = justify_space[li];
                    g.x += before;
                    g.x_advance += before + after;
                }
                // Blink 输出片段内累计前进量时转为 float，再由画布平移到页面。
                // 字形和附标偏移仍保留子像素精度，不能与 CSS 盒边一起取整。
                let pen = piece_origin + f64::from((gx - piece_origin) as f32);
                unit_pens.push((pen, g.x_advance, cluster));
                g.x += pen;
                g.y = baseline_y - g.y;
                gx += g.x_advance;
                abs_glyphs.push(g);
            }

            let mut local_x = piece_start_x;
            // pre-wrap 保留的行首缩进、正文、软断行的行尾空格分别形成文本片段。
            let preserve = self.style(owner).white_space == WhiteSpace::PreWrap;
            let first_ink = preserve
                .then(|| line_items.iter().position(|it| it.shaped_text != " "))
                .flatten();
            let last_ink = preserve
                .then(|| line_items.iter().rposition(|it| it.shaped_text != " "))
                .flatten();

            for (li, adv) in piece.cluster_advances {
                if li > 0 && (first_ink == Some(li) || last_ink == Some(li - 1)) {
                    local_x = ceil_layout_unit(local_x);
                }
                let it = &line_items[li];
                let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    is_soft_hyphen,
                    ..
                } = it.payload
                else {
                    continue;
                };
                let m = self.resolve_font_metrics(self.style(it.owner_elem));
                let text_top_y = snap_layout_unit(baseline_y - m.ascent);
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
                let (justify_before, justify_after) = justify_space[li];
                let width = adv + justify_before + justify_after;
                let x0 = floor_layout_unit(local_x);
                let x1 = ceil_layout_unit(local_x + width);
                let rect = Rect {
                    x: x0,
                    y: text_top_y,
                    width: snap_layout_unit((x1 - x0).max(0.0)),
                    height: text_h,
                };
                if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                    tc.rects[cluster_idx].push(rect);
                    line_frags.record_text(
                        text_node_id,
                        cluster_idx,
                        tc.rects[cluster_idx].len() - 1,
                    );
                }
                let before_mark = self.display_items.len();
                self.paint_emphasis(it, rect, false);
                if self.display_items.len() > before_mark {
                    let offset =
                        self.horizontal_paint_offset(owner, container_id, geom, baseline_y);
                    self.display_items
                        .record_mark(before_mark, baseline_y - offset);
                }
                self.cluster_caret_end
                    .insert((text_node_id, cluster_idx), local_x + width);
                self.record_line_ancestors(
                    inline_elem_bounds,
                    line_frags,
                    it.owner_elem,
                    container_id,
                    [x0, x1],
                    geom,
                    &it.edges,
                );
                local_x += width;
            }
            // 在扩展后的片段末端再取整，不能先把原宽度上取整再加小数间距。
            // 同一片段内的字体回退不单独量化。
            cursor_x = if extra > 0.0 {
                let end = if ends_fragment {
                    ceil_layout_unit(local_x)
                } else {
                    local_x
                };
                end + piece.edges[1]
            } else {
                piece_start_x + piece.total_advance + piece.edges[1]
            };
            previous_face = face;
            paint_pen = (piece.edges[1] == 0.0 && !is_tab_piece).then_some((
                owner,
                paint_owner,
                piece_origin,
                gx,
            ));

            let mut decorations = decoration_paint::Lines::default();
            // 装饰由发起元素决定，后代声明 none 不会取消祖先的线；传播规则见 decoration_scope。
            // 由外到内绘制。分别保留每层的颜色、粗细和装饰盒，不能直接把样式并入最内层。
            // 首行上在容器（及其祖先）各层之后、行内后代之前插入首行盒一层（inline_lines.rs）。
            let boxes = self.decoration_layers(owner, container_id);
            if !boxes.is_empty() {
                // 避让墨迹取目标文字自己的 text-decoration-skip-ink（Blink 用 TargetStyle）。
                // 只过滤参与求交的字形，完整文字绘制与 DOM 几何不变。
                let target = self.style(owner);
                let skip = target.decoration.skip;
                let filtered;
                let ink_glyphs = if glyphs.iter().any(|(_, ch)| skip.excludes(*ch)) {
                    filtered = abs_glyphs
                        .iter()
                        .zip(&glyphs)
                        .filter(|(_, (_, ch))| !skip.excludes(*ch))
                        .map(|(g, _)| g.clone())
                        .collect::<Vec<_>>();
                    filtered.as_slice()
                } else {
                    &abs_glyphs
                };
                let run = decoration_paint::Run {
                    ink: &self.ink,
                    x: piece_start_x,
                    width: cursor_x - piece.edges[1] - piece_start_x,
                    glyphs: ink_glyphs,
                    font: self.fonts.get(&font_family),
                    size: font_size,
                    weight: font_weight,
                };
                // 上划线与删除线相对文字片段的顶边，下划线相对装饰盒的顶边。
                let target_top = baseline_y - self.resolve_font_metrics(target).ascent;
                for &(source, frame_id) in &boxes {
                    let frame = self.style(frame_id);
                    let metrics = self.resolve_font_metrics(frame);
                    let font = decoration_geometry::FontFrame::new(
                        self.fonts.primary_font(&frame.font_family),
                        frame.font_size,
                        frame.font_weight,
                        metrics,
                    );
                    let box_top = snap_layout_unit(
                        geom.baseline - self.inline_shift(frame_id, container_id, Some(geom)),
                    ) - metrics.ascent;
                    let lines = decoration_geometry::compute_lines(
                        &decoration_geometry::LineInput {
                            decoration: source.decoration,
                            placement_style: frame.decoration,
                            font: &font,
                            vertical: false,
                            prefers_over: false,
                            underline_shift: 0.,
                        },
                        source.text_underline,
                        source.text_overline,
                        source.text_line_through,
                    );
                    let paint = source.decoration_paint();
                    for line in &lines {
                        let origin = if line.kind == decoration_geometry::LineKind::Underline {
                            box_top
                        } else {
                            target_top
                        };
                        run.decorate(line, origin, paint, skip, &mut decorations);
                    }
                }
            }
            let paint_start = self.display_items.len();
            decorations
                .below
                .enqueue(&mut self.display_items, paint_owner);
            // 合成小型大写的字形以缩小字号绘制，按字号把同一片段拆成相邻的字形 run。
            let mut unit_start = 0;
            for (run_size, run_glyphs) in
                crate::font_features::group_by_size(abs_glyphs, &glyph_sizes, font_size)
            {
                let unit_end = unit_start + run_glyphs.len();
                self.note_glyph_units(self.display_items.len(), &unit_pens[unit_start..unit_end]);
                unit_start = unit_end;
                self.display_items.push_linear(
                    paint_owner,
                    self.glyph_transform(self.style(owner), &font_family, IDENTITY),
                    DisplayItem::GlyphRun {
                        font_family: font_family.clone(),
                        font_size: run_size,
                        font_weight,
                        color,
                        baseline_y,
                        glyphs: run_glyphs,
                        // 片段颜色取自 owner 的样式；两者一致时附上光栅流水线源色。
                        source: Some(self.style(owner))
                            .filter(|st| st.glyph_color() == color)
                            .and_then(|st| st.glyph_paint().source),
                    },
                );
            }
            decorations
                .above
                .enqueue(&mut self.display_items, paint_owner);
            let offset = self.horizontal_paint_offset(owner, container_id, geom, baseline_y);
            self.display_items.record_horizontal(paint_start, offset);
        }

        // 6. 行尾连字符：Blink 把它作为生成的文本片段放在断点处；
        //    断点前后两个字素簇的 `Range.getClientRects()` 都会包含它。
        if let Some((owner, runs)) = hyphen {
            let total_advance: f64 = runs.iter().map(|r| r.total_advance).sum();
            let w = ceil_layout_unit(total_advance);
            // 取 `'a` 生命周期的样式引用：循环里要多次可变借用 `self.display_items`。
            let styles = self.styles;
            let style = &styles[&owner];
            let m = self.resolve_font_metrics(style);
            let baseline_y = snap_layout_unit(
                geom.baseline - self.inline_shift(owner, container_id, Some(geom)),
            );
            let mut x = cursor_x;
            let paint_start = self.display_items.len();
            // 回退分段时每段一个字形串，笔位接续（Blink 是一个多字体 ShapeResult）。
            for run in runs {
                let glyphs = run
                    .glyphs
                    .into_iter()
                    .map(|g| {
                        let result = PositionedGlyph {
                            glyph_id: g.glyph_id,
                            x: snap_layout_unit(x + g.x_offset),
                            y: snap_layout_unit(baseline_y - g.y_offset),
                            x_advance: g.x_advance,
                            y_advance: g.y_advance,
                        };
                        x += g.x_advance;
                        result
                    })
                    .collect();
                self.display_items.push_linear(
                    line_items.last().map_or(owner, InlineItem::paint_owner),
                    self.glyph_transform(style, &run.font_family, IDENTITY),
                    DisplayItem::GlyphRun {
                        font_family: run.font_family,
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        color: style.glyph_color(),
                        baseline_y,
                        glyphs,
                        source: style.glyph_paint().source,
                    },
                );
            }
            let offset = self.horizontal_paint_offset(owner, container_id, geom, baseline_y);
            self.display_items.record_horizontal(paint_start, offset);
            let rect = Rect {
                x: snap_layout_unit(cursor_x),
                y: snap_layout_unit(geom.baseline - m.ascent),
                width: snap_layout_unit(total_advance),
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
            line_frags.enter_slot(&self.inline_chain(owner, container_id), false);
            self.record_line_ancestors(
                inline_elem_bounds,
                line_frags,
                owner,
                container_id,
                [cursor_x, cursor_x + w],
                geom,
                &[],
            );
            cursor_x += w;
        }
        if has_rtl {
            self.display_items.record_visual_line(visual_start);
        }
        (start_x, cursor_x)
    }

    // 普通行内文字随行框绘制。有自己的盒边、背景或定位的行内片段，以及
    // 直接包裹原子盒或有外边距子盒的片段，会以自身文字盒为绘制原点。
    // 盒内基线相对自身文字顶边的距离是整数字体 ascent。
    fn horizontal_paint_offset(
        &self,
        mut owner: NodeId,
        container: NodeId,
        geom: LineGeom,
        baseline: f64,
    ) -> f64 {
        let offset = baseline - geom.top;
        while owner != container {
            let style = self.style(owner);
            if style.display == Display::Inline
                && (style.position != crate::style::Position::Static
                    || style.background_color[3] != 0
                    || style.margin != [0.; 4]
                    || style.padding != [0.; 4]
                    || style.border_width != [0.; 4]
                    || self.dom.node(owner).children.iter().any(|&child| {
                        self.styles.get(&child).is_some_and(|s| {
                            !s.position.out_of_flow()
                                && (matches!(s.display, Display::InlineBlock | Display::InlineFlex)
                                    || s.display == Display::Inline
                                        && (s.margin != [0.; 4] || s.font_size != style.font_size))
                        })
                    }))
            {
                let origin = geom.baseline - self.inline_shift(owner, container, Some(geom));
                // 背景和边框使行内盒独立绘制。上方边距以内的偏移应在对齐
                // 边框盒顶边后加回；直接取整文字基线会丢失小数内边距。
                return baseline - origin + style.padding[0] + style.border_width[0];
            }
            let Some(parent) = self.dom.node(owner).parent else {
                break;
            };
            owner = parent;
        }
        offset
    }

    /// 行内元素 `getBoundingClientRect`：从 `owner` 到容器（不含）的每个行内盒，
    /// 水平取所含内容的范围，竖直取该盒自身主字体的 ascent / descent。
    fn record_inline_ancestors(
        &self,
        bounds: &mut BTreeMap<NodeId, Rect>,
        owner: NodeId,
        container_id: NodeId,
        [mut x0, mut x1]: [f64; 2],
        geom: LineGeom,
        edges: &[InlineEdge],
    ) {
        let mut cur = Some(owner);
        let mut child_bounds: Option<Rect> = None;
        while let Some(e) = cur {
            if e == container_id {
                break;
            }
            let style = self.style(e);
            let m = self.resolve_font_metrics(style);
            let has_left = edges.iter().any(|edge| edge.elem == e && edge.side == 3);
            let has_right = edges.iter().any(|edge| edge.elem == e && edge.side == 1);
            if has_left {
                x0 -= style.padding[3] + style.border_width[3];
            }
            if has_right {
                x1 += style.padding[1] + style.border_width[1];
            }
            let top = style.padding[0] + style.border_width[0];
            let bottom = style.padding[2] + style.border_width[2];
            let rect = Rect {
                x: snap_layout_unit(x0),
                y: snap_layout_unit(
                    geom.baseline - self.inline_shift(e, container_id, Some(geom)) - m.ascent - top,
                ),
                width: snap_layout_unit((x1 - x0).max(0.0)),
                height: snap_layout_unit(m.ascent + m.descent + top + bottom),
            };
            // 普通行内祖先没有独立装饰时，用子片段补足超出垂直范围的边缘。
            // 兄弟之间带外边距时需要独立行内盒，外盒高度由自己的字体决定。
            let rect = if let Some(child) = child_bounds.filter(|child| {
                child.height > rect.height
                    && style.margin[1] == 0.
                    && style.margin[3] == 0.
                    && style.font_size == self.style(owner).font_size
                    && top == 0.
                    && bottom == 0.
                    && style.background_color[3] == 0
                    && !has_left
                    && !has_right
                    && !self.dom.node(e).children.iter().any(|id| {
                        self.styles.get(id).is_some_and(|child| {
                            child.display == Display::Inline
                                && (child.margin[1] != 0. || child.margin[3] != 0.)
                        })
                    })
            }) {
                union_rect(rect, child)
            } else {
                rect
            };
            child_bounds = Some(rect);
            record_inline_bound(bounds, e, rect);
            if has_left {
                x0 -= style.margin[3];
            }
            if has_right {
                x1 += style.margin[1];
            }
            cur = self.dom.node(e).parent;
        }
    }

    /// 排布包含 `<ruby>` 列的水平行（依次处理普通文本片段与 Ruby 列并支持 overhang）。
    #[allow(clippy::too_many_arguments)]
    fn place_single_line_with_ruby(
        &mut self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        container_style: &ComputedStyle,
        origin_x: f64,
        geom: LineGeom,
        max_width: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, f64) {
        let line_width = self.measure_line_inline_size(line_items, false, para);
        let tab_distances = self.line_tab_distances(line_items, para, false);
        let start_x = compute_horizontal_start_x(
            origin_x,
            max_width,
            line_width,
            container_style.text_align,
            container_style.direction,
        );

        let mut cursor_x = start_x;
        let mut i: usize = 0;
        while i < line_items.len() {
            if tab_stops::is_preserved_tab(&line_items[i]) {
                // 制表符独立成项，按制表位前进，不绘制字形。
                let run = RubyRun {
                    advances: vec![ceil_layout_unit(tab_distances[i])],
                    ..Default::default()
                };
                let end = self.place_ruby_run(
                    &line_items[i..i + 1],
                    &run,
                    cursor_x,
                    geom.baseline,
                    false,
                    inline_elem_bounds,
                );
                cursor_x = ceil_layout_unit(end);
                i += 1;
                continue;
            }
            match &line_items[i].payload {
                InlinePayload::Text { .. } => {
                    let start = i;
                    while i < line_items.len()
                        && line_items[i].is_plain_text()
                        && !tab_stops::is_preserved_tab(&line_items[i])
                    {
                        i += 1;
                    }
                    let slice = &line_items[start..i];
                    let run = self.shape_ruby_run(slice, false);
                    let end = self.place_ruby_run(
                        slice,
                        &run,
                        cursor_x,
                        geom.baseline,
                        false,
                        inline_elem_bounds,
                    );
                    cursor_x = ceil_layout_unit(end);
                }
                InlinePayload::RubyColumn { .. } => {
                    let m = self.measure_ruby_column(line_items, i, false, para.after);
                    let metrics = self.resolve_font_metrics(self.style(line_items[i].owner_elem));
                    self.place_ruby_column_horizontal(
                        &line_items[i],
                        &m,
                        cursor_x,
                        geom,
                        metrics,
                        inline_elem_bounds,
                    );
                    cursor_x = snap_layout_unit(cursor_x + m.advance);
                    i += 1;
                }
                InlinePayload::ListMarker { width } => {
                    cursor_x = snap_layout_unit(cursor_x + *width);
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

    /// `<ruby>` 在本柱内的行内起点与尺寸（`cursor` 为扣除探出前的柱起点）。
    ///
    /// Blink 只在需要时为行内盒生成盒片段；被裁剪（culled）的行内盒的 `getClientRects`
    /// 是其后代片段的并集，注音不在其中，于是取基文片段（含均分内缩、探出后的位置）。
    /// 有盒片段时，起止由首尾 `RubyLinePlaceholder` 的探出边距决定，即扣除首尾探出量。
    fn ruby_inline_span(&self, ruby: NodeId, cursor: f64, m: &MeasuredRuby) -> (f64, f64) {
        if m.base.advances.is_empty() || self.inline_has_box_fragment(ruby) {
            (cursor, m.advance)
        } else {
            (
                cursor - m.start_overhang,
                m.base.advances.iter().sum::<f64>(),
            )
        }
    }

    /// 行内盒（`<ruby>` 与包着它的 `<span>` 等）是否生成自己的盒片段，对齐 Blink
    /// `LayoutInline::ComputeInitialShouldCreateBoxFragment` 与
    /// `InlineItemsBuilder::BoxInfo::ShouldCreateBoxFragmentForChild`：自身有背景、边框、
    /// 内外边距或定位 / 变换时生成；子行内盒（`rt`、`rb`、`ruby` 等）有外边距、`vertical-align`
    /// 不是 `baseline`、或字体高度（主字体 ascent + descent）与父盒不同时，父盒同样生成；
    /// 直接含原子行内盒时也生成。默认样式下 `rt` 是 50% 字号，字体高度不同，所以 ruby 通常
    /// 都有盒片段；`rt { font-size: 100% }` 且字体相同的 ruby 被裁剪。
    fn inline_has_box_fragment(&self, elem: NodeId) -> bool {
        let style = self.style(elem);
        let any = |v: &[f64; 4]| v.iter().any(|x| *x != 0.0);
        if style.background_color[3] != 0
            || any(&style.border_width)
            || any(&style.padding)
            || any(&style.margin)
            || style.position != crate::style::Position::Static
            || !style.transforms.is_empty()
        {
            return true;
        }
        let height = |s: &ComputedStyle| {
            let metrics = self.resolve_font_metrics(s);
            (metrics.ascent, metrics.descent)
        };
        let own = height(style);
        self.dom.node(elem).children.iter().any(|&child| {
            if self.dom.tag_name(child).is_none() || self.is_out_of_flow(child) {
                return false;
            }
            let cs = self.style(child);
            match cs.display {
                Display::None | Display::Contents => false,
                Display::Inline | Display::Ruby | Display::RubyText => {
                    let shifted = cs.baseline_shift != 0.0
                        || cs.align_middle
                        || cs.align_top
                        || cs.align_bottom
                        || cs.align_text_bottom;
                    any(&cs.margin) || shifted || height(cs) != own
                }
                _ => true,
            }
        })
    }

    /// 把 ruby 柱登记到外层行内盒，向上到最近的非行内祖先为止。
    ///
    /// 有盒片段的祖先取自身字体高度、行内跨度同 `rect`（`<ruby>` 的矩形）。被裁剪的祖先按
    /// Blink `LayoutInline::QuadsForSelfInternal` 取其后代片段的并集
    /// （`InlineCursor::CulledInlineTraversal`）：子行内盒有盒片段时取该片段，被裁剪时再下探到
    /// 孙辈，所以被裁剪的 ruby 的注音片段也在其中。只有 `<ruby>` 自己排除子 `<rt>`
    /// （`IsInChildRubyText`），`descendants` 为这一层的后代片段并集。
    fn record_ruby_ancestors(
        &self,
        owner: NodeId,
        rect: Rect,
        descendants: Rect,
        baseline: Option<f64>,
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let mut contribution = descendants;
        let mut node = Some(owner);
        while let Some(id) = node {
            match self.style(id).display {
                Display::Inline => {
                    if self.inline_has_box_fragment(id) {
                        contribution = if let Some(y) = baseline {
                            let metrics = self.resolve_font_metrics(self.style(id));
                            Rect {
                                y: y - metrics.ascent,
                                height: metrics.line_height_normal,
                                ..rect
                            }
                        } else {
                            rect
                        };
                    }
                    record_inline_bound(bounds, id, contribution);
                }
                Display::Contents => {}
                _ => break,
            }
            node = self.dom.node(id).parent;
        }
    }

    /// 横排以字母基线、竖排以中央基线为原点。首字形的内缩不应改变首字素的选择范围。
    #[allow(clippy::too_many_arguments)]
    fn place_ruby_run(
        &mut self,
        items: &[InlineItem],
        run: &RubyRun,
        start: f64,
        baseline: f64,
        vertical: bool,
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let mut pen = start;
        let mut origins = Vec::with_capacity(items.len());
        for (i, it) in items[..run.advances.len()].iter().enumerate() {
            // 相邻行内盒可以联合整形（保留字偶距），但 Blink 每个文本项的布局宽度是
            // `SnappedWidth()`（LayoutUnit 上取整），下一个文本节点从取整后的边缘起排，
            // 绘制也从这个边缘起笔。
            if !vertical && i > 0 && items[i - 1].paint_owner() != it.paint_owner() {
                pen = ceil_layout_unit(pen);
            }
            origins.push(pen + if i == 0 { run.inset } else { 0.0 });
            let a = floor_layout_unit(pen);
            pen += run.advances[i];
            let width = ceil_layout_unit(pen) - a;
            if let InlinePayload::Atomic { elem_id } = it.payload {
                // 基文里的原子盒：首项的对齐内缩在盒前（Blink `ApplyLeftAndRightExpansion`），
                // 外边距盒的基线落在基文基线上；所属行内盒按字体高度覆盖该项的行内跨度。
                if let Some(atom) = self
                    .atomic_boxes
                    .get(&elem_id)
                    .copied()
                    .filter(|_| !vertical)
                {
                    self.shift_subtree_x(elem_id, origins[i]);
                    self.shift_subtree_y(elem_id, baseline - atom.baseline);
                    let metrics = self.resolve_font_metrics(self.style(it.owner_elem));
                    let rect = Rect {
                        x: a,
                        y: baseline - metrics.ascent,
                        width,
                        height: metrics.line_height_normal,
                    };
                    self.record_ruby_ancestors(it.owner_elem, rect, rect, Some(baseline), bounds);
                }
                continue;
            }
            let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = it.payload
            else {
                continue;
            };
            let metrics = self.resolve_font_metrics(self.style(it.owner_elem));
            let height = metrics.line_height_normal;
            let rect = if vertical {
                Rect {
                    x: baseline - height / 2.0,
                    y: a,
                    width: height,
                    height: width,
                }
            } else {
                Rect {
                    x: a,
                    y: baseline - metrics.ascent,
                    width,
                    height,
                }
            };
            if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                tc.rects[cluster_idx].push(rect);
            }
            self.record_ruby_ancestors(
                it.owner_elem,
                rect,
                rect,
                (!vertical).then_some(baseline),
                bounds,
            );
        }

        for (sub, shaped) in &run.shaped {
            if vertical {
                self.paint_vertical_run(items, sub, shaped, baseline, start, Some(&origins));
                continue;
            }
            let mut glyphs = Vec::with_capacity(shaped.glyphs.len());
            let mut previous = None;
            let mut fragment = &items[sub.item_indices[0]];
            let mut origin = start;
            for g in &shaped.glyphs {
                if previous != Some(g.cluster_byte) {
                    let i = sub
                        .local_ranges
                        .partition_point(|&(_, end)| end <= g.cluster_byte);
                    if let Some(&idx) = sub.item_indices.get(i) {
                        if fragment.paint_owner() != items[idx].paint_owner() {
                            self.emit_ruby_glyphs(
                                fragment,
                                &shaped.font_family,
                                baseline,
                                std::mem::take(&mut glyphs),
                            );
                            fragment = &items[idx];
                        }
                        origin = origins[idx];
                    }
                    previous = Some(g.cluster_byte);
                }
                // 字素簇矩形按 LayoutUnit 量化，字形原点仍须保留整形器的分数精度。
                // 在乘设备像素比之前取整会让字形落到错误的子像素相位。
                glyphs.push(PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: origin + g.x_offset,
                    y: baseline - g.y_offset,
                    x_advance: g.x_advance,
                    y_advance: g.y_advance,
                });
                origin += g.inline_advance(false);
            }
            self.emit_ruby_glyphs(fragment, &shaped.font_family, baseline, glyphs);
        }
        pen
    }

    /// 以实际文本节点归属绘制命令，避免共享整形结果时丢失内嵌 span 的颜色和变换。
    fn emit_ruby_glyphs(
        &mut self,
        item: &InlineItem,
        family: &str,
        baseline: f64,
        glyphs: Vec<PositionedGlyph>,
    ) {
        if glyphs.is_empty() {
            return;
        }
        let style = self.style(item.owner_elem);
        let paint_start = self.display_items.len();
        self.display_items.push_linear(
            item.paint_owner(),
            self.glyph_transform(style, family, IDENTITY),
            DisplayItem::GlyphRun {
                font_family: family.to_owned(),
                font_size: style.font_size,
                font_weight: style.font_weight,
                color: style.glyph_color(),
                baseline_y: baseline,
                glyphs,
                source: style.glyph_paint().source,
            },
        );
        self.display_items.record_horizontal(paint_start, 0.);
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
            ..
        } = &item.payload
        else {
            return;
        };

        let text_top_y = snap_layout_unit(geom.baseline - base_metrics.ascent);
        let base_h = snap_layout_unit(base_metrics.line_height_normal);
        let col_start_x = cursor_x - m.start_overhang;

        // 放置基文字素簇。
        self.place_ruby_run(
            base_items,
            &m.base,
            col_start_x,
            text_top_y + base_metrics.ascent,
            false,
            inline_elem_bounds,
        );
        // 记录 `<ruby>` 元素的行内占用框：有盒片段时为扣除 overhang 后的行内前进跨度，
        // 被裁剪时为基文片段的并集（见 `ruby_inline_span`）。
        let (ruby_start, ruby_size) = self.ruby_inline_span(*ruby_elem, cursor_x, m);
        let ruby_x0 = snap_layout_unit(ruby_start);
        let ruby_x1 = snap_layout_unit(ruby_start + ruby_size);
        let ruby_rect = Rect {
            x: ruby_x0,
            y: text_top_y,
            width: snap_layout_unit((ruby_x1 - ruby_x0).max(0.0)),
            height: base_h,
        };
        record_inline_bound(inline_elem_bounds, *ruby_elem, ruby_rect);
        // 基文末尾的空行内容器本身仍产生零宽字体盒，脱流后代在这里取得静态位置。
        if let Some(rt) = rt_elem {
            let siblings = &self.dom.node(*ruby_elem).children;
            if let Some(end) = siblings.iter().position(|id| id == rt) {
                for &child in siblings[..end].iter().rev() {
                    if self.is_out_of_flow(child) {
                        continue;
                    }
                    match &self.dom.node(child).kind {
                        NodeKind::Text(t) if t.trim().is_empty() => continue,
                        NodeKind::Element { .. }
                            if self.style(child).display == Display::Inline
                                && self
                                    .dom
                                    .node(child)
                                    .children
                                    .iter()
                                    .all(|&c| self.is_out_of_flow(c)) =>
                        {
                            let metrics = self.resolve_font_metrics(self.style(child));
                            record_inline_bound(
                                inline_elem_bounds,
                                child,
                                Rect {
                                    x: ruby_x1,
                                    y: text_top_y + base_metrics.ascent - metrics.ascent,
                                    width: 0.,
                                    height: metrics.ascent + metrics.descent,
                                },
                            );
                        }
                        _ => break,
                    }
                }
            }
        }
        // 放置 `<rt>` 盒与其注音字素簇。
        let mut rt_rect = None;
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
            } else if !under {
                // 上置注音的 em 下沿紧贴基文 em 上沿；两者都按实际排字片段的字号合并，
                // 与行间避让（`line_annotations`）使用同一组 em 盒。
                // 同行上置注音共用一条基线（基文 em 盒与注音 em 盒分别取全行并集，见
                // `annotation_overflow`）；没有行级结果时按本柱计算。
                let baseline = geom.over_rt_baseline.unwrap_or_else(|| {
                    let base = self.ruby_run_extent(base_items, *ruby_elem);
                    let rt = self.ruby_run_extent(rt_items, *rt_id);
                    geom.baseline - base.ascent - rt.descent
                });
                if rt_items.is_empty() {
                    (baseline, 0.0)
                } else {
                    (baseline - rt_metrics.ascent, rt_metrics.line_height_normal)
                }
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
            let rt_x0 = snap_layout_unit(col_start_x);
            let rt_x1 = snap_layout_unit(col_start_x + m.col_size);
            // 断行处的注音空格在行尾和下行行首各有一个零宽光标矩形。
            for (boundary, x) in [(rt_items.first(), rt_x0), (rt_items.last(), rt_x1)] {
                if let Some(InlineItem {
                    payload:
                        InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            is_space: true,
                            ..
                        },
                    ..
                }) = boundary
                {
                    if let Some(tc) = self.text_clusters.get_mut(text_node_id) {
                        tc.rects[*cluster_idx].push(Rect {
                            x,
                            y: rt_y,
                            width: 0.0,
                            height: rt_h,
                        });
                    }
                }
            }
            self.place_ruby_run(
                visible_ruby_text(rt_items),
                &m.rt,
                col_start_x,
                rt_y + rt_metrics.ascent,
                false,
                inline_elem_bounds,
            );
            let rect = Rect {
                x: rt_x0,
                y: rt_y,
                width: snap_layout_unit((rt_x1 - rt_x0).max(0.0)),
                height: rt_h,
            };
            record_inline_bound(inline_elem_bounds, *rt_id, rect);
            rt_rect = Some(rect);
        }
        if let Some(parent) = self.dom.node(*ruby_elem).parent {
            self.record_ruby_ancestors(
                parent,
                ruby_rect,
                self.ruby_descendant_rect(*ruby_elem, ruby_rect, rt_rect),
                Some(text_top_y + base_metrics.ascent),
                inline_elem_bounds,
            );
        }
    }

    /// 外层被裁剪的行内盒从 `<ruby>` 这一层得到的片段并集：ruby 有盒片段时只有该片段；
    /// 被裁剪时为基文片段并集（`ruby_rect`）与注音片段。
    fn ruby_descendant_rect(&self, ruby: NodeId, ruby_rect: Rect, rt_rect: Option<Rect>) -> Rect {
        match rt_rect {
            Some(rt) if !self.inline_has_box_fragment(ruby) => union_rect(ruby_rect, rt),
            _ => ruby_rect,
        }
    }

    /// 竖排 central 主基线下原子盒外边距盒在 over 侧（右侧）的伸展：行内表格取自身首行的
    /// central 基线（Blink 行内表格以首个行组的首行基线参与行内对齐，书写模式相同时可用），
    /// 其余原子盒合成外边距盒中线（伸展为宽度一半）。
    fn vertical_atomic_over(&self, elem: NodeId, margin_width: f64, wm: WritingMode) -> f64 {
        let s = self.style(elem);
        if s.table.inline && s.table.role == crate::style::TableRole::Table {
            if let Some(b) = self.vertical_first_baseline(elem, wm) {
                return if wm == WritingMode::VerticalLr {
                    margin_width - (s.margin[3] + b)
                } else {
                    s.margin[1] + b
                };
            }
        }
        margin_width / 2.0
    }

    /// 排布 `vertical-rl` 中的单列（支持直立 CJK、侧转拉丁、纵中横 `tcy` 与竖排 `<ruby>`）。
    #[allow(clippy::too_many_arguments)]
    fn place_single_vertical_column(
        &mut self,
        col_items: &[InlineItem],
        para: ParagraphContext<'_>,
        container_style: &ComputedStyle,
        col_x: f64,
        origin_y: f64,
        font_box_width: f64,
        half_leading: f64,
        trim_start: bool,
        compress_end: bool,
        justify_space: &[(f64, f64)],
        visual: &LineVisualOrder,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let text_x = snap_layout_unit(col_x + half_leading);
        let justify_at = |i: usize| justify_space.get(i).copied().unwrap_or((0.0, 0.0));
        let box_w = snap_layout_unit(font_box_width);
        let mut cursor_y = origin_y;
        let line_height = self.resolve_line_height(container_style);
        let over_is_right = crate::writing_modes::sideways_over_is_right(container_style);
        let alphabetic_baseline = (crate::writing_modes::font_baseline(container_style)
            == crate::writing_modes::FontBaseline::Alphabetic)
            .then(|| {
                let m = self.resolve_font_metrics(container_style);
                crate::writing_modes::alphabetic_baseline_x(
                    col_x,
                    line_height,
                    m.ascent,
                    m.descent,
                    over_is_right,
                )
            });
        let saved_baseline =
            std::mem::replace(&mut self.vertical_alphabetic_baseline, alphabetic_baseline);

        let pass_sides = vertical_pass_sides(container_style);
        // 按 UAX #9 重排后的视觉顺序沿列方向（排版时自上而下，即行左到行右）摆放：
        // 视觉段依次排列，RTL 段内的项倒序（Blink `BidiReorder` 后的 `LogicalLineItems`）。
        let order = visual.visual_items();
        let mut k: usize = 0;
        while k < order.len() {
            let (i, run_idx) = order[k];
            let rtl = visual.runs[run_idx].rtl;
            let single = (!col_items[i].is_plain_text()).then_some(i);
            if let Some(si) = single {
                cursor_y = self.vertical_inline_edges(
                    &col_items[si],
                    [pass_sides[0], 1],
                    cursor_y,
                    (text_x, box_w),
                    inline_elem_bounds,
                );
            }
            match &col_items[i].payload {
                InlinePayload::Text { .. } => {
                    // 同一视觉段内连续的文字项一起整形；RTL 段的整形输入仍按逻辑顺序。
                    let start = k;
                    while k < order.len()
                        && order[k].1 == run_idx
                        && col_items[order[k].0].is_plain_text()
                    {
                        k += 1;
                    }
                    let mut group: Vec<usize> = order[start..k].iter().map(|&(li, _)| li).collect();
                    if rtl {
                        group.reverse();
                    }
                    cursor_y = self.place_vertical_text_slice(
                        col_items,
                        para,
                        container_style,
                        &group,
                        rtl,
                        text_x,
                        box_w,
                        cursor_y,
                        trim_start,
                        compress_end,
                        justify_space,
                        inline_elem_bounds,
                    );
                }
                InlinePayload::TextCombine { .. } => {
                    // 纵中横按 U+3042 参与两端对齐（Blink `kTextCombineItemMarker`）。
                    let (before, after) = justify_at(i);
                    cursor_y += before;
                    let h = self.place_vertical_text_combine(
                        &col_items[i],
                        text_x,
                        box_w,
                        cursor_y,
                        inline_elem_bounds,
                    );
                    cursor_y += h + after;
                    k += 1;
                }
                InlinePayload::RubyColumn { .. } => {
                    let m = self.measure_ruby_column(col_items, i, true, para.after);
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
                    k += 1;
                }
                InlinePayload::ForcedBreak { elem_id, cluster } => {
                    let rect = Rect {
                        x: text_x,
                        y: snap_layout_unit(cursor_y),
                        width: box_w,
                        height: 0.,
                    };
                    if let Some(idx) = cluster {
                        if let Some(tc) = self.text_clusters.get_mut(elem_id) {
                            tc.rects[*idx].push(rect);
                        }
                    } else {
                        self.box_rects.insert(*elem_id, rect);
                    }
                    k += 1;
                }
                InlinePayload::Atomic { elem_id } => {
                    let a = self.atomic_boxes[elem_id];
                    let r = self.box_rects[elem_id];
                    let margin = self.style(*elem_id).margin;
                    // central 主基线：原子盒以合成的中央基线（外边距盒中线）对齐，背景覆盖整个行盒。
                    // 行的 central 基线距 over 侧（右）为 over 半行距 + 整数字体高的 central 升部
                    // （`FontMetrics::IntAscentInternal`：`Height() - Height() / 2`），换算到左侧即
                    // under 半行距 + `Height() / 2`（整数除法）。
                    // alphabetic 主基线：合成基线是外边距盒的 under 边（CSS Inline 3 §4.1），
                    // 侧转文字的 under 侧在 over 的对侧。
                    let desired_x = match alphabetic_baseline {
                        None => {
                            // 原子盒的 over 侧伸展对齐中央基线：一般取外边距盒中线，行内表格取自身首行
                            // 基线（见 `vertical_atomic_over`）。
                            let over = self.vertical_atomic_over(
                                *elem_id,
                                a.margin_width,
                                container_style.writing_mode,
                            );
                            col_x + half_leading + (font_box_width / 2.0).floor() + over
                                - a.margin_width
                                + margin[3]
                        }
                        Some(baseline) if over_is_right => baseline + margin[3],
                        Some(baseline) => baseline - a.margin_width + margin[3],
                    };
                    let (before, after) = justify_at(i);
                    cursor_y += before;
                    self.shift_subtree_x(*elem_id, desired_x - r.x);
                    self.shift_subtree_y(*elem_id, cursor_y + margin[0] - r.y);
                    cursor_y += a.margin_height + after;
                    k += 1;
                }
                InlinePayload::ListMarker { .. } => k += 1,
            }
            if let Some(si) = single {
                cursor_y = self.vertical_inline_edges(
                    &col_items[si],
                    [pass_sides[1], 0],
                    cursor_y,
                    (text_x, box_w),
                    inline_elem_bounds,
                );
            }
        }
        self.vertical_alphabetic_baseline = saved_baseline;
        // 列内容在行内轴（y）上的结束位置，供 text-overflow 判断溢出。
        cursor_y
    }

    /// `sideways-lr`：行内轴自下而上。整个行内格式化上下文按自上而下排完后，把本次产生的
    /// 文字与装饰线、字素矩形和原子盒沿 y 轴镜像（`y' = sum − y`），等价于从底边起排；
    /// 字形的侧转方向随之变为逆时针（见 [`crate::writing_modes::sideways_linear`]）。
    fn mirror_inline_axis(
        &mut self,
        paint_start: usize,
        sum: f64,
        before: &[(NodeId, Vec<usize>)],
        items: &[InlineItem],
    ) {
        self.display_items.mirror_y_from(paint_start, sum);
        for (node, lens) in before {
            if let Some(tc) = self.text_clusters.get_mut(node) {
                for (rects, &keep) in tc.rects.iter_mut().zip(lens.iter()) {
                    for r in rects.iter_mut().skip(keep) {
                        r.y = snap_layout_unit(sum - (r.y + r.height));
                    }
                }
            }
        }
        for it in items {
            if let InlinePayload::Atomic { elem_id } = it.payload {
                let Some(r) = self.box_rects.get(&elem_id).copied() else {
                    continue;
                };
                let [mt, _, mb, _] = self.style(elem_id).margin;
                // 镜像外边距盒所占的槽位，物理外边距保持原侧。
                let new_y = sum - (r.y - mt) - r.height - mb;
                self.shift_subtree_y(elem_id, new_y - r.y);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place_vertical_text_slice(
        &mut self,
        col_items: &[InlineItem],
        para: ParagraphContext<'_>,
        root_style: &ComputedStyle,
        indices: &[usize],
        rtl: bool,
        text_x: f64,
        box_w: f64,
        start_y: f64,
        trim_line_start: bool,
        compress_line_end: bool,
        justify_space: &[(f64, f64)],
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let justify_at = |i: usize| justify_space.get(i).copied().unwrap_or((0.0, 0.0));
        let mut subruns = self.split_indexed_style_font_runs(col_items, indices, true);
        // RTL 视觉段：子段与段内字素簇都按视觉顺序（逻辑倒序）沿列摆放。
        if rtl {
            subruns.reverse();
        }
        let mut local_y = start_y;
        let mut prev_owner: Option<NodeId> = None;
        let pass_sides = vertical_pass_sides(root_style);

        for sub in subruns {
            let style = self.style(sub.owner_elem).clone();
            let Some(font) = self.fonts.get(&sub.font_family) else {
                continue;
            };
            // 字号不同的行内盒：文字矩形按自身字体度量落在列主基线上。
            let (text_x, box_w) = self.vertical_text_box(&style, root_style, text_x, box_w);
            let lang = self.dom.effective_lang(sub.owner_elem);
            let first_li = sub.item_indices[0];
            let last_li = *sub.item_indices.last().expect("非空");
            // 视觉上先摆的项：跨元素取整与 `prev_owner` 按摆放顺序判断。
            let lead_li = if rtl { last_li } else { first_li };
            let shape_vert = sub.upright;
            let mut start_feature: Vec<rustybuzz::Feature> = Vec::new();
            if trim_line_start && first_li == 0 {
                start_feature.extend(cjk_spacing_layout::line_start_trim_feature(
                    &sub.text, shape_vert,
                ));
            }
            if compress_line_end && last_li + 1 == col_items.len() {
                start_feature.push(rustybuzz::Feature::new(
                    rustybuzz::ttf_parser::Tag::from_bytes(if shape_vert {
                        b"vhal"
                    } else {
                        b"halt"
                    }),
                    1,
                    sub.local_ranges.last().expect("非空").0..,
                ));
            }
            // 子段只是整形单位；不能合并的边界两侧和行首尾仍靠段外前后文维持连写。
            let (before, after) = line_shape_context(col_items, first_li, last_li + 1, para);
            let mut shaped = crate::text::shape_context_run_within(
                &sub.text,
                font,
                ShapeOptions {
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    // 侧转文字按横排整形，RTL 段由 HarfBuzz 输出视觉顺序（Blink 按双向层级
                    // 决定整形方向）；直立文字恒自上而下整形，下面再倒成视觉顺序。
                    rtl: rtl && !shape_vert,
                    vertical: shape_vert,
                    lang: lang.as_deref(),
                    letter_spacing: style.letter_spacing,
                    word_spacing: style.word_spacing,
                    han_kerning: sub.upright && should_trim_adjacent(style.text_spacing_trim),
                    prev_char: prev_line_char(col_items, first_li),
                    next_char: next_line_char(col_items, last_li + 1),
                    extra_features: start_feature.as_slice(),
                    font: crate::font_features::FontContext::new(&style, self.fonts),
                },
                None,
                &before,
                &after,
            );
            self.apply_text_autospace(
                &mut shaped,
                &sub,
                col_items,
                last_li + 1,
                shape_vert,
                rtl && !shape_vert,
            );
            if rtl && shape_vert {
                shaped.glyphs.reverse();
            }
            // 每项的前进量按逻辑顺序；RTL 段的字形是视觉顺序。
            let advs = distribute_glyph_advances(
                &shaped.glyphs,
                &sub.local_ranges,
                &sub.text_owners(col_items),
                rtl,
                shape_vert,
            );
            // 摆放顺序：RTL 段逻辑倒序。
            let placed: Vec<(usize, f64)> = if rtl {
                sub.item_indices.iter().copied().zip(advs).rev().collect()
            } else {
                sub.item_indices.iter().copied().zip(advs).collect()
            };
            // 不同 DOM 元素片段边界按 LayoutUnit 向上对齐，同一元素内保持浮点累计（对齐 Blink
            // NGTextFragment）。子段可以跨元素合并整形，所以边界可能落在子段内部：子段起点在此
            // 取整，内部边界由簇矩形循环与 `paint_vertical_run` 按同一规则取整。
            if prev_owner.is_some_and(|p| p != col_items[lead_li].owner_elem) {
                local_y = ceil_layout_unit(local_y);
            }
            // 两端对齐时每个字素簇按（前置，后置）扩展重设笔位置；没有扩展时沿用连续累进。
            // 逐簇原点与下面的簇矩形循环同一累进：跨元素边界先按 LayoutUnit 向上取整，再加前置扩展。
            // 行内盒的行内轴边缘（外边距、边框、内边距）同样打断连续累进。
            let justified = sub
                .item_indices
                .iter()
                .any(|&li| justify_at(li) != (0.0, 0.0) || !col_items[li].edges.is_empty());
            let origins: Option<Vec<f64>> = justified.then(|| {
                let mut origins = vec![0.0; col_items.len()];
                let mut y = local_y;
                let mut owner = prev_owner;
                for &(li, adv) in &placed {
                    let elem = col_items[li].owner_elem;
                    if owner.is_some_and(|p| p != elem) {
                        y = ceil_layout_unit(y);
                    }
                    owner = Some(elem);
                    let (before, after) = justify_at(li);
                    y += col_items[li].edge_width(pass_sides[0]);
                    origins[li] = y + before;
                    y += before + adv + after + col_items[li].edge_width(pass_sides[1]);
                }
                origins
            });
            self.paint_vertical_run(
                col_items,
                &sub,
                &shaped,
                text_x + box_w / 2.0,
                local_y,
                origins.as_deref(),
            );
            for (li, adv) in placed {
                let it = &col_items[li];
                if prev_owner.is_some_and(|p| p != it.owner_elem) {
                    local_y = ceil_layout_unit(local_y);
                }
                prev_owner = Some(it.owner_elem);
                let (before, after) = justify_at(li);
                let adv = before + adv + after;
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = it.payload
                {
                    local_y = self.vertical_inline_edges(
                        it,
                        [pass_sides[0], 1],
                        local_y,
                        (text_x, box_w),
                        inline_elem_bounds,
                    );
                    let y0 = floor_layout_unit(local_y);
                    let y1 = ceil_layout_unit(local_y + adv);
                    let rect = Rect {
                        x: text_x,
                        y: y0,
                        width: box_w,
                        height: snap_layout_unit((y1 - y0).max(0.0)),
                    };
                    self.paint_emphasis(it, rect, true);
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                    // 光标的逻辑起止端：RTL 段的字素簇从行右（排版时的下边）开始、在行左结束。
                    let (caret_start, caret_end) = if rtl {
                        (local_y + adv, local_y)
                    } else {
                        (local_y, local_y + adv)
                    };
                    self.vertical_caret_start
                        .insert((text_node_id, cluster_idx), caret_start);
                    self.cluster_caret_end
                        .insert((text_node_id, cluster_idx), caret_end);
                    record_inline_bound(inline_elem_bounds, it.owner_elem, rect);
                    local_y += adv;
                    local_y = self.vertical_inline_edges(
                        it,
                        [pass_sides[1], 0],
                        local_y,
                        (text_x, box_w),
                        inline_elem_bounds,
                    );
                }
            }
        }
        local_y
    }

    /// 正文、基文和注音共享竖排字形原点。分散对齐的 ruby 在字素边界重设笔位置，
    /// 字素内仍按整形结果累进；侧转拉丁文字的坐标与轮廓同向旋转。
    ///
    /// `sub` 可以跨无边距的行内元素合并整形（`items` 为其下标所指的项）。整形只做一次，
    /// 绘制命令仍按各自文本节点拆开，颜色与变换取各自元素；没有 `origins` 时，跨进另一
    /// 元素的笔位置按 LayoutUnit 向上取整，与簇矩形的片段边界一致。
    fn paint_vertical_run(
        &mut self,
        items: &[InlineItem],
        sub: &StyledFontSubrun,
        shaped: &crate::text::ShapedRun,
        center_x: f64,
        start: f64,
        origins: Option<&[f64]>,
    ) {
        let style = self.style(sub.owner_elem).clone();
        let Some(font) = self.fonts.get(&sub.font_family) else {
            return;
        };
        let shape_vert = sub.upright;
        let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(shaped.glyphs.len());
        let mut abs_sizes: Vec<Option<f64>> = Vec::with_capacity(shaped.glyphs.len());
        let mut gy = start;
        let mut previous = None;
        // 侧转字形上方朝右（顺时针）或朝左（sideways-lr 逆时针）。
        let over_is_right = crate::writing_modes::sideways_over_is_right(&style);
        let baseline_x = if shape_vert {
            snap_layout_unit(center_x)
        } else if let Some(x) = self.vertical_alphabetic_baseline {
            // 列的主基线为 alphabetic：所有侧转文字坐落在 strut 的 alphabetic 基线上。
            snap_layout_unit(x)
        } else {
            // central 主基线：侧转文字按自身字体的升降部居中。
            let m = self.resolve_font_metrics(&style);
            let half = (m.descent - m.ascent) / 2.0;
            snap_layout_unit(if over_is_right {
                center_x + half
            } else {
                center_x - half
            })
        };
        // TrueType 无 VORG 时，竖排原点由墨迹顶端和 vmtx 顶边距合成。
        // rustybuzz 使用默认字重的 glyf 边界，绘制时换成实例化字形的像素上界。
        // 仅替换这段边界，保留整形产生的边距、标点定位和前进量。
        let size = crate::fonts::cached_font_size(style.font_size);
        let vertical_face = (shape_vert && size > 0.0)
            .then(|| font.rustybuzz_face(style.font_weight))
            .flatten()
            .filter(|face| face.tables().vmtx.is_some() && face.tables().vorg.is_none());
        // 生成的省略号（`overflow_layout`）没有行内项：归属容器本身，不画装饰线。
        let owner_of = |idx: Option<usize>| match idx {
            Some(i) => VerticalOwner {
                owner_elem: items[i].owner_elem,
                paint_owner: items[i].paint_owner(),
                decorated: true,
            },
            None => VerticalOwner {
                owner_elem: sub.owner_elem,
                paint_owner: sub.owner_elem,
                decorated: false,
            },
        };
        // 首个片段归属首个摆放的项：RTL 段的字形是视觉顺序（簇字节递减），从逻辑末项开始。
        let visual_reversed = shaped
            .glyphs
            .first()
            .zip(shaped.glyphs.last())
            .is_some_and(|(first, last)| first.cluster_byte > last.cluster_byte);
        let mut fragment = if visual_reversed {
            sub.item_indices.last().copied()
        } else {
            sub.item_indices.first().copied()
        };
        // 当前片段的装饰线覆盖的行内范围；分散对齐会重设笔位置，取片段内全部笔位的包络。
        let (mut pen_min, mut pen_max) = (start, start);
        // 与 `abs_glyphs` 平行：各字形所在字素簇的首字符，供墨迹避让按 skip-ink 取舍。
        let mut ink_chars: Vec<char> = Vec::with_capacity(shaped.glyphs.len());
        // 行内截断以 HarfBuzz 簇为单位：与 `abs_glyphs` 平行记录笔位、前进量与所属簇。
        let mut units: Vec<(f64, f64, usize)> = Vec::with_capacity(shaped.glyphs.len());
        for g in &shaped.glyphs {
            if previous != Some(g.cluster_byte) {
                let i = sub
                    .local_ranges
                    .partition_point(|&(_, end)| end <= g.cluster_byte);
                if let Some(&idx) = sub.item_indices.get(i) {
                    if let Some(cur) =
                        fragment.filter(|&cur| items[idx].paint_owner() != items[cur].paint_owner())
                    {
                        self.emit_vertical_glyphs(
                            owner_of(Some(cur)),
                            &shaped.font_family,
                            shape_vert,
                            baseline_x,
                            VerticalFragment {
                                center_x,
                                top: pen_min,
                                bottom: vertical_fragment_end(pen_min, pen_max),
                                glyphs: std::mem::take(&mut abs_glyphs),
                                sizes: std::mem::take(&mut abs_sizes),
                                chars: std::mem::take(&mut ink_chars),
                                units: std::mem::take(&mut units),
                            },
                        );
                        if origins.is_none() && items[idx].owner_elem != items[cur].owner_elem {
                            gy = ceil_layout_unit(gy);
                        }
                        fragment = Some(idx);
                        (pen_min, pen_max) = (gy, gy);
                    }
                    if let Some(offsets) = origins {
                        gy = offsets[idx];
                    }
                }
                previous = Some(g.cluster_byte);
            }
            let adv = g.inline_advance(shape_vert);
            // 合成小型大写的字形按缩小后的字号计算竖排原点。
            let glyph_size = g.synthetic_size.unwrap_or(size);
            let vertical_origin = vertical_face
                .as_ref()
                .and_then(|face| {
                    let id = rustybuzz::ttf_parser::GlyphId(g.glyph_id);
                    let design = face.tables().glyf?.bbox(id)?;
                    let instance = face.glyph_bounding_box(id)?;
                    let scale = glyph_size / f64::from(face.units_per_em());
                    // 在字体设计单位中先扣掉原始顶边，避免 16.16 的截断误差
                    // 使恰好半个像素的上边距在最终绘制时落入相邻像素。
                    let offset = (-g.y_offset / scale).round() - f64::from(design.y_max);
                    Some((f64::from(instance.y_max) * scale).ceil() + offset * scale)
                })
                .unwrap_or(-g.y_offset);
            abs_glyphs.push(PositionedGlyph {
                glyph_id: g.glyph_id,
                // 直立字形的横向偏移为半个水平 advance，可能紧邻设备像素相位边界。
                // 和纵向偏移一样保留整形精度，避免先按盒坐标取整。
                x: baseline_x
                    + if shape_vert {
                        g.x_offset
                    } else if over_is_right {
                        g.y_offset
                    } else {
                        -g.y_offset
                    },
                // 原点直到乘以 DPR 后才由绘制器落到像素；提前吸附到 1/64px
                // 会把接近半个物理像素的 vmtx 边距推过舍入边界。
                y: if shape_vert {
                    gy + vertical_origin
                } else {
                    gy + g.x_offset
                },
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            });
            abs_sizes.push(g.synthetic_size);
            ink_chars.push(
                sub.text
                    .get(g.cluster_byte..)
                    .and_then(|rest| rest.chars().next())
                    .unwrap_or(' '),
            );
            pen_min = pen_min.min(gy).min(gy + adv);
            pen_max = pen_max.max(gy).max(gy + adv);
            units.push((gy, adv, g.cluster_byte));
            gy += adv;
        }
        self.emit_vertical_glyphs(
            owner_of(fragment),
            &shaped.font_family,
            shape_vert,
            baseline_x,
            VerticalFragment {
                center_x,
                top: pen_min,
                bottom: vertical_fragment_end(pen_min, pen_max),
                glyphs: abs_glyphs,
                sizes: abs_sizes,
                chars: ink_chars,
                units,
            },
        );
    }

    /// 竖排字形按实际文本节点归属绘制命令，颜色与变换取该节点所属元素的样式；
    /// 装饰线（含墨迹避让）同样按该元素的装饰盒与字体逐片段求出，包在字形前后。
    /// 合成小型大写的字形以缩小字号绘制，按字号拆成相邻的字形 run。
    fn emit_vertical_glyphs(
        &mut self,
        owner: VerticalOwner,
        family: &str,
        upright: bool,
        baseline_x: f64,
        fragment: VerticalFragment,
    ) {
        let VerticalFragment {
            center_x,
            top,
            bottom,
            glyphs,
            sizes,
            chars,
            units,
        } = fragment;
        if glyphs.is_empty() {
            return;
        }
        let style = self.style(owner.owner_elem).clone();
        let ink: Vec<(PositionedGlyph, char)> = glyphs.iter().cloned().zip(chars).collect();
        let decorations = if !owner.decorated {
            vertical_decoration::VerticalLines {
                below: Vec::new(),
                above: Vec::new(),
            }
        } else {
            self.vertical_decorations(&vertical_decoration::VerticalSpan {
                owner: owner.owner_elem,
                center_x,
                top,
                bottom,
                glyphs: &ink,
                sideways: !upright,
                font_family: family,
                size: style.font_size,
                weight: style.font_weight,
            })
        };
        let linear = self.glyph_transform(
            &style,
            family,
            if upright {
                IDENTITY
            } else {
                crate::writing_modes::sideways_linear(&style)
            },
        );
        let runs: Vec<(crate::frame::Linear, DisplayItem)> =
            crate::font_features::group_by_size(glyphs, &sizes, style.font_size)
                .into_iter()
                .map(|(run_size, run_glyphs)| {
                    (
                        linear,
                        DisplayItem::GlyphRun {
                            font_family: family.to_owned(),
                            font_size: run_size,
                            font_weight: style.font_weight,
                            color: style.glyph_color(),
                            baseline_y: baseline_x,
                            glyphs: run_glyphs,
                            source: style.glyph_paint().source,
                        },
                    )
                })
                .collect();
        let run_lens: Vec<usize> = runs
            .iter()
            .map(|(_, run)| match run {
                DisplayItem::GlyphRun { glyphs, .. } => glyphs.len(),
                _ => 0,
            })
            .collect();
        if let Some(first) = self.push_vertical_decorated(owner.paint_owner, decorations, runs) {
            // 截断单元与字形 run 一一对应：按字号拆开的每个 run 各记自己那段。
            let mut start = 0;
            for (k, len) in run_lens.into_iter().enumerate() {
                self.note_glyph_units(first + k, &units[start..start + len]);
                start += len;
            }
        }
    }

    /// 视口固定层不参与文档初始滚动。文字命令可以挂在文本或元素节点上。
    fn adjust_vertical_scroll_origin(&mut self, id: NodeId, dx: f64) {
        if self.dom.tag_name(id).is_some()
            && self.style(id).position == crate::style::Position::Fixed
        {
            return;
        }
        self.display_items.transform(id, 1., 1., dx, 0.);
        for &child in &self.dom.node(id).children {
            self.adjust_vertical_scroll_origin(child, dx);
        }
    }

    fn place_vertical_text_combine(
        &mut self,
        item: &InlineItem,
        text_x: f64,
        box_w: f64,
        cur_y: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let InlinePayload::TextCombine {
            elem_id,
            root,
            children,
        } = &item.payload
        else {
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
        // 从文本段的父元素到声明纵中横的元素，每层行内盒都包含这个组合盒。
        let mut owner = *elem_id;
        loop {
            record_inline_bound(inline_elem_bounds, owner, tcy_rect);
            if owner == *root {
                break;
            }
            match self.dom.node(owner).parent {
                Some(parent) => owner = parent,
                None => break,
            }
        }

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
        let (comb, scale_x) = shape_combined_glyphs(
            &combined_text,
            &ranges,
            font,
            em,
            style.font_weight,
            lang.as_deref(),
            limit,
        );

        // 被压缩后以组合盒左缘和缩放后的偏移求字素起点，向下落在 LayoutUnit 网格上；
        // 宽度单独量化，避免左右边缘同时向外取整造成的重复误差。
        let compressed = comb.total_width > em;
        let mut gx = text_x + (box_w - comb.total_width) / 2.0;
        // 纵中横在 1em 组合盒中居中横排字体盒，再取字体自身的字母基线。
        let metrics = font.metrics(em);
        // 行盒定位完成后，对横排文字原点吸附到 CSS 像素，再扣除组合盒内部半行距。
        let baseline_y = y0.round() + (em + metrics.ascent - metrics.descent) / 2.0;
        let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(comb.glyphs.len());
        // 绘制时围绕组合盒起点缩放，内缩量先在未压缩的坐标系中落到布局网格，
        // 再随笔位置一起缩放。避免对每个缩放后的字形再单独取整。
        let inset = if scale_x < 1.0 {
            floor_layout_unit((box_w - comb.total_width) / (2.0 * scale_x)) * scale_x
        } else {
            floor_layout_unit((box_w - ceil_layout_unit(comb.total_width)) / 2.0)
        };
        let mut ggx = text_x + inset;
        for g in &comb.glyphs {
            abs_glyphs.push(PositionedGlyph {
                glyph_id: g.glyph_id,
                x: ggx + g.x_offset,
                y: snap_layout_unit(baseline_y - g.y_offset),
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            });
            ggx += g.x_advance;
        }
        // 纵中横的装饰与着重号按竖排处理：线沿 1em 的组合盒延伸，
        // 着重号只画一个，居中于组合盒（Blink `TextCombinePainter`）。
        let decorations = self.vertical_decorations(&vertical_decoration::VerticalSpan {
            owner: *elem_id,
            center_x: text_x + box_w / 2.0,
            top: y0,
            bottom: y0 + em,
            glyphs: &[],
            sideways: false,
            font_family: &font.family,
            size: em,
            weight: style.font_weight,
        });
        let run = (!abs_glyphs.is_empty()).then(|| {
            (
                self.glyph_transform(&style, &font.family, [scale_x, 0., 0., 1.]),
                DisplayItem::GlyphRun {
                    font_family: font.family.clone(),
                    font_size: em,
                    font_weight: style.font_weight,
                    color: style.glyph_color(),
                    baseline_y,
                    glyphs: abs_glyphs,
                    source: style.glyph_paint().source,
                },
            )
        });
        self.push_vertical_decorated(*elem_id, decorations, run.into_iter().collect());
        if let Some(first) = children
            .iter()
            .find(|c| matches!(c.payload, InlinePayload::Text { .. }))
        {
            self.paint_emphasis(first, tcy_rect, true);
        }
        for (ch, w) in children.iter().zip(comb.cluster_widths) {
            if let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = ch.payload
            {
                let (x0, width) = if compressed {
                    (floor_layout_unit(gx), snap_layout_unit(w))
                } else {
                    let left = floor_layout_unit(gx);
                    (left, ceil_layout_unit(gx + w) - left)
                };
                let rect = Rect {
                    x: x0,
                    y: y0,
                    width: width.max(0.0),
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
        // 同一 ruby 在本列内的基文共享绘制起点。登记局部偏移，待父块最终定位后
        // 只吸附一次，保留各段内部的探出和均分间距。rt 仍在独立的注音行。
        let base_origin = inline_elem_bounds
            .get(ruby_elem)
            .filter(|rect| rect.x == text_x)
            .map_or(cursor_y, |rect| rect.y);
        let first_run = self.display_items.len();
        self.place_ruby_run(
            base_items,
            &m.base,
            col_start_y,
            text_x + box_w / 2.0,
            true,
            inline_elem_bounds,
        );
        self.display_items
            .record_vertical_column(first_run, base_origin);
        let (ruby_start, ruby_size) = self.ruby_inline_span(*ruby_elem, cursor_y, m);
        let ruby_rect = Rect {
            x: text_x,
            y: snap_layout_unit(ruby_start),
            width: box_w,
            height: snap_layout_unit(ruby_size),
        };
        record_inline_bound(inline_elem_bounds, *ruby_elem, ruby_rect);

        let mut rt_rect = None;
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
            let rt_y0 = snap_layout_unit(col_start_y);
            let rt_y1 = snap_layout_unit(col_start_y + m.col_size);
            // 与横排相同：在 ruby 柱内断开时，注音断点处的空格在前列列尾与后列列首各有一个
            // 零高光标矩形。
            for (boundary, y) in [(rt_items.first(), rt_y0), (rt_items.last(), rt_y1)] {
                if let Some(InlineItem {
                    payload:
                        InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            is_space: true,
                            ..
                        },
                    ..
                }) = boundary
                {
                    if let Some(tc) = self.text_clusters.get_mut(text_node_id) {
                        tc.rects[*cluster_idx].push(Rect {
                            x: rt_x,
                            y,
                            width: rt_w,
                            height: 0.0,
                        });
                    }
                }
            }
            self.place_ruby_run(
                visible_ruby_text(rt_items),
                &m.rt,
                col_start_y,
                rt_x + rt_w / 2.0,
                true,
                inline_elem_bounds,
            );
            // 拆成多列的 `<rt>` 跨列合并包围盒（`getBoundingClientRect`），未拆分时即本列矩形。
            let rect = Rect {
                x: rt_x,
                y: rt_y0,
                width: rt_w,
                height: snap_layout_unit(m.col_size),
            };
            record_inline_bound(inline_elem_bounds, *rt_id, rect);
            rt_rect = Some(rect);
        }
        if let Some(parent) = self.dom.node(*ruby_elem).parent {
            self.record_ruby_ancestors(
                parent,
                ruby_rect,
                self.ruby_descendant_rect(*ruby_elem, ruby_rect, rt_rect),
                None,
                inline_elem_bounds,
            );
        }
    }

    // 同一行内盒的相邻文本可以跨注释或脱流元素保持连续。即使中间
    // 的行内盒只含折叠空格，它的片段边界也需要保留。
    fn uninterrupted_text(&self, owner: NodeId, left: NodeId, right: NodeId) -> bool {
        if left == right {
            return true;
        }
        let mut inside = false;
        for &child in &self.dom.node(owner).children {
            if child == left || child == right {
                if inside {
                    return true;
                }
                inside = true;
            } else if inside
                && self.dom.tag_name(child).is_some()
                && !self.is_out_of_flow(child)
                && self.style(child).display != Display::None
            {
                return false;
            }
        }
        false
    }

    /// CSS Text §7.3：只改颜色和装饰的行内边界不应中止字偶距与连字。
    ///
    /// 对齐 Blink：样式相同、只是被元素切开的文本在 InlineItemsBuilder / ShapeResult 里
    /// 按整段整形，只有行内方向上的 margin / border / padding 会中止整形。边按逻辑方向取：
    /// 横排看左右，竖排看上下（`direction: rtl` 时首尾互换）。
    fn can_shape_across(&self, left: NodeId, right: NodeId, vertical: bool) -> bool {
        let a = self.style(left);
        let b = self.style(right);
        // 物理边下标 0 上 1 右 2 下 3 左：左项取行内结束边，右项取行内开始边。
        let (end, start) = match (vertical, a.direction == Direction::Rtl) {
            (false, false) => (1, 3),
            (false, true) => (3, 1),
            (true, false) => (2, 0),
            (true, true) => (0, 2),
        };
        a.font_size == b.font_size
            && a.font_weight == b.font_weight
            && a.font_skew == b.font_skew
            && a.synthesize_style == b.synthesize_style
            && a.direction == b.direction
            && a.letter_spacing == b.letter_spacing
            && a.word_spacing == b.word_spacing
            && a.text_spacing_trim == b.text_spacing_trim
            && a.text_autospace == b.text_autospace
            && a.writing_mode == b.writing_mode
            // 字体特性不同（FontDescription 不同）的行内边界必须分开整形。
            && a.font_variant == b.font_variant
            && a.padding[end] == 0.0
            && a.border_width[end] == 0.0
            && a.margin[end] == 0.0
            && b.padding[start] == 0.0
            && b.border_width[start] == 0.0
            && b.margin[start] == 0.0
            && self.dom.effective_lang(left) == self.dom.effective_lang(right)
    }

    fn split_indexed_style_font_runs(
        &self,
        line_items: &[InlineItem],
        indices: &[usize],
        vertical: bool,
    ) -> Vec<StyledFontSubrun> {
        let mut out: Vec<StyledFontSubrun> = Vec::new();
        // 横排保留的制表符不整形（见 `tab_stops`），前后的文本也不跨它合并整形。
        let mut barrier = false;
        for &li in indices {
            let it = &line_items[li];
            let is_shy = it.is_soft_hyphen();
            if !vertical && tab_stops::is_preserved_tab(it) {
                barrier = true;
                continue;
            }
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
                // text-orientation 与 sideways-* 决定直立还是侧转（Blink `ComputeFontOrientation`）。
                it.shaped_text
                    .chars()
                    .find(|c| !c.is_control())
                    .is_some_and(|c| crate::writing_modes::is_upright_in_vertical(style, c))
            } else {
                false
            };

            let can_merge = !std::mem::take(&mut barrier)
                && out.last().is_some_and(|prev: &StyledFontSubrun| {
                    let left = line_items[*prev.item_indices.last().expect("非空子段")].owner_elem;
                    prev.font_family == font_family
                        && prev.upright == upright
                        && line_items[*prev.item_indices.last().expect("非空子段")].edge_width(1)
                            == 0.0
                        && it.edge_width(3) == 0.0
                        && (left == it.owner_elem
                            || self.can_shape_across(left, it.owner_elem, vertical))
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
}

/// UAX #24 的 Common / Inherited 不自行开启新的文字系统段。
fn crosses_script_boundary(left: &InlineItem, right: &InlineItem) -> bool {
    use icu_properties::{maps, Script};
    let scripts = maps::script();
    let strong = |ch: char| {
        let script = scripts.get(ch);
        (!matches!(script, Script::Common | Script::Inherited | Script::Unknown)).then_some(script)
    };
    let before = left.shaped_text.chars().rev().find_map(strong);
    let after = right.shaped_text.chars().find_map(strong);
    matches!((before, after), (Some(a), Some(b)) if a != b)
}

#[test]
fn neutral_clusters_preserve_script_and_leading_joiner() {
    let item = |text: &str| InlineItem {
        edges: Vec::new(),
        owner_elem: 0,
        shaped_text: text.to_owned(),
        buf_start: 0,
        buf_end: text.len(),
        payload: InlinePayload::Text {
            text_node_id: 0,
            cluster_idx: 0,
            is_space: false,
            is_soft_hyphen: false,
        },
    };
    // 强文字系统切换才算边界。
    assert!(crosses_script_boundary(&item("A"), &item("ب")));
    assert!(!crosses_script_boundary(&item("A"), &item("b")));
    // 数字与标点是中性簇：既不结束前一段，也不开启新段。
    assert!(!crosses_script_boundary(&item("A"), &item("1.9:")));
    assert!(!crosses_script_boundary(&item("1.9:"), &item("ب")));
    assert!(!crosses_script_boundary(&item("1."), &item("2.")));
    // 左侧取最后一个强字符：前文已切到阿拉伯文时，后续阿拉伯字母不再是边界。
    assert!(crosses_script_boundary(&item("A 1."), &item("ب")));
    assert!(!crosses_script_boundary(&item("A ب1"), &item("ج")));
    // 行首 ZWJ 属于 Inherited，跳过后由其后的字母决定文字系统。
    assert!(crosses_script_boundary(&item("A "), &item("\u{200d}ب")));
    assert!(!crosses_script_boundary(&item("\u{200d}"), &item("ب")));
}

/// 竖排文字片段在行内方向的末端：与横排一样，片段的行内尺寸是 LayoutUnit 上取整后的
/// 整形宽度（Blink `ShapeResult::SnappedWidth`，见横排片段末端的 `ceil_layout_unit`），
/// 装饰线沿片段的行内尺寸延伸，不取字形前进量的原始和。
fn vertical_fragment_end(top: f64, bottom: f64) -> f64 {
    top + ceil_layout_unit(bottom - top)
}

/// 竖排字形片段：同一绘制归属的字形、各字形的首字符与装饰覆盖的行内范围。
/// 竖排字形片段的归属：样式取 `owner_elem`，绘制命令挂在 `paint_owner`；
/// `decorated` 为假时（生成的省略号）不画装饰线。
#[derive(Clone, Copy)]
struct VerticalOwner {
    owner_elem: NodeId,
    paint_owner: NodeId,
    decorated: bool,
}

struct VerticalFragment {
    center_x: f64,
    top: f64,
    bottom: f64,
    glyphs: Vec<PositionedGlyph>,
    /// 与 `glyphs` 一一对应：合成小型大写字形的缩小字号。
    sizes: Vec<Option<f64>>,
    chars: Vec<char>,
    /// 与 `glyphs` 一一对应：笔位、前进量与所属 HarfBuzz 簇，供行内截断按簇处理。
    units: Vec<(f64, f64, usize)>,
}

/// 一行的一个视觉段：`items` 为逻辑顺序的 `line_items` 下标。
struct LineVisualRun {
    rtl: bool,
    items: Vec<usize>,
}

/// [`LayoutContext::line_visual_runs`] 的结果：视觉段从行左到行右；`has_rtl` 表示 UAX #9
/// 解出了 RTL 段（不计只为 `<br>` 补的基础方向段）。
struct LineVisualOrder {
    runs: Vec<LineVisualRun>,
    has_rtl: bool,
}

impl LineVisualOrder {
    /// 按视觉顺序（行左到行右）列出 `(项下标, 视觉段下标)`：RTL 段内逻辑倒序。
    fn visual_items(&self) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (run_idx, run) in self.runs.iter().enumerate() {
            if run.rtl {
                out.extend(run.items.iter().rev().map(|&li| (li, run_idx)));
            } else {
                out.extend(run.items.iter().map(|&li| (li, run_idx)));
            }
        }
        out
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

impl StyledFontSubrun {
    /// 子段各项所属的文本节点，与 `local_ranges` 一一对应。
    fn text_owners(&self, items: &[InlineItem]) -> Vec<NodeId> {
        self.item_indices
            .iter()
            .map(|&i| items[i].paint_owner())
            .collect()
    }
}

fn visible_ruby_text(mut items: &[InlineItem]) -> &[InlineItem] {
    while items.first().is_some_and(InlineItem::is_space) {
        items = &items[1..];
    }
    &items[..trim_trailing_spaces(items, 0, items.len())]
}

#[derive(Default)]
struct RubyRun {
    advances: Vec<f64>,
    inset: f64,
    shaped: Vec<(StyledFontSubrun, crate::text::ShapedRun)>,
}

impl RubyRun {
    /// `inset_cap`：注音（`JustificationTarget::kRubyText`）首尾合计内缩的上限，基文为 `None`。
    fn justify(
        &mut self,
        items: &[InlineItem],
        size: f64,
        align: crate::style::RubyAlign,
        inset_cap: Option<f64>,
    ) {
        use crate::style::RubyAlign;
        if items.is_empty() {
            return;
        }
        let extra = size - ceil_layout_unit(self.advances.iter().sum());
        if extra <= 0.0 {
            return;
        }
        if align == RubyAlign::Start {
            // Blink `ApplyRubyAlign`：start 把全部余量放在行尾一侧，
            // 由逻辑顺序的末项承担，首侧内缩为零。
            let last = items.len() - 1;
            self.advances[last] += extra;
            return;
        }
        let gaps: Vec<_> = items
            .windows(2)
            .enumerate()
            .filter_map(|(i, pair)| {
                ruby_expansion_gap(&pair[0].shaped_text, &pair[1].shaped_text).then_some(i)
            })
            .collect();
        // Blink 的 ApplyJustificationInternal 先按 LayoutUnit 整除得到首尾的合计
        // 内缩，再分给两侧。奇数余量不能转移给末字，否则会把后续整行向后推。
        let outer = if gaps.is_empty() || align == RubyAlign::Center {
            extra
        } else if align == RubyAlign::SpaceBetween {
            0.0
        } else {
            let outer = floor_layout_unit(extra / ((gaps.len() + 1) as f64));
            inset_cap.map_or(outer, |cap| outer.min(cap))
        };
        self.inset = floor_layout_unit(outer / 2.0);
        self.advances[0] += self.inset;
        self.advances[items.len() - 1] += self.inset;
        if !gaps.is_empty() {
            let step = (extra - outer) / gaps.len() as f64;
            for i in gaps {
                self.advances[i] += step;
            }
        }
    }
}

/// ruby 基文或注音的一条子行（Blink `HandleRuby` 中的 `LineInfo`），供 ruby 柱拆分使用。
/// 项数与下标都按原始项序列计（含 `lead` 个已折叠的行首空格）。
struct RubySubLine {
    lead: usize,
    items: Vec<InlineItem>,
    advances: Vec<f64>,
    /// `breaks[j]`：第 `lead + j` 项之后是否为合法断点。
    breaks: Vec<bool>,
    glyphs: usize,
}

impl RubySubLine {
    /// 原始项数。
    fn len(&self) -> usize {
        self.lead + self.items.len()
    }

    /// 前 `k` 项（行尾折叠空格不计）的 LayoutUnit 宽度。
    fn width(&self, k: usize) -> f64 {
        let k = k.saturating_sub(self.lead).min(self.items.len());
        let end = trim_trailing_spaces(&self.items, 0, k);
        ceil_layout_unit(self.advances[..end].iter().sum())
    }

    /// 贪心断行：最后一个宽度不超过 `limit`（另加 1 个 LayoutUnit 容差）的合法断点；
    /// 一个都放不下时取第一个合法断点（首段溢出）。返回前半段的原始项数。
    fn break_at(&self, limit: f64) -> usize {
        let n = self.items.len();
        let legal = |k: usize| k == n || self.breaks[k - 1];
        let mut first = None;
        let mut best = None;
        for k in (1..=n).filter(|&k| legal(k)) {
            first.get_or_insert(k);
            if self.width(self.lead + k) <= limit + 1.0 / 64.0 {
                best = Some(k);
            } else {
                break;
            }
        }
        self.lead + best.or(first).unwrap_or(n)
    }

    /// Blink `IsMonolithicRuby`：基文宽为零，或基文不超过 4 个字形且注音不超过 8 个字形时整列不拆。
    fn is_monolithic(&self, annotation: &RubySubLine) -> bool {
        self.width(self.len()) <= 0.0 || (self.glyphs <= 4 && annotation.glyphs <= 8)
    }
}

struct MeasuredRuby {
    col_size: f64,
    start_overhang: f64,
    /// 已提交的末端探出（`ruby-overhang: spaces` 的后一 ruby 首端据此避让）。
    end_overhang: f64,
    advance: f64,
    base: RubyRun,
    rt: RubyRun,
}

impl MeasuredRuby {
    fn empty() -> Self {
        Self {
            col_size: 0.0,
            start_overhang: 0.0,
            end_overhang: 0.0,
            advance: 0.0,
            base: RubyRun::default(),
            rt: RubyRun::default(),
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
    order: i32,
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
    /// 自然尺寸下生成的绘制命令；交叉轴拉伸需要重排时撤销。
    paint_range: std::ops::Range<usize>,
    /// 首行基线距项目上边框的距离；没有行盒时从下边框合成。
    baseline: Option<f64>,
    /// 末行基线距项目上边框的距离（`last baseline` 对齐与容器末基线）。
    last_baseline: Option<f64>,
    /// 列方向时的内容区宽度。
    cross_content: f64,
}

impl FlexItem {
    fn new(kind: FlexItemKind, order: i32) -> Self {
        Self {
            kind,
            order,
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
            paint_range: 0..0,
            baseline: None,
            last_baseline: None,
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

fn apply_affine_to_rect(r: &mut Rect, sx: f64, sy: f64, tx: f64, ty: f64) {
    let x0 = sx * r.x + tx;
    let x1 = sx * (r.x + r.width) + tx;
    let y0 = sy * r.y + ty;
    let y1 = sy * (r.y + r.height) + ty;
    r.x = x0.min(x1);
    r.width = (x1 - x0).abs();
    r.y = y0.min(y1);
    r.height = (y1 - y0).abs();
}

/// CSS Text §8.1：段落的第一行在逻辑起点缩进，负值向外伸出。
/// 百分比在内在尺寸测量时按零处理，具体排版时使用包含块行内尺寸。
fn line_indent(style: &ComputedStyle, inline_size: f64, first: bool) -> f64 {
    if !first {
        return 0.;
    }
    let value = style
        .text_indent
        .resolve(inline_size.is_finite().then_some(inline_size));
    (value * 64.).trunc() / 64.
}

fn compute_horizontal_start_x(
    origin_x: f64,
    max_width: f64,
    aligned_width: f64,
    text_align: TextAlign,
    direction: Direction,
) -> f64 {
    // 行内内容溢出时按段落起始方向对齐，避免居中或尾对齐把行首推到不可见的一侧。
    let text_align = if aligned_width > max_width {
        TextAlign::Start
    } else {
        text_align
    };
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

/// 块盒留给后继兄弟的块轴结束侧注解空白，对齐 Blink `BlockLayoutAlgorithm::Layout` 中
/// `SetBlockEndAnnotationSpace` 一段：只在末个流内内容留下正的空白（`content_end`）时设置，
/// 值为 `container_end_offset - (BorderScrollbarPadding().block_start + logical_block_offset
/// - space)`。`logical_block_offset` 已从边框盒起点量起，再加一次起始边框与内边距，于是
/// 结果等于空白加内容区余量（`extra`）与结束内边距，再减去起始边框与内边距，不低于零。
fn block_end_annotation_space(
    content_end: f64,
    extra: f64,
    end_padding: f64,
    start_edge: f64,
) -> f64 {
    if content_end <= 0.0 {
        return 0.0;
    }
    (content_end + extra + end_padding - start_edge).max(0.0)
}

fn record_inline_bound(bounds: &mut BTreeMap<NodeId, Rect>, elem: NodeId, rect: Rect) {
    bounds
        .entry(elem)
        .and_modify(|b| *b = union_rect(*b, rect))
        .or_insert(rect);
}

/// [`LayoutContext::overflow_break_floor`] 在行首前后整形的行内项数上限。字形簇（含音节重排合并的
/// 缅、高棉文簇）远短于此，限制只用于避免长串无空格文本在每次溢出时整段重新整形。
const OVERFLOW_CLUSTER_WINDOW: usize = 16;

fn prev_line_char(items: &[InlineItem], idx: usize) -> Option<char> {
    if idx == 0 {
        return None;
    }
    items[idx - 1].shaped_text.chars().next_back()
}

fn next_line_char(items: &[InlineItem], next_idx: usize) -> Option<char> {
    items.get(next_idx)?.shaped_text.chars().next()
}

// HarfBuzz 缓冲区前后文各最多保留的字符数，与整形缓存键的截断共用一个上限。
use crate::text::SHAPE_CONTEXT_CHARS;

/// 非文本项在 Blink 文本内容里的占位字符：`<br>` 为换行，其余原子项为 U+FFFC。
fn context_placeholder(item: &InlineItem) -> char {
    match item.payload {
        InlinePayload::ForcedBreak { .. } => '\n',
        _ => '\u{FFFC}',
    }
}

/// 一行（或一列、断行候选切片）在整段行内项里的两侧：行首之前与行尾之后的项。
///
/// Blink 先按整段文本内容整形再断行，断行后重整形的行（`ShapingLineBreaker::ShapeLine`）
/// 也只是取整段文本的 `[start, end)`，行外字符仍是 HarfBuzz 的 pre/post context。
/// 所以行首的字能看到上一行末尾的字符，行尾的字也能看到下一行开头的字符。
#[derive(Debug, Clone, Copy)]
struct ParagraphContext<'a> {
    /// 行首之前的整段项（逻辑顺序）。
    before: &'a [InlineItem],
    /// 行尾之后的整段项（含行尾被裁掉的空格）。
    after: &'a [InlineItem],
    /// 行内起点在制表位坐标系里的位置：Blink 断行器的 `position_` 从 `text-indent` 起算
    /// （`LineBreaker::PrepareNextLine`），制表位再加上浮动让出的偏移
    /// （`ComputeFloatOffset`，`TabAlignmentWithFloats` 已稳定）。只影响制表符前进量。
    tab_origin: f64,
}

impl<'a> ParagraphContext<'a> {
    /// 整段 `items` 中切片 `[start, end)` 的两侧。
    fn around(items: &'a [InlineItem], start: usize, end: usize) -> Self {
        let start = start.min(items.len());
        Self {
            before: &items[..start],
            after: items.get(end.max(start)..).unwrap_or(&[]),
            tab_origin: 0.0,
        }
    }

    /// 同一上下文，制表位起点改为 `origin`（缩进 + 浮动偏移）。
    fn with_tab_origin(self, origin: f64) -> Self {
        Self {
            tab_origin: origin,
            ..self
        }
    }
}

/// 子段 `items[first..end]` 两侧相邻项的文本，作 HarfBuzz 整形前后文。
///
/// 对齐 Blink：`HarfBuzzShaper` 持有整个行内格式化上下文的文本内容，分段整形时段外字符
/// 仍是 pre/post context，所以连写文字在不能合并整形的元素边界两侧照常取连接形。
/// 行内项取完后接着取 `para` 里行外的项，行首 / 行尾因此与段中位置一致。
/// 遇到非文本项时只放入它在文本内容里的占位字符并停止（占位字符不参与连写）。
fn line_shape_context(
    items: &[InlineItem],
    first: usize,
    end: usize,
    para: ParagraphContext<'_>,
) -> (String, String) {
    let mut before: Vec<char> = Vec::with_capacity(SHAPE_CONTEXT_CHARS);
    let line_before = items[..first.min(items.len())].iter().rev();
    'before: for item in line_before.chain(para.before.iter().rev()) {
        if !item.is_plain_text() {
            before.push(context_placeholder(item));
            break;
        }
        for ch in item.shaped_text.chars().rev() {
            if before.len() >= SHAPE_CONTEXT_CHARS {
                break 'before;
            }
            before.push(ch);
        }
    }
    before.truncate(SHAPE_CONTEXT_CHARS);
    before.reverse();
    let mut after: Vec<char> = Vec::with_capacity(SHAPE_CONTEXT_CHARS);
    let line_after = items.get(end..).unwrap_or(&[]).iter();
    'after: for item in line_after.chain(para.after.iter()) {
        if !item.is_plain_text() {
            after.push(context_placeholder(item));
            break;
        }
        for ch in item.shaped_text.chars() {
            if after.len() >= SHAPE_CONTEXT_CHARS {
                break 'after;
            }
            after.push(ch);
        }
    }
    after.truncate(SHAPE_CONTEXT_CHARS);
    (before.into_iter().collect(), after.into_iter().collect())
}

/// 将 HarfBuzz 整形字形的前进宽度按 cluster 映射到子段内的每个字素簇；
/// 当单个连字字形覆盖多个连续字素簇（如 `ff`、`fi`）时，均分给所跨非空字素簇。
///
/// `owners` 是各项所属的文本节点，均分只在字形起始项所在的节点内进行。整形可以跨越行内元素边界，
/// 但 Blink 随后按文本节点切开 `ShapeResult`（`SubRange`），字形整个归起始字符所在的一侧：
/// `စ<span>ာ</span>` 的宽度全在 `စ` 上，`ာ` 为 0；同一节点内的 `စာ` 则两簇各半。
fn distribute_glyph_advances(
    glyphs: &[crate::text::ShapedGlyph],
    ranges: &[(usize, usize)],
    owners: &[NodeId],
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
        let mut spanned: Vec<usize> = (start_pos..end_pos.max(start_pos + 1).min(n))
            .filter(|&p| ranges[p].0 < ranges[p].1)
            .collect();
        if let Some(&first) = spanned.first() {
            spanned.retain(|&p| owners[p] == owners[first]);
        }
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

/// 因溢出而软折行时，Blink 实际的行尾：断行机会前若是一串空白，行先断在这串空白开头，
/// 再由行尾空白处理决定吞掉多少。
///
/// Blink `ShapingLineBreaker::PreviousBreakOpportunity` 取到断行机会后，若其前一字符是
/// `IsBreakableSpace`（空格、制表符、换行或 `IsOtherSpaceSeparator` 即 U+3000），用
/// `FindNonHangableEnd` 向前跳过整串这类字符，`ShapeLine` 把断点改到这串的开头
/// （`max(start + 1, non_hangable_run_end)`）。随后 `LineBreaker::HandleTrailingSpaces`
/// 从这里接着处理：
/// - 开头是可折叠空格（`ShouldCollapseWhiteSpaces` 且不是 U+3000）：只跳过这一个空格
///   （折叠后只剩一个），其后的 U+3000 留到下一行行首；
/// - 开头是 U+3000 或保留的空白：整串空白与 U+3000 悬挂在本行。
///
/// 所以 `山␠\u{3000}川` 在「山␠\u{3000}」放得下、「川」放不下时断成 `山␠|\u{3000}川`，
/// 而 `空\u{3000}␠\u{3000}青` 整串悬挂、断在「青」前。
fn break_at_non_hangable_run_end(
    items: &[InlineItem],
    buf: &str,
    line_start: usize,
    end: usize,
) -> usize {
    let breakable_space = |item: &InlineItem| {
        item.is_space()
            || (item.is_plain_text()
                && matches!(
                    buf.get(item.buf_start..item.buf_end),
                    Some(" " | "\t" | "\u{3000}")
                ))
    };
    let mut run_start = end;
    while run_start > 0 && breakable_space(&items[run_start - 1]) {
        run_start -= 1;
    }
    let run_start = run_start.max(line_start + 1);
    if run_start < end && items[run_start].is_space() {
        run_start + 1
    } else {
        end
    }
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

/// 浮动相关几何比较的容差（坐标都在 1/64 网格上，只需吸收浮点误差）。
const FLOW_EPS: f64 = 1e-9;

/// 流内条目边框盒顶相对本盒临时原点的位置：清除 / 避让强制的位置，与本盒折叠时贴住
/// 内容顶，否则为当前位置加上待折叠的外边距。
fn entry_rel_y(
    forced: Option<f64>,
    collapses_with_self: bool,
    cursor: f64,
    pending: MarginStrut,
) -> f64 {
    match forced {
        Some(rel) => rel,
        None if collapses_with_self => 0.0,
        None => cursor + pending.value(),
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

#[cfg(test)]
mod glyph_advance_tests {
    use super::distribute_glyph_advances;
    use crate::text::ShapedGlyph;

    fn glyph(cluster_byte: usize, x_advance: f64) -> ShapedGlyph {
        ShapedGlyph {
            glyph_id: 1,
            cluster_byte,
            x_advance,
            y_advance: 0.0,
            x_offset: 0.0,
            y_offset: 0.0,
            synthetic_size: None,
        }
    }

    /// `parts` 为（文本节点, 字素簇），返回每簇分到的前进宽度。
    fn advances(parts: &[(usize, &str)], glyphs: &[ShapedGlyph], rtl: bool) -> Vec<f64> {
        let mut end = 0;
        let ranges: Vec<_> = parts
            .iter()
            .map(|(_, text)| {
                let start = end;
                end += text.len();
                (start, end)
            })
            .collect();
        let owners: Vec<_> = parts.iter().map(|&(owner, _)| owner).collect();
        distribute_glyph_advances(glyphs, &ranges, &owners, rtl, false)
    }

    #[test]
    fn ligature_within_a_text_node_is_shared_evenly() {
        assert_eq!(
            advances(&[(1, "f"), (1, "f"), (1, "i")], &[glyph(0, 30.0)], false),
            [10.0, 10.0, 10.0]
        );
        // 零长的软连字符不占份额。
        assert_eq!(
            advances(&[(1, "f"), (1, ""), (1, "i")], &[glyph(0, 30.0)], false),
            [15.0, 0.0, 15.0]
        );
        assert_eq!(
            advances(&[(1, "စ"), (1, "ာ")], &[glyph(0, 18.0)], false),
            [9.0, 9.0]
        );
    }

    #[test]
    fn advance_stays_in_the_text_node_where_the_glyph_starts() {
        // 高棉文 coeng、缅文介音与独立字素簇的元音、藏文叠字、emoji ZWJ 序列与旗帜。
        for parts in [
            &[(1, "ស"), (2, "្"), (2, "ត្រី")][..],
            &[(1, "က"), (2, "ျွ")],
            &[(1, "စ"), (2, "ာ")],
            &[(1, "ས"), (2, "ྐྱ"), (3, "ོ")],
            &[(1, "👩"), (2, "\u{200d}"), (2, "💻")],
            &[(1, "🇯"), (2, "🇵")],
        ] {
            let got = advances(parts, &[glyph(0, 24.0)], false);
            assert_eq!(got[0], 24.0, "{parts:?}");
            assert!(got[1..].iter().all(|&a| a == 0.0), "{parts:?}: {got:?}");
        }
        // 起始节点内有两簇时，两簇均分，后一节点仍为 0。
        assert_eq!(
            advances(&[(1, "f"), (1, "f"), (2, "i")], &[glyph(0, 30.0)], false),
            [15.0, 15.0, 0.0]
        );
    }

    #[test]
    fn rtl_glyphs_follow_logical_order() {
        // 视觉顺序的字形：后一个字母在前；另一节点里的组合记号不分走底字的宽度。
        assert_eq!(
            advances(
                &[(1, "ب"), (2, "\u{64e}"), (3, "ت")],
                &[glyph(4, 9.0), glyph(0, 7.0)],
                true
            ),
            [7.0, 0.0, 9.0]
        );
    }
}
