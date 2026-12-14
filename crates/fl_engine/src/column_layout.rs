//! 分栏与原生分页的碎片化（CSS Fragmentation 3、CSS Multi-column Layout 1）。
//! 先得到实际行盒和块流，再按合法断点规划各段，最后按段移动。
//! 碎片容器的行内尺寸不随序号变化，跨栏、跨页都无需重做整形。
//!
//! 机制（规范见 docs/pagination.md）：
//! - **断点吸引力与提前断点**：对齐 Blink 的 `BreakAppeal` / `EarlyBreak`。每层碎片化盒记录
//!   同一碎片容器里已经过的最佳断点；自然断点比它差时，把它记为提前断点从头重排（`settle`）。
//!   孤行寡行、兄弟间的避免断开、把已分段兄弟的末尾几行挪到下一栏都由这一个机制处理。
//! - **列平衡**：对齐 Blink `ColumnBalancer`。先只按强制断点切出内容段，把隐式断点分给最高的段
//!   得到初始栏高；放不进给定栏数时逐次加上最小空间缺口（MinimumSpaceShortage）。
//! - **书写模式**：块轴与碎片容器的推进方向由 `Flow` 抽象；竖排分栏沿物理 x 轴断开，
//!   各栏沿行内方向（物理 y 轴）排开。
//! - **`box-decoration-break: clone`**：每段重复块轴两端的边框与内边距，占用碎片容器空间。
//!
//! 碎片化种类做成参数，原生分页（`fragment_pages`）复用同一套规则。
use super::{
    union_rect, ComputedStyle, Direction, Display, FloatSide, LayoutContext, NodeId, NodeKind,
    Rect, WritingMode,
};
use crate::paged::{Page, PageSetup, PageSide};
use crate::style::{BoxDecorationBreak, BreakBetween, FragmentationKind};
use crate::text::ceil_layout_unit;
use std::collections::{BTreeMap, BTreeSet};

/// 空间缺口小于它时视为没有缺口，吸收 1/64 px 网格上的舍入误差。
const EPSILON: f64 = 1e-6;
/// 提前断点重排的次数上限。每次重排都新增一个不同的断点，正常远达不到；仅用于保证终止。
const MAX_REWINDS: usize = 64;
/// 列平衡逐次加高的次数上限。每次至少多放下一个不可分片段；仅用于保证终止。
const MAX_STRETCHES: usize = 128;

#[derive(Default)]
pub(super) struct Tracks {
    pub enabled: bool,
    /// 每个行内格式化上下文的行盒：（行盒块起点相对内容区块起点的逻辑偏移，该行首个绘制项序号），
    /// 末尾再追加一项（内容块终点，绘制项总数）。
    pub lines: BTreeMap<NodeId, Vec<(f64, usize)>>,
    pub fragments: BTreeMap<NodeId, Vec<Rect>>,
    /// 平衡后的栏高（碎片容器的块向尺寸）。排版阶段写入，碎片化阶段按它切栏。
    pub balanced: BTreeMap<NodeId, f64>,
}

impl Tracks {
    /// 隐藏的 details 内容和正交子树试排会撤销临时绘制命令。
    /// 同时撤销对应的行号索引，防止将后续复用这些槽位的字形误当成试排内容。
    pub(super) fn rollback(&mut self, retained: usize) {
        if self.enabled {
            self.lines
                .retain(|_, lines| lines.last().is_some_and(|&(_, end)| end <= retained));
        }
    }
}

/// 碎片化上下文的块流方向：横排向下，`vertical-rl` 向左，`vertical-lr` 向右。
/// 逻辑块坐标沿块流方向递增；`vertical-rl` 取物理右边沿的相反数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flow {
    Down,
    Left,
    Right,
}

impl Flow {
    pub(super) fn of(wm: WritingMode) -> Self {
        match wm {
            WritingMode::HorizontalTb => Self::Down,
            WritingMode::VerticalRl => Self::Left,
            WritingMode::VerticalLr => Self::Right,
        }
    }

    /// 矩形的逻辑块起点。
    pub(super) fn start(self, r: Rect) -> f64 {
        match self {
            Self::Down => r.y,
            Self::Right => r.x,
            Self::Left => -(r.x + r.width),
        }
    }

    /// 矩形的块向尺寸。
    pub(super) fn size(self, r: Rect) -> f64 {
        match self {
            Self::Down => r.height,
            Self::Left | Self::Right => r.width,
        }
    }

    /// 块轴起始侧在 `[上, 右, 下, 左]` 中的下标。
    pub(super) fn start_side(self) -> usize {
        match self {
            Self::Down => 0,
            Self::Left => 1,
            Self::Right => 3,
        }
    }

    /// 块轴结束侧在 `[上, 右, 下, 左]` 中的下标。
    pub(super) fn end_side(self) -> usize {
        match self {
            Self::Down => 2,
            Self::Left => 3,
            Self::Right => 1,
        }
    }

    /// 保留 `r` 的行内范围，把块轴范围换成逻辑区间 `[start, end]`。
    pub(super) fn with_range(self, r: Rect, start: f64, end: f64) -> Rect {
        let size = libm::fmax(end - start, 0.);
        match self {
            Self::Down => Rect {
                y: start,
                height: size,
                ..r
            },
            Self::Right => Rect {
                x: start,
                width: size,
                ..r
            },
            Self::Left => Rect {
                x: -(start + size),
                width: size,
                ..r
            },
        }
    }

