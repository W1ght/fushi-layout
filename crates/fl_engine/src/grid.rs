//! 网格布局（CSS Grid 1 / 2；对照 Blink `GridLayoutAlgorithm`）：
//! 1. 由模板、`grid-template-areas`、auto 重复次数建立显式网格（§7）；
//! 2. 放置项目、建立隐式网格（[`place`]，§8）；auto-fit 折叠空的重复轨道；
//! 3. 行内轴（列）按项目的 min/max-content 贡献求轨道尺寸（[`track`]，§12）；
//! 4. 以列宽排版项目，得到块轴贡献后求行尺寸；
//! 5. `justify/align-content` 分配剩余空间，`justify/align-self` 在网格区域内对齐，
//!    `baseline` 在同一行内共享基线；
//! 6. subgrid：子网格把子项目的贡献并入父网格的轨道，再按父网格的轨道排版；
//! 7. 竖排网格容器：行内轴为物理竖直方向，块轴（行）沿 `vertical-rl / lr` 推进。
#[path = "grid_place.rs"]
mod place;
#[path = "grid_track.rs"]
mod track;

use super::{
    floor_layout_unit, snap_layout_unit, ComputedStyle, Direction, FlexItem, FlexItemKind,
    LayoutContext, LengthOrAuto, MinSize, NodeId, NodeKind, WritingMode,
};
use crate::style::grid_style::{
    Breadth, ContentAlign, Placement, SelfAlign, TrackList, TrackSize,
};
use crate::style::LengthPercentage;
use place::{AxisLines, ItemSpec, Placed};
use track::{Contribution, Input, Sizing, Space, TrackFn};

/// 父网格交给子网格（subgrid）的信息，按子网格节点登记在排版上下文里。
#[derive(Clone, Debug, Default)]
pub(super) struct Subgrid {
    /// 子网格在父网格中跨越的列数 / 行数；`None` 表示该轴不是 subgrid。
    pub column_span: Option<usize>,
    pub row_span: Option<usize>,
    /// 父网格已求得的轨道尺寸（首尾轨道已扣除子网格自身的外边距、边框和内边距）。
    pub columns: Option<Vec<f64>>,
    pub rows: Option<Vec<f64>>,
    pub column_gap: f64,
    pub row_gap: f64,
    /// 行 subgrid 第一遍排版后写回的行贡献：`(起始行, 结束行, 外边距盒块尺寸)`，
    /// 已计入子网格自身在首尾行的外边距、边框和内边距。
    pub reported_rows: Vec<(usize, usize, f64)>,
}

/// 一个轴放置后的轨道定义。
struct Axis {
    tracks: Vec<TrackFn>,
    collapsed: Vec<bool>,
}

struct Setup {
    placed: Placed,
    columns: Axis,
    rows: Axis,
}

/// 一个轴的显式网格模板。
struct Template {
    tracks: Vec<TrackSize>,
    names: Vec<Vec<String>>,
    repeat: Option<(usize, usize, bool)>,
}

fn breadth_px(b: Breadth, base: Option<f64>) -> Option<f64> {
    match b {
        Breadth::Px(v) => Some(v),
        Breadth::Percent(p) => base.map(|b| p * b),
        _ => None,
    }
}

/// 百分比按本轴确定尺寸解析；尺寸不确定时，百分比轨道按 auto 处理（§7.2.1）。
fn track_fn(t: &TrackSize, base: Option<f64>) -> TrackFn {
    let conv = |b: Breadth| match b {
        Breadth::Px(_) | Breadth::Percent(_) => {
            breadth_px(b, base).map_or(Sizing::Auto, |v| Sizing::Fixed(v.max(0.)))
        }
        Breadth::Fr(f) => Sizing::Flex(f),
        Breadth::Auto => Sizing::Auto,
        Breadth::MinContent => Sizing::MinContent,
        Breadth::MaxContent => Sizing::MaxContent,
    };
    let min = match conv(t.min) {
        // 弹性下限不合法，按 auto 处理。
        Sizing::Flex(_) => Sizing::Auto,
        other => other,
    };
    TrackFn {
        min,
        max: conv(t.max),
        // `fit-content(%)` 在不确定尺寸下等同 max-content。
        fit: t.fit.and_then(|b| breadth_px(b, base)),
    }
}

/// 隐式轨道按 `grid-auto-*` 模式循环取尺寸：显式网格之后正向取，之前反向取（§7.6）。
fn implicit_track(auto: &[TrackSize], distance: isize) -> TrackSize {
    if auto.is_empty() {
        return TrackSize::AUTO;
    }
    let len = auto.len() as isize;
    let i = if distance >= 0 {
        distance % len
    } else {
        (len - ((-distance) % len)) % len
    };
    auto[i as usize]
}

/// §7.2.3.2 auto 重复次数：每条轨道取确定的上限（否则下限），间距计入。
fn repeat_count(list: &TrackList, space: Option<f64>, min: Option<f64>, gap: f64) -> usize {
    let Some((fixed, body)) = list.repeat_parts() else {
        return 0;
    };
    let basis = space.or(min);
    let size = |t: &TrackSize| -> f64 {
        let max = breadth_px(t.max, basis);
        let min = breadth_px(t.min, basis);
        match (min, max) {
            (Some(a), Some(b)) => b.max(a),
            (None, Some(b)) => b,
            (Some(a), None) => a,
            (None, None) => 0.,
        }
    };
    let fixed_sum: f64 = fixed.iter().map(size).sum();
    let body_sum: f64 = body.iter().map(size).sum();
    let total = |reps: usize| -> f64 {
        let n = fixed.len() + reps * body.len();
        fixed_sum + body_sum * reps as f64 + gap * n.saturating_sub(1) as f64
    };
    let cap = (1000 / body.len().max(1)).max(1);
    if body_sum + gap * body.len() as f64 <= 0. {
        return 1;
    }
    if let Some(space) = space {
        let mut reps = 1;
        while reps < cap && total(reps + 1) <= space {
            reps += 1;
        }
        reps
    } else if let Some(min) = min {
        let mut reps = 1;
        while reps < cap && total(reps) < min {
            reps += 1;
        }
        reps
    } else {
        1
    }
}