    /// 逻辑块轴平移 `d` 对应的物理位移。
    fn block_delta(self, d: f64) -> (f64, f64) {
        match self {
            Self::Down => (0., d),
            Self::Right => (d, 0.),
            Self::Left => (-d, 0.),
        }
    }

    /// 盒在块轴起始侧的边框与内边距之和。
    fn start_inset(self, style: &ComputedStyle) -> f64 {
        let side = self.start_side();
        style.border_width[side] + style.padding[side]
    }

    /// 盒在块轴结束侧的边框与内边距之和。
    fn end_inset(self, style: &ComputedStyle) -> f64 {
        let side = self.end_side();
        style.border_width[side] + style.padding[side]
    }
}

#[derive(Clone, Copy)]
struct Columns {
    /// 碎片容器内容区的逻辑块起点与块向尺寸。
    top: f64,
    height: f64,
    /// 相邻碎片容器之间的物理位移：分栏沿行内轴，分页沿页面推进方向。
    stride: (f64, f64),
    /// 碎片化上下文种类，决定哪些 `break-*` 取值构成强制断点或避免断开。
    kind: FragmentationKind,
    flow: Flow,
    /// 碎片化上下文的书写模式。与它正交的盒不可分。
    wm: WritingMode,
}

impl Columns {
    fn end(self) -> f64 {
        self.top + self.height
    }

    /// `box-decoration-break: clone` 的盒在每段重复块轴两端的边框与内边距，
    /// 其内容在每个碎片容器里可用的块向范围相应缩小。
    fn inset(self, start: f64, end: f64) -> Self {
        Self {
            top: self.top + start,
            height: libm::fmax(self.height - start - end, 0.),
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Offset {
    column: usize,
    dy: f64,
}

impl Offset {
    /// 推进到下一个碎片容器，使源位置 `source` 落在其块起点。
    fn advance(&mut self, source: f64, cols: Columns) {
        self.column += 1;
        self.dy = cols.top - source;
    }

    /// 物理位移：碎片容器序号乘以步长，加上逻辑块轴平移。
    fn delta(self, cols: Columns) -> (f64, f64) {
        let (bx, by) = cols.flow.block_delta(self.dy);
        let n = self.column as f64;
        (n * cols.stride.0 + bx, n * cols.stride.1 + by)
    }
}

/// 断点吸引力（Blink `BreakAppeal`），越大越好。放宽顺序：先孤行寡行，再避免断开。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Appeal {
    ViolatingAvoid,
    ViolatingOrphansWidows,
    Perfect,
}

/// 可选断点：块级兄弟之前（A 类），或段落第 n 个行盒之前（B 类）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BreakAt {
    Before(NodeId),
    Line(NodeId, usize),
}

#[derive(Clone, Copy)]
struct Candidate {
    at: BreakAt,
    appeal: Appeal,
    column: usize,
}

/// 正在碎片化的一层盒。`avoid` 为盒自身的 `break-inside` 在当前上下文要求避免断开：
/// 盒内断点的吸引力在本层内照常比较，交给外层比较时不高于「违反避免断开」。
struct Level {
    avoid: bool,
    best: Option<Candidate>,
}

/// 试排统计，供列平衡使用。
#[derive(Default)]
struct Probe {
    /// 每个碎片容器里内容到达的最远逻辑块位置（相对碎片化根的块起点）。
    extents: Vec<f64>,
    /// 各自然断点处「再多多少空间就能多放下一个片段」的最小值（Blink MinimumSpaceShortage）。
    shortage: Option<f64>,
}

/// 一次碎片化排版的状态。试排（`dry`）只做判断与统计，不移动任何几何。
struct Pass {
    dry: bool,
    /// 是否允许因更好的断点而中止重排。正式排版与放弃回退后的兜底试排都不允许。
    rewindable: bool,
    early: BTreeSet<BreakAt>,
    levels: Vec<Level>,
    rewind: Option<BreakAt>,
    probe: Probe,
    /// 分页时为满足左右页而空出的页序号。
    blanks: Vec<usize>,
    /// 碎片化根的逻辑块起点。
    origin: f64,
    /// 排完后的位置（最后一段所在的碎片容器）。
    end: Offset,
}

impl Pass {
    fn new(dry: bool, rewindable: bool, early: BTreeSet<BreakAt>, origin: f64) -> Self {
        Self {
            dry,
            rewindable,
            early,
            levels: vec![Level {
                avoid: false,
                best: None,
            }],
            rewind: None,
            probe: Probe::default(),
            blanks: Vec::new(),
            origin,
            end: Offset::default(),
        }
    }

    fn aborted(&self) -> bool {
        self.rewind.is_some()
    }

    fn enter(&mut self, avoid: bool) {
        self.levels.push(Level { avoid, best: None });
    }

    /// 离开一层盒：它的最佳断点按 `break-inside` 约束后并入外层（Blink 子盒上报 EarlyBreak）。
    fn leave(&mut self) {
        let Some(level) = self.levels.pop() else {
            return;
        };
        if let Some(mut best) = level.best {
            if level.avoid {
                best.appeal = best.appeal.min(Appeal::ViolatingAvoid);
            }
            self.offer(best.at, best.appeal, best.column);
        }
    }

    /// 登记经过的可选断点。同一碎片容器里吸引力不低于已有者的较后断点胜出。
    fn offer(&mut self, at: BreakAt, appeal: Appeal, column: usize) {
        let Some(level) = self.levels.last_mut() else {
            return;
        };
        if level
            .best
            .is_none_or(|b| b.column != column || appeal >= b.appeal)
        {
            level.best = Some(Candidate { at, appeal, column });
        }
    }

    /// 即将在 `column` 里以吸引力 `appeal` 自然断开：由内向外逐层比较，同一碎片容器里
    /// 已经过更好的断点时返回它（Blink `kNeedsEarlierBreak`）。
    fn earlier(&self, appeal: Appeal, column: usize) -> Option<BreakAt> {
        if !self.rewindable {
            return None;
        }
        let mut appeal = appeal;
        for level in self.levels.iter().rev() {
            if let Some(best) = level.best {
                if best.column == column && best.appeal > appeal {
                    return Some(best.at);
                }
            }
            if level.avoid {
                appeal = appeal.min(Appeal::ViolatingAvoid);
            }
        }
        None
    }

    /// 记录一个自然断点。需要回退到更早的断点时中止本次排版并返回 true。
    fn natural_break(&mut self, appeal: Appeal, column: usize, shortage: Option<f64>) -> bool {
        if let Some(s) = shortage {
            self.note_shortage(s);
        }
        match self.earlier(appeal, column) {
            Some(at) => {
                self.rewind = Some(at);
                true
            }
            None => false,
        }
    }

    fn note_shortage(&mut self, s: f64) {
        if s > EPSILON {
            self.probe.shortage = Some(self.probe.shortage.map_or(s, |o| libm::fmin(o, s)));
        }
    }

    fn note_extent(&mut self, column: usize, bottom: f64) {
        if self.probe.extents.len() <= column {
            self.probe.extents.resize(column + 1, 0.);
        }
        let extent = &mut self.probe.extents[column];
        *extent = libm::fmax(*extent, bottom - self.origin);
    }
}

/// 碎片化根。
#[derive(Clone, Copy)]
enum Root {
    /// 多栏容器的块级子盒。
    Children(NodeId),
    /// 只含行内内容的多栏容器自身的行盒。
    Lines(NodeId),
    /// 整个盒参与碎片化（分页时的根元素）。
    Block(NodeId),
}

/// 行盒之间断点的吸引力：碎片容器里断点前至少 `orphans` 行、断点后至少 `widows` 行才是完美断点。
fn line_appeal(before: usize, after: usize, orphans: usize, widows: usize) -> Appeal {
    if before >= orphans && after >= widows {
        Appeal::Perfect
    } else {
        Appeal::ViolatingOrphansWidows
    }
}

/// Blink `ContentRuns::DistributeImplicitBreaks`：强制断点切出的内容段之外，剩余的隐式断点
/// 逐个分给当前单栏最高的段，返回分配后最高的单栏高度。
fn distribute_implicit_breaks(runs: &[f64], count: usize) -> f64 {
    let mut breaks = vec![0usize; runs.len()];
    let column = |i: usize, breaks: &[usize]| runs[i] / (breaks[i] + 1) as f64;
    for _ in runs.len()..count {
        let mut tallest: Option<usize> = None;
        for i in 0..runs.len() {
            if tallest.is_none_or(|t| column(i, &breaks[..]) > column(t, &breaks[..])) {
                tallest = Some(i);
            }
        }
        match tallest {
            Some(i) => breaks[i] += 1,
            None => break,
        }
    }
    (0..runs.len())
        .map(|i| column(i, &breaks[..]))
        .fold(0., libm::fmax)
}

/// 第 `index` 页（从 0 起）是否为右页。推进方向为 ltr 时首页是右页，rtl 时首页是左页。
fn page_is_right(index: usize, rtl_progression: bool) -> bool {
    (index % 2 == 0) != rtl_progression
}

impl LayoutContext<'_> {
    pub(super) fn fragment_columns(&mut self) {
        if !self.tracks.enabled {
            return;
        }
        for (&id, style) in self.styles {
            if !style.columns.active()
                || !matches!(
                    style.display,
                    Display::Block | Display::ListItem | Display::InlineBlock
                )
            {
                continue;
            }
            let Some(&r) = self.box_rects.get(&id) else {
                continue;
            };
            let flow = Flow::of(style.writing_mode);
            let edge = |i: usize| style.padding[i] + style.border_width[i];
            let (inline_size, block_auto) = match flow {
                Flow::Down => (
                    r.width - edge(1) - edge(3),
                    matches!(style.height, super::LengthOrAuto::Auto),
                ),
                Flow::Left | Flow::Right => (
                    r.height - edge(0) - edge(2),
                    matches!(style.width, super::LengthOrAuto::Auto),
                ),
            };
            let content = flow.size(r) - edge(flow.start_side()) - edge(flow.end_side());
            let height = match self.tracks.balanced.get(&id) {
                Some(&h) => h,
                None if style.columns.sequential() && !block_auto => content,
                None => continue,
            };
            if inline_size <= 0. || height <= 0. {
                continue;
            }
            let top = flow.start(r) + edge(flow.start_side());
            let cols = Self::column_context(style, style.writing_mode, inline_size, top, height);
            // 首个子盒的 break-before 传播到多栏容器本身，在碎片化根上不再生效（§4.1）。
            let root = match self.column_blocks(id) {
                Some(blocks) if blocks.is_empty() => Root::Lines(id),
                Some(_) => Root::Children(id),
                None => continue,
            };
            let settled = self.settle(root, cols);
            self.run_pass(root, cols, false, false, settled.early);
        }
    }