fn template(
    list: &TrackList,
    reps: usize,
    area_tracks: usize,
    auto: &[TrackSize],
    area_lines: &[(usize, String)],
    subgrid_span: Option<usize>,
) -> Template {
    let mut t = if let Some(span) = subgrid_span {
        // 子网格本轴的显式网格就是父网格里跨越的轨道；线名来自 `subgrid [名字]*`。
        let mut names = list.subgrid.clone().unwrap_or_default();
        names.resize(span + 1, Vec::new());
        Template {
            tracks: vec![TrackSize::AUTO; span],
            names,
            repeat: None,
        }
    } else {
        let e = list.expand(reps);
        Template {
            tracks: e.tracks,
            names: e.names,
            repeat: e.repeat,
        }
    };
    if subgrid_span.is_none() {
        // 区域比模板大时，多出的显式轨道按 grid-auto-* 取尺寸。
        let explicit = t.tracks.len();
        while t.tracks.len() < area_tracks {
            let k = (t.tracks.len() - explicit) as isize;
            t.tracks.push(implicit_track(auto, k));
            t.names.push(Vec::new());
        }
    }
    for (line, name) in area_lines {
        if let Some(names) = t.names.get_mut(*line) {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    t
}

/// 内容分布对齐：返回（起点偏移，相邻轨道之间追加的空间）。
fn content_offsets(align: ContentAlign, free: f64, count: usize, rtl: bool) -> (f64, f64) {
    let n = count as f64;
    // 居中是 LayoutUnit 的有符号整数除法，奇数个最小单位时余数留在末端。
    let center = (free * 32.).trunc() / 64.;
    let align = match align {
        ContentAlign::Left if rtl => ContentAlign::End,
        ContentAlign::Right if !rtl => ContentAlign::End,
        ContentAlign::Left | ContentAlign::Right => ContentAlign::Start,
        a => a,
    };
    match align {
        ContentAlign::Normal | ContentAlign::Stretch | ContentAlign::Start => (0., 0.),
        ContentAlign::End => (free, 0.),
        ContentAlign::Center => (center, 0.),
        ContentAlign::SpaceBetween => {
            if free <= 0. || count < 2 {
                (0., 0.)
            } else {
                (0., free / (n - 1.))
            }
        }
        ContentAlign::SpaceAround => {
            if free <= 0. || count == 0 {
                (center, 0.)
            } else {
                (free / n / 2., free / n)
            }
        }
        ContentAlign::SpaceEvenly => {
            if free <= 0. || count == 0 {
                (center, 0.)
            } else {
                (free / (n + 1.), free / (n + 1.))
            }
        }
        ContentAlign::Left | ContentAlign::Right => (0., 0.),
    }
}

/// 各轨道起止位置（相对内容盒行内 / 块起点）。折叠轨道不占位，两侧间距合并为一个。
fn track_positions(
    sizes: &[f64],
    collapsed: &[bool],
    gap: f64,
    space: f64,
    align: ContentAlign,
    rtl: bool,
) -> (Vec<f64>, Vec<f64>) {
    let visible = (0..sizes.len())
        .filter(|&i| !collapsed.get(i).copied().unwrap_or(false))
        .count();
    let used = sizes.iter().sum::<f64>() + gap * visible.saturating_sub(1) as f64;
    let (offset, extra) = content_offsets(align, space - used, visible, rtl);
    let mut starts = Vec::with_capacity(sizes.len());
    let mut ends = Vec::with_capacity(sizes.len());
    let mut pos = offset;
    let mut first = true;
    for (i, &s) in sizes.iter().enumerate() {
        if collapsed.get(i).copied().unwrap_or(false) {
            starts.push(pos);
            ends.push(pos);
            continue;
        }
        if !first {
            pos += gap + extra;
        }
        first = false;
        starts.push(snap_layout_unit(pos));
        pos += s;
        ends.push(snap_layout_unit(pos));
    }
    (starts, ends)
}

fn stretches(a: ContentAlign) -> bool {
    matches!(a, ContentAlign::Normal | ContentAlign::Stretch)
}

/// 自身对齐在区域内的物理偏移（从区域的物理起边量起）。`reversed` 表示逻辑起点在物理终边。
fn self_offset(align: SelfAlign, free: f64, reversed: bool, physical_lr: bool) -> f64 {
    // left / right 只在物理水平轴上有意义，其余轴按 start 处理。
    match align {
        SelfAlign::Left if physical_lr => return 0.,
        SelfAlign::Right if physical_lr => return free,
        _ => {}
    }
    let logical = match align {
        SelfAlign::End | SelfAlign::LastBaseline => free,
        SelfAlign::Center => floor_layout_unit(free / 2.),
        _ => 0.,
    };
    if reversed {
        free - logical
    } else {
        logical
    }
}

fn spans_auto_min(tracks: &[TrackFn], span: (usize, usize)) -> bool {
    tracks
        .get(span.0..span.1)
        .is_some_and(|t| t.iter().any(|t| t.min == Sizing::Auto))
}

/// 只跨固定上限轨道时，基于内容的最小尺寸不超过这些轨道（含间距）之和（§6.6）。
fn fixed_cap(tracks: &[TrackFn], span: (usize, usize), gap: f64) -> Option<f64> {
    let spanned = tracks.get(span.0..span.1)?;
    let mut sum = gap * spanned.len().saturating_sub(1) as f64;
    for t in spanned {
        match t.max {
            Sizing::Fixed(v) => sum += v,
            _ => return None,
        }
    }
    Some(sum)
}

/// subgrid 把父网格轨道交给子网格时，首尾轨道扣除子网格在该侧的外边距、边框和内边距。
fn inset_tracks(sizes: &[f64], start: f64, end: f64) -> Vec<f64> {
    let mut out = sizes.to_vec();
    if let Some(first) = out.first_mut() {
        *first = (*first - start).max(0.);
    }
    if let Some(last) = out.last_mut() {
        *last = (*last - end).max(0.);
    }
    out
}

impl LayoutContext<'_> {
    /// 网格容器的（列间距，行间距）。百分比按内容盒对应轴解析，不确定时按 0。
    fn grid_gaps(&self, style: &ComputedStyle, inline: Option<f64>, block: Option<f64>) -> (f64, f64) {
        let resolve = |raw: &Option<LengthPercentage>, fallback: f64, base: Option<f64>| match raw {
            None | Some(LengthPercentage::Px(_)) => fallback,
            Some(lp) => floor_layout_unit(lp.resolve(base).max(0.)),
        };
        // column-gap 沿行内轴、row-gap 沿块轴（竖排时分别是物理竖直与水平）。
        (
            resolve(&style.grid.column_gap, style.gap, inline),
            resolve(&style.grid.row_gap, style.row_gap, block),
        )
    }

    fn grid_placement(&self, item: &FlexItem) -> Placement {
        match item.kind {
            FlexItemKind::Element(c) => self.style(c).grid.placement.clone(),
            FlexItemKind::Anonymous(_) => Placement::default(),
        }
    }

    /// 项目是否在列 / 行上作为 subgrid 参与本网格。正交书写模式的子网格不沿用父轨道。
    fn grid_subgrid_axes(&self, container: &ComputedStyle, item: &FlexItem) -> (bool, bool) {
        let FlexItemKind::Element(c) = item.kind else {
            return (false, false);
        };
        let s = self.style(c);
        if !s.grid.active || s.writing_mode != container.writing_mode {
            return (false, false);
        }
        (s.grid.columns.subgrid.is_some(), s.grid.rows.subgrid.is_some())
    }

    /// 显式网格、放置与轨道定义。`inline` / `block` 为两轴的确定内容尺寸。
    #[allow(clippy::too_many_arguments)]
    fn grid_setup(
        &self,
        style: &ComputedStyle,
        items: &[FlexItem],
        inline: Option<f64>,
        block: Option<f64>,
        block_limit: Option<f64>,
        gaps: (f64, f64),
        sub: Option<&Subgrid>,
    ) -> Setup {
        let g = &style.grid;
        let col_span = sub.and_then(|s| s.column_span);
        let row_span = sub.and_then(|s| s.row_span);
        let col_reps = repeat_count(&g.columns, inline, None, gaps.0);
        let row_reps = repeat_count(&g.rows, block.or(block_limit), None, gaps.1);
        let mut col_lines = Vec::new();
        let mut row_lines = Vec::new();
        if let Some(a) = &g.areas {
            for (name, [r0, r1, c0, c1]) in &a.named {
                row_lines.push((*r0, format!("{name}-start")));
                row_lines.push((*r1, format!("{name}-end")));
                col_lines.push((*c0, format!("{name}-start")));
                col_lines.push((*c1, format!("{name}-end")));
            }
        }
        let area_rows = g.areas.as_ref().map_or(0, |a| a.rows);
        let area_cols = g.areas.as_ref().map_or(0, |a| a.columns);
        let cols = template(
            &g.columns,
            col_reps,
            area_cols,
            &g.auto_columns,
            &col_lines,
            col_span,
        );
        let rows = template(&g.rows, row_reps, area_rows, &g.auto_rows, &row_lines, row_span);
        let placements: Vec<Placement> = items.iter().map(|it| self.grid_placement(it)).collect();
        let hints: Vec<(Option<u32>, Option<u32>)> = items
            .iter()
            .map(|it| {
                let (sc, sr) = self.grid_subgrid_axes(style, it);
                let FlexItemKind::Element(c) = it.kind else {
                    return (None, None);
                };
                let s = &self.style(c).grid;
                let hint = |list: &TrackList| {
                    list.subgrid
                        .as_ref()
                        .map(|n| n.len().saturating_sub(1).max(1) as u32)
                };
                (
                    if sc { hint(&s.columns) } else { None },
                    if sr { hint(&s.rows) } else { None },
                )
            })
            .collect();
        let specs: Vec<ItemSpec> = placements
            .iter()
            .zip(&hints)
            .map(|(p, h)| ItemSpec {
                column: (&p.column_start, &p.column_end),
                row: (&p.row_start, &p.row_end),
                column_hint: h.0,
                row_hint: h.1,
            })
            .collect();
        let mut placed = place::place(
            &AxisLines {
                count: cols.tracks.len(),
                names: &cols.names,
            },
            &AxisLines {
                count: rows.tracks.len(),
                names: &rows.names,
            },
            &specs,
            g.flow_column,
            g.dense,
        );
        // subgrid 轴不能产生隐式轨道：项目夹回子网格跨越的轨道内。
        let clamp = |spans: &mut [(usize, usize)], offset: usize, n: usize| {
            for s in spans.iter_mut() {
                let a = (s.0 as isize - offset as isize).clamp(0, n as isize - 1) as usize;
                let b = (s.1 as isize - offset as isize).clamp(a as isize + 1, n as isize) as usize;
                *s = (a, b);
            }
        };
        if let Some(n) = col_span.filter(|&n| n > 0) {
            clamp(&mut placed.columns, placed.column_offset, n);
            placed.column_count = n;
            placed.column_offset = 0;
        }
        if let Some(n) = row_span.filter(|&n| n > 0) {
            clamp(&mut placed.rows, placed.row_offset, n);
            placed.row_count = n;
            placed.row_offset = 0;
        }
        let axis = |t: &Template, count: usize, offset: usize, auto: &[TrackSize], base: Option<f64>, spans: &[(usize, usize)]| {
            let mut tracks = Vec::with_capacity(count);
            let mut collapsed = vec![false; count];
            for k in 0..count {
                let e = k as isize - offset as isize;
                let size = if e >= 0 && (e as usize) < t.tracks.len() {
                    t.tracks[e as usize]
                } else if e >= 0 {
                    implicit_track(auto, e - t.tracks.len() as isize)
                } else {
                    implicit_track(auto, e)
                };
                tracks.push(track_fn(&size, base));
            }
            // auto-fit：没有项目的重复轨道折叠为 0（§7.2.3.2）。
            if let Some((first, len, true)) = t.repeat {
                for k in first + offset..(first + len + offset).min(count) {
                    if !spans.iter().any(|&(a, b)| a <= k && k < b) {
                        collapsed[k] = true;
                        tracks[k] = TrackFn::ZERO;
                    }
                }
            }
            Axis { tracks, collapsed }
        };
        let columns = axis(
            &cols,
            placed.column_count,
            placed.column_offset,
            &g.auto_columns,
            inline,
            &placed.columns,
        );
        let rows = axis(
            &rows,
            placed.row_count,
            placed.row_offset,
            &g.auto_rows,
            block,
            &placed.rows,
        );
        Setup {
            placed,
            columns,
            rows,
        }
    }

    /// 行内轴（列）贡献。`vertical` 表示网格容器竖排，行内轴为物理竖直方向。
    fn grid_inline_contributions(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &[FlexItem],
        setup: &Setup,
        gap: f64,
        vertical: bool,
    ) -> Vec<Contribution> {
        let mut out = Vec::with_capacity(items.len());
        for (k, item) in items.iter().enumerate() {
            let span = setup.placed.columns[k];
            if let FlexItemKind::Element(c) = item.kind {
                if self.grid_subgrid_axes(style, item).0 {
                    self.grid_subgrid_inline_contributions(c, span, gap, vertical, &mut out);
                    continue;
                }
            }
            let auto_min = spans_auto_min(&setup.columns.tracks, span);
            let cap = fixed_cap(&setup.columns.tracks, span, gap);
            let (mn, mx, minimum) = match &item.kind {
                FlexItemKind::Anonymous(nodes) => {
                    let nodes = nodes.clone();
                    let (mn, mx) = if vertical {
                        (0., 0.)
                    } else {
                        self.inline_intrinsic(id, &nodes)
                    };
                    (mn, mx, if auto_min { mn } else { 0. })
                }
                FlexItemKind::Element(c) => {
                    let c = *c;
                    let cs = self.style(c).clone();
                    let (mbp, pb, (mn, mx)) = if vertical {
                        let pb = cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2];
                        (cs.margin[0] + cs.margin[2] + pb, pb, self.grid_vertical_inline_contribution(c))
                    } else {
                        let pb = cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3];
                        (cs.margin[1] + cs.margin[3] + pb, pb, self.outer_intrinsic_contribution(c))
                    };
                    let (pref, min_size) = if vertical {
                        (cs.height, cs.min_height)
                    } else {
                        (cs.width, cs.min_width)
                    };
                    // §6.6 最小贡献：首选尺寸确定时取最小内容贡献；否则以使用的最小尺寸为首选尺寸。
                    let minimum = if matches!(pref, LengthOrAuto::Px(_)) {
                        mn
                    } else if !matches!(min_size, MinSize::Auto) {
                        self.resolve_min_size_content(min_size, None, pb, cs.box_sizing, Some((mn - mbp, mx - mbp)))
                            .unwrap_or(0.)
                            + mbp
                    } else if auto_min && !cs.overflow_scroll_or_clip {
                        cap.map_or(mn, |cap| mn.min(cap.max(mbp)))
                    } else {
                        mbp
                    };
                    (mn, mx, minimum)
                }
            };
            out.push(Contribution {
                start: span.0,
                end: span.1,
                min_content: mn,
                max_content: mx,
                minimum,
            });
        }
        out
    }

    /// 子网格的子项目按父网格轨道贡献尺寸；首尾轨道计入子网格自身的外边距、边框和内边距。
    fn grid_subgrid_inline_contributions(
        &mut self,
        sub: NodeId,
        span: (usize, usize),
        gap: f64,
        vertical: bool,
        out: &mut Vec<Contribution>,
    ) {
        let ss = self.style(sub).clone();
        let n = span.1 - span.0;
        let raw = self.dom.node(sub).children.clone();
        let flat = self.flatten_display_contents_readonly(&raw);
        let kids = self.flex_items_from_flat(&flat);
        let entry = Subgrid {
            column_span: Some(n),
            column_gap: gap,
            ..Subgrid::default()
        };
        let gaps = (gap, self.grid_gaps(&ss, None, None).1);
        let setup = self.grid_setup(&ss, &kids, None, None, None, gaps, Some(&entry));
        let kid_contrib = self.grid_inline_contributions(sub, &ss, &kids, &setup, gap, vertical);
        let rtl = ss.direction == Direction::Rtl;
        let side = |i: usize| ss.margin[i] + ss.border_width[i] + ss.padding[i];
        let (start, end) = if vertical {
            if rtl {
                (side(2), side(0))
            } else {
                (side(0), side(2))
            }
        } else if rtl {
            (side(1), side(3))
        } else {
            (side(3), side(1))
        };
        for mut c in kid_contrib {
            let mut extra = 0.;
            if c.start == 0 {
                extra += start;
            }
            if c.end >= n {
                extra += end;
            }
            c.min_content += extra;
            c.max_content += extra;
            c.minimum += extra;
            c.start = (c.start + span.0).min(span.1 - 1);
            c.end = (c.end + span.0).clamp(c.start + 1, span.1);
            out.push(c);
        }
    }

    /// 网格项目的自身对齐（已把 auto 换成容器的 *-items，把 normal 换成 stretch / start）。
    fn grid_self_align(&self, container: &ComputedStyle, item: &FlexItem, inline_axis: bool) -> SelfAlign {
        let (own, replaced) = match item.kind {
            FlexItemKind::Element(c) => {
                let s = &self.style(c).grid;
                (
                    if inline_axis { s.justify_self } else { s.align_self },
                    crate::images::is_replaced(self.dom.tag_name(c)),
                )
            }
            FlexItemKind::Anonymous(_) => (SelfAlign::Auto, false),
        };
        let v = match own {
            SelfAlign::Auto if inline_axis => container.grid.justify_items,
            SelfAlign::Auto => container.grid.align_items,
            other => other,
        };
        match v {
            // 有固有宽高比的替换元素，normal 按 start 处理（Blink `ItemAlignment`）。
            SelfAlign::Normal | SelfAlign::Auto if replaced => SelfAlign::Start,
            SelfAlign::Normal | SelfAlign::Auto => SelfAlign::Stretch,
            other => other,
        }
    }

    /// 横排网格：项目在网格区域内的内容宽度与相对区域物理左边的外边距盒偏移。
    fn grid_item_inline(
        &mut self,
        container: &ComputedStyle,
        item: &FlexItem,
        area_w: f64,
    ) -> (f64, f64) {
        let FlexItemKind::Element(c) = item.kind else {
            return (area_w, 0.);
        };
        let rtl = container.direction == Direction::Rtl;
        let cs = self.style(c).clone();
        let (m, ma, hp, _) = self.flex_item_mbp(item);
        let align = self.grid_self_align(container, item, true);
        let mut size = if let Some(px) = self.resolve_length_raw(cs.width, Some(area_w)) {
            Self::to_content_size(px, hp, cs.box_sizing)
        } else if align == SelfAlign::Stretch && !ma[1] && !ma[3] {
            (area_w - m[1] - m[3] - hp).max(0.)
        } else {
            // fit-content：min(max-content, max(min-content, 区域))。
            let (mn, mx) = self.outer_intrinsic_contribution(c);
            (mx.min(mn.max(area_w)) - m[1] - m[3] - hp).max(0.)
        };
        size = self.clamp_content_width(size, &cs, area_w, hp);
        let free = area_w - size - hp - m[1] - m[3];
        let left = if ma[1] && ma[3] {
            free.max(0.) / 2.
        } else if ma[3] {
            free.max(0.)
        } else if ma[1] {
            0.
        } else {
            self_offset(align, free, rtl, true)
        };
        (size, left)
    }

    /// 横排网格容器的布局入口。返回（内容高度，首行基线相对内容盒顶的距离）。
    pub(super) fn layout_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &mut [FlexItem],
        origin: (f64, f64),
        available: f64,
        height: Option<f64>,
    ) -> (f64, Option<f64>) {
        let (x, y) = origin;
        let rtl = style.direction == Direction::Rtl;
        let sub = self.grid_subgrid.get(&id).cloned();
        let (mut col_gap, mut row_gap) = self.grid_gaps(style, Some(available), height);
        if let Some(s) = &sub {
            if s.column_span.is_some() {
                col_gap = s.column_gap;
            }
            if s.row_span.is_some() {
                row_gap = s.row_gap;
            }
        }
        let vp = style.padding[0] + style.padding[2] + style.border_width[0] + style.border_width[2];
        let block_limit = self.resolve_max_size_content(style.max_height, None, vp, style.box_sizing, None);
        let setup = self.grid_setup(
            style,
            items,
            Some(available),
            height,
            block_limit,
            (col_gap, row_gap),
            sub.as_ref(),
        );
        let n = items.len();

        // ---- 列（行内轴）
        let inherited_cols = sub
            .as_ref()
            .and_then(|s| s.columns.clone())
            .filter(|c| c.len() == setup.columns.tracks.len());
        let widths = match inherited_cols {
            Some(w) => w,
            None => {
                let contrib = self.grid_inline_contributions(id, style, items, &setup, col_gap, false);
                track::size_tracks(&Input {
                    tracks: &setup.columns.tracks,
                    items: &contrib,
                    gap: col_gap,
                    collapsed: &setup.columns.collapsed,
                    space: Space::Definite(available),
                    stretch: stretches(style.grid.justify_content),
                })
            }
        };
        let (col_start, col_end) = track_positions(
            &widths,
            &setup.columns.collapsed,
            col_gap,
            available,
            style.grid.justify_content,
            rtl,
        );

        // ---- 以列宽排版项目
        let mut pos_x = Vec::with_capacity(n);
        for (k, item) in items.iter_mut().enumerate() {
            let (c0, c1) = setup.placed.columns[k];
            let a0 = col_start.get(c0).copied().unwrap_or(0.);
            let a1 = col_end.get(c1.saturating_sub(1)).copied().unwrap_or(a0);
            let area_w = (a1 - a0).max(0.);
            let area_left = if rtl { x + available - a1 } else { x + a0 };
            let (sub_cols, sub_rows) = self.grid_subgrid_axes(style, item);
            if let (FlexItemKind::Element(c), true) = (&item.kind, sub_cols || sub_rows) {
                let cs = self.style(*c).clone();
                let side = |i: usize| cs.margin[i] + cs.border_width[i] + cs.padding[i];
                let (s, e) = if rtl { (side(1), side(3)) } else { (side(3), side(1)) };
                let (r0, r1) = setup.placed.rows[k];
                let entry = Subgrid {
                    column_span: sub_cols.then_some(c1 - c0),
                    row_span: sub_rows.then_some(r1 - r0),
                    columns: sub_cols.then(|| inset_tracks(&widths[c0..c1], s, e)),
                    rows: None,
                    column_gap: col_gap,
                    row_gap,
                    reported_rows: Vec::new(),
                };
                self.grid_subgrid.insert(*c, entry);
            }
            let (cw, left) = self.grid_item_inline(style, item, area_w);
            let ix = snap_layout_unit(area_left + left);
            pos_x.push(ix);
            let first = self.display_items.len();
            let (h, base) = self.layout_flex_item_at(id, item, ix, y, cw);
            item.paint_range = first..self.display_items.len();
            item.border_cross = h;
            item.target = cw;
            item.baseline = base;
        }

        // ---- 行（块轴）贡献，含基线对齐的补偿
        let aligns: Vec<SelfAlign> = items
            .iter()
            .map(|it| self.grid_self_align(style, it, false))
            .collect();
        let rows_n = setup.rows.tracks.len();
        let mut max_ascent = vec![0f64; rows_n];
        let ascent = |this: &Self, it: &FlexItem| -> f64 {
            let (m, _, _, _) = this.flex_item_mbp(it);
            m[0] + it.baseline.unwrap_or(it.border_cross)
        };
        for (k, it) in items.iter().enumerate() {
            let (r0, r1) = setup.placed.rows[k];
            if aligns[k] == SelfAlign::Baseline && r1 == r0 + 1 && r0 < rows_n {
                max_ascent[r0] = max_ascent[r0].max(ascent(self, it));
            }
        }
        let mut row_contrib = Vec::with_capacity(n);
        for (k, it) in items.iter().enumerate() {
            let (r0, r1) = setup.placed.rows[k];
            if let (FlexItemKind::Element(c), true) = (&it.kind, self.grid_subgrid_axes(style, it).1) {
                let reported = self
                    .grid_subgrid
                    .get(c)
                    .map(|s| s.reported_rows.clone())
                    .unwrap_or_default();
                for (a, b, h) in reported {
                    let start = (r0 + a).min(r1 - 1);
                    row_contrib.push(Contribution {
                        start,
                        end: (r0 + b).clamp(start + 1, r1),
                        min_content: h,
                        max_content: h,
                        minimum: h,
                    });
                }
                continue;
            }
            let (m, _, _, vp_item) = self.flex_item_mbp(it);
            let mut outer = it.border_cross + m[0] + m[2];
            let mut minimum = match it.kind {
                FlexItemKind::Element(c) => {
                    let cs = self.style(c);
                    if !matches!(cs.min_height, MinSize::Auto) {
                        self.resolve_min_size_content(cs.min_height, None, vp_item, cs.box_sizing, None)
                            .unwrap_or(0.)
                            + vp_item
                            + m[0]
                            + m[2]
                    } else if cs.overflow_scroll_or_clip
                        || !spans_auto_min(&setup.rows.tracks, (r0, r1))
                    {
                        vp_item + m[0] + m[2]
                    } else {
                        outer
                    }
                }
                FlexItemKind::Anonymous(_) => outer,
            };
            if aligns[k] == SelfAlign::Baseline && r1 == r0 + 1 && r0 < rows_n {
                let shim = max_ascent[r0] - ascent(self, it);
                outer += shim;
                minimum += shim;
            }
            row_contrib.push(Contribution {
                start: r0,
                end: r1,
                min_content: outer,
                max_content: outer,
                minimum,
            });
        }
        // 第一遍排版的行 subgrid：把行贡献写回父网格。
        if let Some(s) = sub.as_ref().filter(|s| s.row_span.is_some() && s.rows.is_none()) {
            let span = s.row_span.unwrap_or(0);
            let top = style.margin[0] + style.border_width[0] + style.padding[0];
            let bottom = style.margin[2] + style.border_width[2] + style.padding[2];
            let reported: Vec<(usize, usize, f64)> = row_contrib
                .iter()
                .map(|c| {
                    let mut h = c.max_content;
                    if c.start == 0 {
                        h += top;
                    }
                    if c.end >= span {
                        h += bottom;
                    }
                    (c.start, c.end, h)
                })
                .collect();
            if let Some(entry) = self.grid_subgrid.get_mut(&id) {
                entry.reported_rows = reported;
            }
        }
        let inherited_rows = sub
            .as_ref()
            .and_then(|s| s.rows.clone())
            .filter(|r| r.len() == rows_n);
        let heights = match inherited_rows {
            Some(h) => h,
            None => track::size_tracks(&Input {
                tracks: &setup.rows.tracks,
                items: &row_contrib,
                gap: row_gap,
                collapsed: &setup.rows.collapsed,
                space: height.map_or(Space::Indefinite, Space::Definite),
                stretch: stretches(style.grid.align_content),
            }),
        };
        let visible_rows = setup.rows.collapsed.iter().filter(|c| !**c).count();
        let natural = heights.iter().sum::<f64>() + row_gap * visible_rows.saturating_sub(1) as f64;
        let (row_start, row_end) = track_positions(
            &heights,
            &setup.rows.collapsed,
            row_gap,
            height.unwrap_or(natural),
            style.grid.align_content,
            false,
        );

        // ---- 块轴对齐、拉伸与行 subgrid 的第二遍排版
        let mut tops = vec![0f64; n];
        for (k, item) in items.iter_mut().enumerate() {
            let (r0, r1) = setup.placed.rows[k];
            let a0 = row_start.get(r0).copied().unwrap_or(0.);
            let a1 = row_end.get(r1.saturating_sub(1)).copied().unwrap_or(a0);
            let area_h = (a1 - a0).max(0.);
            let (m, ma, _, vp_item) = self.flex_item_mbp(item);
            let rem = area_h - m[0] - m[2] - item.border_cross;
            let align = aligns[k];
            let delta = if ma[0] && ma[2] {
                rem / 2.
            } else if ma[0] {
                rem
            } else if ma[2] {
                0.
            } else {
                match align {
                    SelfAlign::Baseline if r1 == r0 + 1 && r0 < rows_n => {
                        max_ascent[r0] - ascent(self, item)
                    }
                    other => self_offset(other, rem, false, false),
                }
            };
            if let FlexItemKind::Element(c) = item.kind {
                let cs = self.style(c).clone();
                let row_sub = self.grid_subgrid_axes(style, item).1;
                let stretch = !ma[0]
                    && !ma[2]
                    && align == SelfAlign::Stretch
                    && matches!(cs.height, LengthOrAuto::Auto)
                    && !crate::images::is_replaced(self.dom.tag_name(c));
                if row_sub {
                    let side = |i: usize| cs.margin[i] + cs.border_width[i] + cs.padding[i];
                    let rows = inset_tracks(&heights[r0..r1], side(0), side(2));
                    if let Some(entry) = self.grid_subgrid.get_mut(&c) {
                        entry.rows = Some(rows);
                    }
                }
                if row_sub || (stretch && rem > 0.) {
                    let target = self.clamp_content_height((area_h - m[0] - m[2] - vp_item).max(0.), &cs, None, vp_item);
                    let needs_relayout = row_sub
                        || self.dom.tag_name(c) == Some("button")
                        || cs.grid.active
                        || matches!(cs.display, super::Display::Flex | super::Display::InlineFlex);
                    if needs_relayout {
                        self.display_items.discard(item.paint_range.clone());
                        self.height_override.insert(c, target);
                        let first = self.display_items.len();
                        let dy = snap_layout_unit(a0);
                        let (h, base) =
                            self.layout_flex_item_at(id, item, pos_x[k], y + dy, item.target);
                        self.height_override.remove(&c);
                        item.paint_range = first..self.display_items.len();
                        item.border_cross = h;
                        item.baseline = base;
                        tops[k] = dy;
                        continue;
                    }
                    if let Some(rect) = self.box_rects.get_mut(&c) {
                        rect.height = snap_layout_unit(target + vp_item);
                    }
                    item.border_cross = snap_layout_unit(target + vp_item);
                }
            }
            let dy = snap_layout_unit(a0 + delta);
            if dy != 0. {
                self.shift_nodes_y(&item.nodes(), dy);
            }
            tops[k] = dy;
        }
        for it in items.iter() {
            if let FlexItemKind::Element(c) = it.kind {
                if self.grid_subgrid_axes(style, it) != (false, false) {
                    self.grid_subgrid.remove(&c);
                }
            }
        }

        // ---- 首行基线（§10.?：首行有基线对齐项目时取共享基线，否则取网格序第一个项目）
        let first_row: Vec<usize> = (0..n).filter(|&k| setup.placed.rows[k].0 == 0).collect();
        let first = if let Some(&k) = first_row
            .iter()
            .find(|&&k| aligns[k] == SelfAlign::Baseline && setup.placed.rows[k].1 == 1)
        {
            Some(tops[k] - (max_ascent[0] - ascent(self, &items[k])) + max_ascent[0])
        } else {
            first_row
                .iter()
                .min_by_key(|&&k| (setup.placed.columns[k].0, k))
                .map(|&k| tops[k] + ascent(self, &items[k]))
        };
        (natural, first)
    }

    /// 横排网格容器内容区的 (min-content, max-content) 宽度。
    pub(super) fn intrinsic_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        children: &[NodeId],
    ) -> (f64, f64) {
        let items = self.flex_items_from_flat(children);
        self.grid_intrinsic_inline(id, style, &items, false)
    }

    fn grid_intrinsic_inline(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &[FlexItem],
        vertical: bool,
    ) -> (f64, f64) {
        let (col_gap, row_gap) = self.grid_gaps(style, None, None);
        let setup = self.grid_setup(style, items, None, None, None, (col_gap, row_gap), None);
        let contrib = self.grid_inline_contributions(id, style, items, &setup, col_gap, vertical);
        let visible = setup.columns.collapsed.iter().filter(|c| !**c).count();
        let gaps = col_gap * visible.saturating_sub(1) as f64;
        let size = |space: Space| -> f64 {
            track::size_tracks(&Input {
                tracks: &setup.columns.tracks,
                items: &contrib,
                gap: col_gap,
                collapsed: &setup.columns.collapsed,
                space,
                stretch: false,
            })
            .iter()
            .sum::<f64>()
                + gaps
        };
        let min = size(Space::MinContent);
        let max = size(Space::MaxContent);
        (min, max.max(min))
    }

    // ------------------------------------------------------------ 竖排网格

    /// 竖排网格目前只处理元素项目；含匿名文本项目时沿用竖排块布局。
    pub(super) fn grid_vertical_supported(&self, id: NodeId) -> bool {
        let flat = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        !flat.iter().any(|&n| match &self.dom.node(n).kind {
            NodeKind::Text(t) => t
                .chars()
                .any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')),
            _ => false,
        })
    }

    /// 竖排网格项目在容器行内轴（物理竖直）上的外边距盒 (min, max) 贡献。
    fn grid_vertical_inline_contribution(&mut self, c: NodeId) -> (f64, f64) {
        let cs = self.style(c).clone();
        let vp = cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2];
        let margins = cs.margin[0] + cs.margin[2];
        if cs.writing_mode.is_vertical() {
            let (mut mn, mut mx) = match self.resolve_length_raw(cs.height, None) {
                Some(v) => {
                    let h = Self::to_content_size(v, vp, cs.box_sizing);
                    (h, h)
                }
                None => self.vertical_intrinsic_heights(c),
            };
            if let Some(max) = self.resolve_max_size_content(cs.max_height, None, vp, cs.box_sizing, None) {
                mn = mn.min(max);
                mx = mx.min(max);
            }
            if let Some(min) = self.resolve_min_size_content(cs.min_height, None, vp, cs.box_sizing, None) {
                mn = mn.max(min);
                mx = mx.max(min);
            }
            (mn + vp + margins, mx + vp + margins)
        } else {
            // 正交的横排项目：其块尺寸（高度）就是在本网格行内轴上的贡献，试排一次后撤销绘制。
            let first = self.display_items.len();
            let _ = self.layout_orthogonal_horizontal_block(c, 0., 0., &cs);
            let end = self.display_items.len();
            self.display_items.discard(first..end);
            let h = self.box_rects.get(&c).map_or(0., |r| r.height);
            (h + margins, h + margins)
        }
    }

    /// 竖排网格容器内容区的 (min-content, max-content) 行内尺寸（物理高度）。
    pub(super) fn vertical_intrinsic_grid(&mut self, id: NodeId, style: &ComputedStyle) -> (f64, f64) {
        let flat = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        let items = self.flex_items_from_flat(&flat);
        self.grid_intrinsic_inline(id, style, &items, true)
    }

    /// 竖排网格容器：在给定内容盒行内尺寸（物理高度）下排版，返回自然块尺寸（物理宽度）。
    /// 项目先排在 x = 0，行尺寸确定后再平移到所在行。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_vertical_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        content_x: f64,
        content_y: f64,
        inline: f64,
        explicit_block: Option<f64>,
    ) -> f64 {
        let lr = style.writing_mode == WritingMode::VerticalLr;
        let rtl = style.direction == Direction::Rtl;
        let children = self.dom.node(id).children.clone();
        let mut items = self.flex_items(&children);
        let (col_gap, row_gap) = self.grid_gaps(style, Some(inline), explicit_block);
        let hp = style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let block_limit = self.resolve_max_size_content(style.max_width, None, hp, style.box_sizing, None);
        let setup = self.grid_setup(
            style,
            &items,
            Some(inline),
            explicit_block,
            block_limit,
            (col_gap, row_gap),
            None,
        );
        let n = items.len();
        let contrib = self.grid_inline_contributions(id, style, &items, &setup, col_gap, true);
        let sizes = track::size_tracks(&Input {
            tracks: &setup.columns.tracks,
            items: &contrib,
            gap: col_gap,
            collapsed: &setup.columns.collapsed,
            space: Space::Definite(inline),
            stretch: stretches(style.grid.justify_content),
        });
        let (col_start, col_end) = track_positions(
            &sizes,
            &setup.columns.collapsed,
            col_gap,
            inline,
            style.grid.justify_content,
            false,
        );
        // ---- 行内轴：项目排在 x = 0，物理纵向就位。
        let mut widths = vec![0f64; n];
        let mut tops = vec![0f64; n];
        let mut area_hs = vec![0f64; n];
        for (k, item) in items.iter_mut().enumerate() {
            let FlexItemKind::Element(c) = item.kind else {
                continue;
            };
            let (c0, c1) = setup.placed.columns[k];
            let a0 = col_start.get(c0).copied().unwrap_or(0.);
            let a1 = col_end.get(c1.saturating_sub(1)).copied().unwrap_or(a0);
            let area_h = (a1 - a0).max(0.);
            let area_top = if rtl { content_y + inline - a1 } else { content_y + a0 };
            let cs = self.style(c).clone();
            let (m, ma, _, vp) = self.flex_item_mbp(item);
            let align = self.grid_self_align(style, item, true);
            let mut h = if let Some(px) = self.resolve_length_raw(cs.height, Some(area_h)) {
                Self::to_content_size(px, vp, cs.box_sizing)
            } else if align == SelfAlign::Stretch && !ma[0] && !ma[2] {
                (area_h - m[0] - m[2] - vp).max(0.)
            } else {
                let (mn, mx) = self.grid_vertical_inline_contribution(c);
                (mx.min(mn.max(area_h)) - m[0] - m[2] - vp).max(0.)
            };
            h = self.clamp_content_height(h, &cs, Some(area_h), vp);
            let free = area_h - h - vp - m[0] - m[2];
            let top = if ma[0] && ma[2] {
                free.max(0.) / 2.
            } else if ma[0] {
                free.max(0.)
            } else if ma[2] {
                0.
            } else {
                self_offset(align, free, rtl, false)
            };
            let item_top = snap_layout_unit(area_top + top);
            tops[k] = item_top;
            area_hs[k] = area_h;
            let first = self.display_items.len();
            let w = self.grid_layout_vertical_item(c, &cs, item_top, area_h, h, style.writing_mode);
            item.paint_range = first..self.display_items.len();
            item.target = h;
            widths[k] = w;
        }
        // ---- 块轴（物理水平）：行尺寸。
        let aligns: Vec<SelfAlign> = items
            .iter()
            .map(|it| self.grid_self_align(style, it, false))
            .collect();
        let mut row_contrib = Vec::with_capacity(n);
        for (k, it) in items.iter().enumerate() {
            let FlexItemKind::Element(c) = it.kind else {
                continue;
            };
            let (r0, r1) = setup.placed.rows[k];
            let cs = self.style(c);
            let outer = widths[k] + cs.margin[1] + cs.margin[3];
            let hp_item = cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3];
            let minimum = if !matches!(cs.min_width, MinSize::Auto) {
                self.resolve_min_size_content(cs.min_width, None, hp_item, cs.box_sizing, None)
                    .unwrap_or(0.)
                    + hp_item
                    + cs.margin[1]
                    + cs.margin[3]
            } else if cs.overflow_scroll_or_clip || !spans_auto_min(&setup.rows.tracks, (r0, r1)) {
                hp_item + cs.margin[1] + cs.margin[3]
            } else {
                outer
            };
            row_contrib.push(Contribution {
                start: r0,
                end: r1,
                min_content: outer,
                max_content: outer,
                minimum,
            });
        }
        let row_sizes = track::size_tracks(&Input {
            tracks: &setup.rows.tracks,
            items: &row_contrib,
            gap: row_gap,
            collapsed: &setup.rows.collapsed,
            space: explicit_block.map_or(Space::Indefinite, Space::Definite),
            stretch: stretches(style.grid.align_content),
        });
        let visible = setup.rows.collapsed.iter().filter(|c| !**c).count();
        let natural = row_sizes.iter().sum::<f64>() + row_gap * visible.saturating_sub(1) as f64;
        let total = explicit_block.unwrap_or(natural);
        let (row_start, row_end) = track_positions(
            &row_sizes,
            &setup.rows.collapsed,
            row_gap,
            total,
            style.grid.align_content,
            false,
        );
        // ---- 块轴对齐、拉伸并平移到所在行。
        for (k, item) in items.iter_mut().enumerate() {
            let FlexItemKind::Element(c) = item.kind else {
                continue;
            };
            let (r0, r1) = setup.placed.rows[k];
            let b0 = row_start.get(r0).copied().unwrap_or(0.);
            let b1 = row_end.get(r1.saturating_sub(1)).copied().unwrap_or(b0);
            let area_w = (b1 - b0).max(0.);
            let area_left = if lr {
                content_x + b0
            } else {
                content_x + total - b1
            };
            let cs = self.style(c).clone();
            let (m, ma, hp_item, _) = self.flex_item_mbp(item);
            let mut w = widths[k];
            let stretch = aligns[k] == SelfAlign::Stretch
                && !ma[1]
                && !ma[3]
                && matches!(cs.width, LengthOrAuto::Auto)
                && cs.writing_mode.is_vertical()
                && !crate::images::is_replaced(self.dom.tag_name(c));
            if stretch && area_w - m[1] - m[3] > w {
                let target = self.clamp_content_width((area_w - m[1] - m[3] - hp_item).max(0.), &cs, area_w, hp_item);
                self.display_items.discard(item.paint_range.clone());
                self.width_override.insert(c, target);
                let first = self.display_items.len();
                w = self.grid_layout_vertical_item(
                    c,
                    &cs,
                    tops[k],
                    area_hs[k],
                    item.target,
                    style.writing_mode,
                );
                self.width_override.remove(&c);
                item.paint_range = first..self.display_items.len();
            }
            let free = area_w - w - m[1] - m[3];
            let (start_auto, end_auto) = if lr { (ma[3], ma[1]) } else { (ma[1], ma[3]) };
            let logical = if start_auto && end_auto {
                free.max(0.) / 2.
            } else if start_auto {
                free.max(0.)
            } else if end_auto {
                0.
            } else {
                match aligns[k] {
                    SelfAlign::End | SelfAlign::LastBaseline => free,
                    SelfAlign::Center => floor_layout_unit(free / 2.),
                    _ => 0.,
                }
            };
            // 块起点在 rl 的右侧、lr 的左侧。
            let left_off = if lr { logical } else { free - logical };
            let target_x = snap_layout_unit(area_left + left_off + m[3]);
            let current = self.box_rects.get(&c).map_or(0., |r| r.x);
            if (target_x - current).abs() > 1e-9 {
                self.shift_subtree_x(c, target_x - current);
            }
        }
        natural
    }

    /// 以给定内容高度排一个竖排网格项目（外边距盒顶在 `top`），返回边框盒宽度。
    fn grid_layout_vertical_item(
        &mut self,
        c: NodeId,
        cs: &ComputedStyle,
        top: f64,
        area_h: f64,
        content_h: f64,
        wm: WritingMode,
    ) -> f64 {
        if cs.writing_mode.is_vertical() {
            // 网格项目建立独立格式化上下文：按 BFC 根排版，外边距自行加上。
            self.layout_vertical_block(c, 0., top + cs.margin[0], area_h, true, false, Some(content_h), wm)
                .border_width
        } else {
            self.layout_vertical_block(c, 0., top, area_h, true, false, None, wm)
                .border_width
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implicit_tracks_cycle_in_both_directions() {
        let a = TrackSize {
            min: Breadth::Px(1.),
            max: Breadth::Px(1.),
            fit: None,
        };
        let b = TrackSize {
            min: Breadth::Px(2.),
            max: Breadth::Px(2.),
            fit: None,
        };
        let auto = [a, b];
        assert_eq!(implicit_track(&auto, 0), a);
        assert_eq!(implicit_track(&auto, 3), b);
        assert_eq!(implicit_track(&auto, -1), b);
        assert_eq!(implicit_track(&auto, -2), a);
    }

    #[test]
    fn content_distribution_offsets() {
        assert_eq!(content_offsets(ContentAlign::SpaceBetween, 30., 4, false), (0., 10.));
        assert_eq!(content_offsets(ContentAlign::Left, 30., 4, true), (30., 0.));
        assert_eq!(content_offsets(ContentAlign::Center, 1. / 64., 1, false), (0., 0.));
    }

    #[test]
    fn auto_fill_counts_gaps() {
        let ctx = crate::css_math::LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 800.,
            viewport_h: 600.,
            percent_base: None,
        };
        let list = crate::style::grid_style::parse_track_list("repeat(auto-fill, 100px)", ctx).unwrap();
        // 3×100 + 2×10 = 320 ≤ 330，4 条需要 430。
        assert_eq!(repeat_count(&list, Some(330.), None, 10.), 3);
        assert_eq!(repeat_count(&list, None, None, 10.), 1);
        assert_eq!(repeat_count(&list, None, Some(250.), 10.), 3);
    }
}