    /// 多栏容器的碎片化上下文：栏宽、栏距与推进方向取自容器样式。
    fn column_context(
        style: &ComputedStyle,
        wm: WritingMode,
        available: f64,
        top: f64,
        height: f64,
    ) -> Columns {
        let width = style.columns.inline_size(available, style.font_size);
        let step = (width + style.columns.gap_size(available, style.font_size))
            * if style.direction == Direction::Rtl {
                -1.
            } else {
                1.
            };
        let flow = Flow::of(wm);
        Columns {
            top,
            height,
            stride: match flow {
                Flow::Down => (step, 0.),
                Flow::Left | Flow::Right => (0., step),
            },
            kind: FragmentationKind::Column,
            flow,
            wm,
        }
    }

    /// 列平衡（CSS Multi-column Layout 1 §7.1，Blink `ColumnBalancer`）。只试排，不移动任何东西。
    /// `available` 为容器内容区的行内尺寸，`top` 为内容区的逻辑块起点，`content_end` 为单栏排版时
    /// 内容（含末子盒外边距）的逻辑块终点，`cap` 为栏高上限（显式块向尺寸或 max 约束）。
    pub(super) fn balance_columns(
        &mut self,
        id: NodeId,
        wm: WritingMode,
        available: f64,
        top: f64,
        content_end: f64,
        cap: f64,
    ) -> f64 {
        let styles = self.styles;
        let style = &styles[&id];
        let single = libm::fmin(libm::fmax(content_end - top, 0.), cap);
        let root = match self.column_blocks(id) {
            Some(blocks) if blocks.is_empty() => Root::Lines(id),
            Some(_) => Root::Children(id),
            // 不能拆开的内容只能整体放在第一栏。
            None => return single,
        };
        let count = style.columns.used_count(available, style.font_size).max(1);
        let mut cols = Self::column_context(style, wm, available, top, f64::INFINITY);
        // 1. 栏高不受限的试排只在强制断点处换栏，得到各内容段（Blink 的初始平衡排版）。
        let initial = self.settle(root, cols);
        let mut runs = initial.probe.extents.clone();
        let last = initial.end.column;
        if runs.len() <= last {
            runs.resize(last + 1, 0.);
        }
        runs[last] = libm::fmax(runs[last], content_end + initial.end.dy - top);
        // 2. 隐式断点分给最高的内容段；栏高至少容下最高的不可分片段。
        let guess = libm::fmax(
            distribute_implicit_breaks(&runs, count),
            self.tallest_unbreakable(root, wm),
        );
        let mut height = libm::fmax(libm::fmin(ceil_layout_unit(guess), cap), 0.);
        // 3. 放不进给定栏数时按最小空间缺口加高，直到放下或不能再加高
        //    （Blink `StretchColumnBlockSize`）。
        for _ in 0..MAX_STRETCHES {
            cols.height = height;
            let pass = self.settle(root, cols);
            if pass.end.column < count {
                break;
            }
            let Some(shortage) = pass.probe.shortage else {
                break;
            };
            let next = libm::fmin(ceil_layout_unit(height + shortage), cap);
            if next <= height {
                break;
            }
            height = next;
        }
        height
    }

    /// 原生分页：根元素是 `FragmentationKind::Page` 的碎片化根，页面区域就是碎片容器。
    /// 第 i 页的页盒位于 i 倍步长处（横排按 `direction`，竖排按块流方向推进）。
    /// 返回各页信息；页边距由调用方在定位完成后整体平移（页面区域在页盒内的偏移）。
    pub(super) fn fragment_pages(
        &mut self,
        root: NodeId,
        wm: WritingMode,
        setup: &PageSetup,
    ) -> Vec<Page> {
        let flow = Flow::of(wm);
        let [area_w, area_h] = setup.area();
        let [box_w, box_h] = setup.size;
        let [mt, _, _, ml] = setup.margin;
        let area = Rect {
            x: 0.,
            y: 0.,
            width: area_w,
            height: area_h,
        };
        let rtl = match flow {
            Flow::Down => self.style(root).direction == Direction::Rtl,
            Flow::Left => true,
            Flow::Right => false,
        };
        let advance = box_w + setup.gap;
        let cols = Columns {
            top: flow.start(area),
            height: flow.size(area),
            stride: (if rtl { -advance } else { advance }, 0.),
            kind: FragmentationKind::Page,
            flow,
            wm,
        };
        // 根元素与传播到视口的书写模式不同（只有 body 竖排）时，根元素自身不可分，只分它的子盒。
        let target = if self.style(root).writing_mode == wm {
            Root::Block(root)
        } else {
            Root::Children(root)
        };
        let settled = self.settle(target, cols);
        let pass = self.run_pass(target, cols, false, false, settled.early);
        (0..=pass.end.column)
            .map(|index| {
                let x = cols.stride.0 * index as f64;
                Page {
                    index,
                    side: if page_is_right(index, rtl) {
                        PageSide::Right
                    } else {
                        PageSide::Left
                    },
                    blank: pass.blanks.contains(&index),
                    page_box: Rect {
                        x,
                        y: 0.,
                        width: box_w,
                        height: box_h,
                    },
                    page_area: Rect {
                        x: x + ml,
                        y: mt,
                        width: area_w,
                        height: area_h,
                    },
                }
            })
            .collect()
    }

    /// 反复试排，直到不再需要回退到更早的断点。返回最后一次完整试排（含提前断点集合与统计）。
    fn settle(&mut self, root: Root, cols: Columns) -> Pass {
        let mut early = BTreeSet::new();
        let mut shortage: Option<f64> = None;
        for _ in 0..MAX_REWINDS {
            let pass = self.run_pass(root, cols, true, true, early.clone());
            if let Some(s) = pass.probe.shortage {
                shortage = Some(shortage.map_or(s, |o| libm::fmin(o, s)));
            }
            match pass.rewind {
                Some(at) if early.insert(at) => {}
                Some(_) => break,
                None => {
                    let mut pass = pass;
                    pass.probe.shortage = shortage;
                    return pass;
                }
            }
        }
        // 回退没有收敛：保留已有的提前断点，不再回退，排出完整结果。
        let mut pass = self.run_pass(root, cols, true, false, early);
        if let Some(s) = shortage {
            pass.note_shortage(s);
        }
        pass
    }

    fn run_pass(
        &mut self,
        root: Root,
        cols: Columns,
        dry: bool,
        rewindable: bool,
        early: BTreeSet<BreakAt>,
    ) -> Pass {
        let mut pass = Pass::new(dry, rewindable, early, cols.top);
        let mut pos = Offset::default();
        match root {
            Root::Children(id) => {
                if let Some(blocks) = self.column_blocks(id) {
                    self.fragment_siblings(&blocks, cols, &mut pos, Appeal::Perfect, &mut pass);
                }
            }
            Root::Lines(id) => {
                self.fragment_lines(id, cols.top, cols, &mut pos, Appeal::Perfect, &mut pass);
            }
            Root::Block(id) => {
                self.fragment_block(id, cols, &mut pos, false, Appeal::Perfect, &mut pass);
            }
        }
        pass.end = pos;
        pass
    }

    // 混合匿名块、浮动及独立格式化上下文不拆开，避免以 DOM 顺序替代实际阅读顺序。
    fn column_blocks(&self, id: NodeId) -> Option<Vec<NodeId>> {
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        let mut blocks = Vec::new();
        let mut inline = false;
        for child in children {
            match &self.dom.node(child).kind {
                NodeKind::Element { .. } if self.style(child).display == Display::None => {}
                NodeKind::Element { .. } if self.style(child).float != FloatSide::None => {
                    return None
                }
                NodeKind::Element { .. } if self.is_block_level(child) => blocks.push(child),
                NodeKind::Element { .. } => inline = true,
                NodeKind::Text(t) if !t.trim().is_empty() => inline = true,
                _ => {}
            }
        }
        if inline && !blocks.is_empty() {
            None
        } else {
            Some(blocks)
        }
    }

    /// 不可在内部断开的盒：嵌套碎片化上下文、与碎片化上下文正交的书写模式、非块容器、网格、
    /// 替换元素与表格。断点值也不跨过它们向上传播。
    fn is_monolithic(&self, id: NodeId, wm: WritingMode) -> bool {
        let style = self.style(id);
        style.columns.active()
            || style.writing_mode != wm
            || !matches!(style.display, Display::Block | Display::ListItem)
            || style.grid.active
            || crate::images::is_replaced(self.dom.tag_name(id))
            || self.dom.tag_name(id) == Some("table")
    }

    /// 盒前方断点的有效取值：首个流内块子盒的 `break-before` 传播到父盒（§4.1），
    /// 与父盒自身的取值按优先级合并，流中较后者（子盒）在平级时胜出。
    fn break_before(&self, id: NodeId, wm: WritingMode) -> BreakBetween {
        let own = self.style(id).columns.before;
        if self.is_monolithic(id, wm) {
            return own;
        }
        match self.column_blocks(id).and_then(|b| b.first().copied()) {
            Some(first) => own.join(self.break_before(first, wm)),
            None => own,
        }
    }

    /// 盒后方断点的有效取值：末个流内块子盒的 `break-after` 传播到父盒，父盒自身的取值在流中更晚。
    fn break_after(&self, id: NodeId, wm: WritingMode) -> BreakBetween {
        let own = self.style(id).columns.after;
        if self.is_monolithic(id, wm) {
            return own;
        }
        match self.column_blocks(id).and_then(|b| b.last().copied()) {
            Some(last) => self.break_after(last, wm).join(own),
            None => own,
        }
    }

    /// 子树内部的兄弟之间是否有强制断点。有则即使整盒放得下也必须逐个子盒排。
    fn has_forced_break(&self, id: NodeId, cols: Columns) -> bool {
        if self.is_monolithic(id, cols.wm) {
            return false;
        }
        let Some(children) = self.column_blocks(id) else {
            return false;
        };
        children.windows(2).any(|w| {
            self.break_after(w[0], cols.wm)
                .join(self.break_before(w[1], cols.wm))
                .forces(cols.kind)
        }) || children.iter().any(|&c| self.has_forced_break(c, cols))
    }

    /// 提前断点 `at` 是否位于 `id` 的子树内部（`Before(id)` 本身在盒外）。
    fn early_within(&self, id: NodeId, at: BreakAt) -> bool {
        let (node, inclusive) = match at {
            BreakAt::Before(n) => (n, false),
            BreakAt::Line(n, _) => (n, true),
        };
        if node == id {
            return inclusive;
        }
        let mut current = self.dom.node(node).parent;
        while let Some(p) = current {
            if p == id {
                return true;
            }
            current = self.dom.node(p).parent;
        }
        false
    }

    /// 盒在逻辑块位置 `y` 起排时，首个不可分片段在当前碎片容器里放不下。
    /// 只做判断，不移动任何东西。
    fn starts_in_next(&self, id: NodeId, y: f64, cols: Columns) -> bool {
        let end = cols.end();
        if y >= end {
            return true;
        }
        let Some(&r) = self.box_rects.get(&id) else {
            return false;
        };
        let flow = cols.flow;
        let size = flow.size(r);
        let style = self.style(id);
        if self.is_monolithic(id, cols.wm) || style.columns.inside.avoids(cols.kind) {
            return y + size > end;
        }
        if y + size <= end {
            return false;
        }
        let Some(children) = self.column_blocks(id) else {
            return false;
        };
        if let Some(&first) = children.first() {
            return match self.box_rects.get(&first) {
                Some(&c) => self.starts_in_next(first, y + flow.start(c) - flow.start(r), cols),
                None => false,
            };
        }
        // 没有行盒也没有块级子盒的盒（如只有高度的空块）整体移动。
        let Some(lines) = self.tracks.lines.get(&id) else {
            return true;
        };
        y + flow.start_inset(style) + lines[1].0 > end
    }

    /// 盒在逻辑块位置 `y` 起排时，第一个越过碎片容器末端的不可分片段超出多少，
    /// 即再多多少空间就能把它放下（Blink `PropagateSpaceShortage`）。
    fn first_overflow(&self, id: NodeId, y: f64, cols: Columns) -> Option<f64> {
        let end = cols.end();
        let &r = self.box_rects.get(&id)?;
        let flow = cols.flow;
        let size = flow.size(r);
        if y + size <= end {
            return None;
        }
        if !self.is_monolithic(id, cols.wm) {
            match self.column_blocks(id) {
                Some(children) if !children.is_empty() => {
                    for &c in &children {
                        let Some(&cr) = self.box_rects.get(&c) else {
                            continue;
                        };
                        let shortage =
                            self.first_overflow(c, y + flow.start(cr) - flow.start(r), cols);
                        if shortage.is_some() {
                            return shortage;
                        }
                    }
                }
                Some(_) => {
                    if let Some(lines) = self.tracks.lines.get(&id) {
                        let text_top = y + flow.start_inset(self.style(id));
                        if let Some(w) = lines.windows(2).find(|w| text_top + w[1].0 > end) {
                            return Some(text_top + w[1].0 - end);
                        }
                    }
                }
                None => {}
            }
        }
        Some(y + size - end)
    }

    /// 最高的不可分片段（Blink 初始平衡排版里的 `TallestUnbreakableBlockSize`）：
    /// 不可分盒取整盒，段落取最高的行盒。
    fn tallest_unbreakable(&self, root: Root, wm: WritingMode) -> f64 {
        match root {
            Root::Children(id) => self
                .column_blocks(id)
                .unwrap_or_default()
                .iter()
                .map(|&c| self.unbreakable_in(c, wm))
                .fold(0., libm::fmax),
            Root::Lines(id) => self.tallest_line(id).unwrap_or(0.),
            Root::Block(id) => self.unbreakable_in(id, wm),
        }
    }

    fn unbreakable_in(&self, id: NodeId, wm: WritingMode) -> f64 {
        let size = self
            .box_rects
            .get(&id)
            .map_or(0., |&r| Flow::of(wm).size(r));
        if self.is_monolithic(id, wm) {
            return size;
        }
        match self.column_blocks(id) {
            None => size,
            Some(children) if !children.is_empty() => children
                .iter()
                .map(|&c| self.unbreakable_in(c, wm))
                .fold(0., libm::fmax),
            Some(_) => self.tallest_line(id).unwrap_or(size),
        }
    }

    fn tallest_line(&self, id: NodeId) -> Option<f64> {
        let lines = self.tracks.lines.get(&id)?;
        Some(
            lines
                .windows(2)
                .map(|w| w[1].0 - w[0].0)
                .fold(0., libm::fmax),
        )
    }

    /// 整块放下的盒内部也有可选断点（Blink 排完子盒后上报其 EarlyBreak）。按出现顺序登记，
    /// 供后面的自然断点回退；不在碎片容器顶部的断点才可用。
    fn offer_inside(&self, id: NodeId, dy: f64, cols: Columns, column: usize, pass: &mut Pass) {
        if self.is_monolithic(id, cols.wm) {
            return;
        }
        let Some(children) = self.column_blocks(id) else {
            return;
        };
        let Some(&r) = self.box_rects.get(&id) else {
            return;
        };
        let style = self.style(id);
        let flow = cols.flow;
        pass.enter(style.columns.inside.avoids(cols.kind));
        if children.is_empty() {
            if let Some(lines) = self.tracks.lines.get(&id) {
                let count = lines.len() - 1;
                let text_top = flow.start(r) + flow.start_inset(style) + dy;
                let (orphans, widows) = (style.orphans as usize, style.widows as usize);
                for (k, &(offset, _)) in lines.iter().enumerate().take(count).skip(1) {
                    if text_top + offset > cols.top {
                        let appeal = line_appeal(k, count - k, orphans, widows);
                        pass.offer(BreakAt::Line(id, k), appeal, column);
                    }
                }
            }
        } else {
            let mut prev: Option<NodeId> = None;
            for &child in &children {
                if let (Some(p), Some(&c)) = (prev, self.box_rects.get(&child)) {
                    let junction = self
                        .break_after(p, cols.wm)
                        .join(self.break_before(child, cols.wm));
                    if flow.start(c) + dy > cols.top {
                        let appeal = if junction.avoids(cols.kind) {
                            Appeal::ViolatingAvoid
                        } else {
                            Appeal::Perfect
                        };
                        pass.offer(BreakAt::Before(child), appeal, column);
                    }
                }
                prev = Some(child);
                self.offer_inside(child, dy, cols, column, pass);
            }
        }
        pass.leave();
    }

    /// 依次排一组块级兄弟，处理兄弟之间的 A 类断点（§4.1、§4.4）。
    /// `entry` 是首个兄弟之前断点的吸引力：在首个子盒之前断开等于在父盒之前断开。
    fn fragment_siblings(
        &mut self,
        children: &[NodeId],
        cols: Columns,
        pos: &mut Offset,
        entry: Appeal,
        pass: &mut Pass,
    ) {
        let mut prev: Option<NodeId> = None;
        for (index, &child) in children.iter().enumerate() {
            if pass.aborted() {
                return;
            }
            let junction = prev.map_or(BreakBetween::Auto, |p| {
                self.break_after(p, cols.wm)
                    .join(self.break_before(child, cols.wm))
            });
            prev = Some(child);
            let Some(&r) = self.box_rects.get(&child) else {
                continue;
            };
            let forced = index > 0 && junction.forces(cols.kind);
            let appeal = if index == 0 {
                entry
            } else if junction.avoids(cols.kind) {
                Appeal::ViolatingAvoid
            } else {
                Appeal::Perfect
            };
            if forced {
                if cols.kind == FragmentationKind::Page {
                    Self::skip_to_page_side(junction, cols, pos, pass);
                }
            } else if index > 0 && cols.flow.start(r) + pos.dy > cols.top {
                pass.offer(BreakAt::Before(child), appeal, pos.column);
            }
            self.fragment_block(child, cols, pos, forced, appeal, pass);
        }
    }

    /// 左右页（css-page-3 §3.3）：强制断点要求的那一侧与下一页不符时，先空出一页。
    fn skip_to_page_side(junction: BreakBetween, cols: Columns, pos: &mut Offset, pass: &mut Pass) {
        let rtl = cols.stride.0 < 0.;
        let Some(right) = junction.page_side(rtl) else {
            return;
        };
        let next = pos.column + 1;
        if page_is_right(next, rtl) != right {
            pass.blanks.push(next);
            pos.column += 1;
        }
    }

    /// 排一个块级盒。`forced` 表示它前面是强制断点，`entry` 是它前面断点的吸引力。
    fn fragment_block(
        &mut self,
        id: NodeId,
        cols: Columns,
        pos: &mut Offset,
        forced: bool,
        entry: Appeal,
        pass: &mut Pass,
    ) {
        let Some(&r) = self.box_rects.get(&id) else {
            return;
        };
        let styles = self.styles;
        let style = &styles[&id];
        let flow = cols.flow;
        let (start, size) = (flow.start(r), flow.size(r));
        let atom = self.is_monolithic(id, cols.wm);
        let avoid = style.columns.inside.avoids(cols.kind);
        let end = cols.end();
        let mut y = start + pos.dy;
        if forced {
            // §5.2：强制断点之前的外边距截断，之后的外边距保留。
            pos.advance(start - style.margin[flow.start_side()], cols);
            y = start + pos.dy;
        } else if y > cols.top {
            let early = pass.early.contains(&BreakAt::Before(id));
            let fits = y + size <= end;
            if early || (!fits && (avoid || atom || self.starts_in_next(id, y, cols))) {
                if !early {
                    // 首段放不下：这是在本盒之前的自然断点。
                    let shortage = self.first_overflow(id, y, cols);
                    if pass.natural_break(entry, pos.column, shortage) {
                        return;
                    }
                }
                // 移到下一个碎片容器；avoid 盒若独占一个碎片容器仍放不下，允许在内部断开。
                pos.advance(start, cols);
                y = cols.top;
            }
        }
        let split = !atom
            && (y + size > end
                || self.has_forced_break(id, cols)
                || pass.early.iter().any(|&at| self.early_within(id, at)));
        let children = if split { self.column_blocks(id) } else { None };
        let Some(children) = children else {
            if !atom {
                self.offer_inside(id, pos.dy, cols, pos.column, pass);
            }
            pass.note_extent(pos.column, y + size);
            if !pass.dry {
                self.move_column_box(id, *pos, cols);
            }
            return;
        };
        if children.is_empty() && !self.tracks.lines.contains_key(&id) {
            // 没有行盒也没有块级子盒：只能整体放置（不在顶部时已在上面移到下一个碎片容器）。
            pass.note_extent(pos.column, y + size);
            if !pass.dry {
                self.move_column_box(id, *pos, cols);
            }
            return;
        }
        // clone 的盒在每段重复块轴两端的边框与内边距，内容可用范围缩小（§5.4）。
        let inner = if style.columns.decoration == BoxDecorationBreak::Clone {
            cols.inset(flow.start_inset(style), flow.end_inset(style))
        } else {
            cols
        };
        let mut first = *pos;
        pass.enter(avoid);
        if children.is_empty() {
            let text_top = start + flow.start_inset(style);
            first = self.fragment_lines(id, text_top, inner, pos, entry, pass);
        } else {
            self.fragment_siblings(&children, inner, pos, entry, pass);
        }
        pass.leave();
        if pass.aborted() {
            return;
        }
        let bottom = start + size + pos.dy;
        pass.note_extent(pos.column, bottom);
        if pass.dry {
            return;
        }
        // 断开的盒在中间各段延伸到碎片容器末端（slice 与 clone 相同；clone 的边框画在段的两端）。
        let mut fragments = Vec::new();
        for index in first.column..=pos.column {
            let top = if index == first.column {
                start + first.dy
            } else {
                cols.top
            };
            let bottom = if index == pos.column { bottom } else { end };
            let rect = flow.with_range(r, top, bottom);
            let n = index as f64;
            fragments.push(Rect {
                x: rect.x + cols.stride.0 * n,
                y: rect.y + cols.stride.1 * n,
                ..rect
            });
        }
        self.box_rects
            .insert(id, fragments.iter().copied().reduce(union_rect).unwrap());
        if fragments.len() > 1 {
            self.tracks.fragments.insert(id, fragments);
        }
    }

    fn move_column_box(&mut self, id: NodeId, pos: Offset, cols: Columns) {
        let (dx, dy) = pos.delta(cols);
        if dx != 0. {
            self.shift_subtree_x(id, dx);
        }
        if dy != 0. {
            self.shift_subtree_y(id, dy);
        }
    }

    /// 按行盒断开段落（B 类断点）。返回首行所在的位置。
    fn fragment_lines(
        &mut self,
        id: NodeId,
        top: f64,
        cols: Columns,
        pos: &mut Offset,
        entry: Appeal,
        pass: &mut Pass,
    ) -> Offset {
        let lines = if pass.dry {
            self.tracks.lines.get(&id).cloned()
        } else {
            self.tracks.lines.remove(&id)
        };
        let Some(lines) = lines else {
            return *pos;
        };
        let count = lines.len() - 1;
        let style = self.style(id);
        let (orphans, widows) = (style.orphans as usize, style.widows as usize);
        let end = cols.end();
        let mut start = 0;
        let mut shifts: Vec<Offset> = Vec::with_capacity(count);
        while start < count {
            if pass.aborted() {
                return *pos;
            }
            let mut stop = start;
            let mut early = false;
            while stop < count && top + lines[stop + 1].0 + pos.dy <= end {
                stop += 1;
                if stop < count {
                    let at = BreakAt::Line(id, stop);
                    if pass.early.contains(&at) {
                        early = true;
                        break;
                    }
                    let appeal = line_appeal(stop - start, count - stop, orphans, widows);
                    pass.offer(at, appeal, pos.column);
                }
            }
            if stop < count && !early {
                let shortage = top + lines[stop + 1].0 + pos.dy - end;
                if stop == start {
                    if top + lines[start].0 + pos.dy > cols.top {
                        // 一行也放不下且不在碎片容器顶部：等于在本盒之前断开。
                        if pass.natural_break(entry, pos.column, Some(shortage)) {
                            return *pos;
                        }
                        pos.advance(top + lines[start].0, cols);
                        continue;
                    }
                    // 碎片容器顶部至少放一行，保证推进。
                    pass.note_shortage(shortage);
                    stop = start + 1;
                } else {
                    let appeal = line_appeal(stop - start, count - stop, orphans, widows);
                    if pass.natural_break(appeal, pos.column, Some(shortage)) {
                        return *pos;
                    }
                }
            }
            pass.note_extent(pos.column, top + lines[stop].0 + pos.dy);
            if !pass.dry {
                let (dx, dy) = pos.delta(cols);
                self.display_items
                    .translate_lines(lines[start].1..lines[stop].1, dx, dy);
            }
            shifts.resize(stop, *pos);
            start = stop;
            if start < count {
                pos.advance(top + lines[start].0, cols);
            }
        }
        if shifts.is_empty() {
            return *pos;
        }
        if !pass.dry {
            let shift_at = |y: f64| {
                let i = lines
                    .partition_point(|(v, _)| top + v <= y)
                    .saturating_sub(1)
                    .min(count - 1);
                shifts[i]
            };
            self.move_inline_fragments(id, cols, &shift_at);
        }
        shifts[0]
    }

    fn move_inline_fragments(&mut self, id: NodeId, cols: Columns, shift: &impl Fn(f64) -> Offset) {
        let flow = cols.flow;
        let middle = move |r: Rect| flow.start(r) + flow.size(r) / 2.;
        for child in self.dom.node(id).children.clone() {
            if self.is_out_of_flow(child) {
                continue;
            }
            match self.dom.node(child).kind {
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get_mut(&child) {
                        for rect in tc.rects.iter_mut().flatten() {
                            let (dx, dy) = shift(middle(*rect)).delta(cols);
                            rect.x += dx;
                            rect.y += dy;
                        }
                    }
                }
                NodeKind::Element { .. } => {
                    if let Some(r) = self.box_rects.get(&child).copied() {
                        let pos = shift(middle(r));
                        if matches!(
                            self.style(child).display,
                            Display::InlineBlock | Display::InlineFlex
                        ) {
                            self.move_column_box(child, pos, cols);
                            continue;
                        }
                        // 跨行的行内盒可以落在不同的栏，不能整盒跟随中线所在的栏。
                        if let Some(parts) = self.tracks.fragments.get_mut(&child) {
                            for part in parts {
                                let (dx, dy) = shift(middle(*part)).delta(cols);
                                part.x += dx;
                                part.y += dy;
                            }
                        }
                        let (dx, dy) = pos.delta(cols);
                        self.box_rects.insert(
                            child,
                            Rect {
                                x: r.x + dx,
                                y: r.y + dy,
                                ..r
                            },
                        );
                    }
                    self.move_inline_fragments(child, cols, shift);
                }
                _ => {}
            }
        }
    }
}
