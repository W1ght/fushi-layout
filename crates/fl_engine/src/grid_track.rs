//! 网格轨道尺寸算法（CSS Grid §12；Blink `GridTrackSizingAlgorithm`）：
//! 1. 初始化基础尺寸与增长上限（§12.4）；
//! 2. 解析固有轨道尺寸（§12.5）：单跨项目 → 按跨度递增的多跨项目（五个子步骤）→
//!    跨越弹性轨道的项目（按 fr 比例只增长弹性轨道）；额外空间按 §12.5.1 分配；
//! 3. 最大化轨道（§12.6）；
//! 4. 扩展弹性轨道（§12.7），确定空间时沿用 Blink 以 1/64 px、单精度逐轨累计余数的取整；
//! 5. 拉伸 auto 轨道（§12.8）。
//!
//! 纯函数：输入是轨道尺寸函数与各项目的外边距盒贡献，输出各轨道的最终尺寸。
use super::{floor_layout_unit, snap_layout_unit};

/// 已解析百分比的尺寸函数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Sizing {
    Fixed(f64),
    Auto,
    MinContent,
    MaxContent,
    Flex(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TrackFn {
    pub min: Sizing,
    pub max: Sizing,
    /// `fit-content()` 的上限（已解析为 px）。
    pub fit: Option<f64>,
}

impl TrackFn {
    pub(super) const ZERO: Self = Self {
        min: Sizing::Fixed(0.),
        max: Sizing::Fixed(0.),
        fit: None,
    };

    fn intrinsic_min(&self) -> bool {
        matches!(
            self.min,
            Sizing::Auto | Sizing::MinContent | Sizing::MaxContent
        )
    }

    fn intrinsic_max(&self) -> bool {
        matches!(
            self.max,
            Sizing::Auto | Sizing::MinContent | Sizing::MaxContent
        )
    }

    fn max_content_max(&self) -> bool {
        matches!(self.max, Sizing::Auto | Sizing::MaxContent)
    }

    pub(super) fn flex(&self) -> Option<f64> {
        match self.max {
            Sizing::Flex(f) => Some(f),
            _ => None,
        }
    }
}

/// 一个项目在本轴上的外边距盒贡献，跨越 `start..end` 条轨道。
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Contribution {
    pub start: usize,
    pub end: usize,
    pub min_content: f64,
    pub max_content: f64,
    /// §6.6 最小贡献（自动最小尺寸或显式 min-* 对应的外边距盒尺寸）。
    pub minimum: f64,
}

/// 本轴可用空间。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Space {
    /// 确定的内容盒尺寸。
    Definite(f64),
    /// 容器在最小内容约束下求固有尺寸。
    MinContent,
    /// 容器在最大内容约束下求固有尺寸。
    MaxContent,
    /// 不确定（例如 auto 高度的行轴）：最大化与 fr 按最大内容处理。
    Indefinite,
}

pub(super) struct Input<'a> {
    pub tracks: &'a [TrackFn],
    pub items: &'a [Contribution],
    pub gap: f64,
    /// auto-fit 折叠的空轨道：尺寸为 0，两侧间距合并。
    pub collapsed: &'a [bool],
    pub space: Space,
    /// `justify/align-content` 为 normal 或 stretch：拉伸 auto 轨道。
    pub stretch: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Base,
    Growth,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Minimum,
    MinContent,
    MaxContent,
}

struct State<'a> {
    input: &'a Input<'a>,
    base: Vec<f64>,
    growth: Vec<f64>,
    infinitely_growable: Vec<bool>,
}

const EPS: f64 = 1e-9;

impl State<'_> {
    fn visible(&self, c: &Contribution) -> Vec<usize> {
        (c.start..c.end.min(self.base.len()))
            .filter(|&i| !self.input.collapsed.get(i).copied().unwrap_or(false))
            .collect()
    }

    fn gaps_in(&self, span: &[usize]) -> f64 {
        self.input.gap * span.len().saturating_sub(1) as f64
    }

    fn constrained(&self) -> bool {
        matches!(self.input.space, Space::MinContent | Space::MaxContent)
    }

    fn amount(&self, c: &Contribution, kind: Kind) -> f64 {
        match kind {
            // §12.5：容器处于最小 / 最大内容约束时，auto 下限改用（受限的）最小内容贡献。
            Kind::Minimum if self.constrained() => c.min_content.max(c.minimum),
            Kind::Minimum => c.minimum,
            Kind::MinContent => c.min_content,
            Kind::MaxContent => c.max_content,
        }
    }

    fn affected_size(&self, i: usize, target: Target) -> f64 {
        match target {
            Target::Base => self.base[i],
            Target::Growth if self.growth[i].is_finite() => self.growth[i],
            Target::Growth => self.base[i],
        }
    }

    fn limit(&self, i: usize, target: Target) -> f64 {
        match target {
            Target::Base => {
                let mut l = self.growth[i];
                if let Some(fit) = self.input.tracks[i].fit {
                    l = l.min(fit.max(self.base[i]));
                }
                l
            }
            Target::Growth if self.infinitely_growable[i] => f64::INFINITY,
            Target::Growth => self.growth[i],
        }
    }

    /// §12.5.1 分配额外空间。`affected` 选出受影响的轨道，`kind` 选贡献类型。
    fn distribute(
        &mut self,
        items: &[Contribution],
        target: Target,
        kind: Kind,
        affected: &dyn Fn(&TrackFn) -> bool,
        mark_growable: bool,
    ) {
        let n = self.base.len();
        let tracks = self.input.tracks;
        let mut planned: Vec<Option<f64>> = vec![None; n];
        for c in items {
            let span = self.visible(c);
            let aff: Vec<usize> = span
                .iter()
                .copied()
                .filter(|&i| affected(&tracks[i]))
                .collect();
            if aff.is_empty() {
                continue;
            }
            let used: f64 = span.iter().map(|&i| self.affected_size(i, target)).sum();
            let mut space = self.amount(c, kind) - used - self.gaps_in(&span);
            if space <= EPS {
                for &i in &aff {
                    planned[i] = Some(planned[i].unwrap_or(0.));
                }
                continue;
            }
            let mut incurred = vec![0f64; aff.len()];
            // 1) 均分到上限，到达上限的轨道冻结。
            let mut active: Vec<usize> = (0..aff.len())
                .filter(|&k| self.affected_size(aff[k], target) < self.limit(aff[k], target) - EPS)
                .collect();
            while space > EPS && !active.is_empty() {
                let share = space / active.len() as f64;
                let mut next = Vec::with_capacity(active.len());
                for &k in &active {
                    let i = aff[k];
                    let room = self.limit(i, target) - self.affected_size(i, target) - incurred[k];
                    let add = room.min(share).max(0.);
                    incurred[k] += add;
                    space -= add;
                    if room > share + EPS {
                        next.push(k);
                    }
                }
                active = next;
            }
            // 2) 仍有剩余：越过上限继续分给特定轨道。
            if space > EPS {
                let pick: Vec<usize> = match (target, kind) {
                    (Target::Growth, _) => (0..aff.len()).collect(),
                    (Target::Base, Kind::MaxContent) => (0..aff.len())
                        .filter(|&k| {
                            let t = &tracks[aff[k]];
                            // fit-content 轨道到达上限后视为定长。
                            t.max_content_max()
                                && t.fit.is_none_or(|f| {
                                    self.affected_size(aff[k], target) + incurred[k] < f
                                })
                        })
                        .collect(),
                    (Target::Base, _) => (0..aff.len())
                        .filter(|&k| tracks[aff[k]].intrinsic_max())
                        .collect(),
                };
                let pick = if pick.is_empty() {
                    (0..aff.len()).collect()
                } else {
                    pick
                };
                let share = space / pick.len() as f64;
                for k in pick {
                    incurred[k] += share;
                }
            }
            for (k, &i) in aff.iter().enumerate() {
                planned[i] = Some(planned[i].unwrap_or(0.).max(incurred[k]));
            }
        }
        for (i, p) in planned.into_iter().enumerate() {
            let Some(p) = p else { continue };
            match target {
                Target::Base => self.base[i] += p,
                Target::Growth => {
                    if self.growth[i].is_finite() {
                        self.growth[i] += p;
                    } else {
                        self.growth[i] = self.base[i] + p;
                        if mark_growable {
                            self.infinitely_growable[i] = true;
                        }
                    }
                }
            }
        }
    }

    /// 跨越弹性轨道的项目：只增长弹性轨道的基础尺寸，按 fr 比例分配（CSS Grid 2 §12.5 第 4 步）。
    fn distribute_flexible(
        &mut self,
        items: &[Contribution],
        kind: Kind,
        affected: &dyn Fn(&TrackFn) -> bool,
    ) {
        let n = self.base.len();
        let tracks = self.input.tracks;
        let mut planned = vec![0f64; n];
        for c in items {
            let span = self.visible(c);
            let aff: Vec<usize> = span
                .iter()
                .copied()
                .filter(|&i| tracks[i].flex().is_some() && affected(&tracks[i]))
                .collect();
            if aff.is_empty() {
                continue;
            }
            let used: f64 = span.iter().map(|&i| self.base[i]).sum();
            let space = self.amount(c, kind) - used - self.gaps_in(&span);
            if space <= EPS {
                continue;
            }
            let sum: f64 = aff.iter().filter_map(|&i| tracks[i].flex()).sum();
            for &i in &aff {
                let f = tracks[i].flex().unwrap_or(0.);
                let share = if sum >= 1. {
                    space * f / sum
                } else {
                    // fr 之和小于 1：按比例分掉 sum 部分，其余均分。
                    space * f + space * (1. - sum) / aff.len() as f64
                };
                planned[i] = planned[i].max(share);
            }
        }
        for (b, p) in self.base.iter_mut().zip(planned) {
            *b += p;
        }
    }

    fn fix_growth(&mut self) {
        for (g, &b) in self.growth.iter_mut().zip(&self.base) {
            if *g < b {
                *g = b;
            }
        }
    }
}

/// 在给定轨道子集上求 1fr 的尺寸（§12.7.1）：基础尺寸超过 `fr × 系数` 的弹性轨道视为非弹性。
fn find_fr(tracks: &[TrackFn], base: &[f64], set: &[usize], space: f64) -> (f64, Vec<usize>, f64) {
    let mut flex: Vec<usize> = set
        .iter()
        .copied()
        .filter(|&i| tracks[i].flex().is_some())
        .collect();
    loop {
        let inflexible: f64 = set
            .iter()
            .filter(|i| !flex.contains(i))
            .map(|&i| base[i])
            .sum();
        let leftover = space - inflexible;
        let weight = flex
            .iter()
            .filter_map(|&i| tracks[i].flex())
            .sum::<f64>()
            .max(1.);
        let unit = leftover / weight;
        let before = flex.len();
        flex.retain(|&i| unit * tracks[i].flex().unwrap_or(0.) >= base[i]);
        if flex.len() == before {
            return (unit, flex, leftover);
        }
    }
}

/// 轨道尺寸算法主流程，返回各轨道尺寸。确定空间下各网格线已量化到 LayoutUnit。
pub(super) fn size_tracks(input: &Input) -> Vec<f64> {
    let tracks = input.tracks;
    let n = tracks.len();
    let collapsed = |i: usize| input.collapsed.get(i).copied().unwrap_or(false);
    let mut st = State {
        input,
        base: vec![0.; n],
        growth: vec![f64::INFINITY; n],
        infinitely_growable: vec![false; n],
    };
    // §12.4 初始化。
    for (i, t) in tracks.iter().enumerate() {
        if collapsed(i) {
            st.base[i] = 0.;
            st.growth[i] = 0.;
            continue;
        }
        if let Sizing::Fixed(v) = t.min {
            st.base[i] = floor_layout_unit(v);
        }
        if let Sizing::Fixed(v) = t.max {
            st.growth[i] = floor_layout_unit(v).max(st.base[i]);
        }
    }
    let crosses_flex =
        |c: &Contribution| (c.start..c.end.min(n)).any(|i| tracks[i].flex().is_some());
    // §12.5 第 2 步：单跨、非弹性轨道的项目。
    let mut content_growth: Vec<Option<f64>> = vec![None; n];
    for c in input.items {
        if c.end != c.start + 1 || c.start >= n || collapsed(c.start) || crosses_flex(c) {
            continue;
        }
        let i = c.start;
        let t = tracks[i];
        match t.min {
            Sizing::MinContent => st.base[i] = st.base[i].max(c.min_content),
            Sizing::MaxContent => st.base[i] = st.base[i].max(c.max_content),
            Sizing::Auto => {
                // 受限最小内容贡献：受定长上限 / fit-content 上限约束，但不低于最小贡献。
                let mut v = st.amount(c, Kind::Minimum);
                if st.constrained() {
                    let cap = match (t.max, t.fit) {
                        (Sizing::Fixed(m), _) => Some(m),
                        (_, Some(f)) => Some(f),
                        _ => None,
                    };
                    if let Some(cap) = cap {
                        v = v.min(cap).max(c.minimum);
                    }
                }
                st.base[i] = st.base[i].max(v);
            }
            Sizing::Fixed(_) | Sizing::Flex(_) => {}
        }
        let g = match t.max {
            Sizing::MinContent => Some(c.min_content),
            Sizing::MaxContent | Sizing::Auto => {
                Some(t.fit.map_or(c.max_content, |f| c.max_content.min(f)))
            }
            _ => None,
        };
        if let Some(g) = g {
            content_growth[i] = Some(content_growth[i].map_or(g, |v: f64| v.max(g)));
        }
    }
    for (g, c) in st.growth.iter_mut().zip(&content_growth) {
        if let Some(c) = c {
            *g = *c;
        }
    }
    st.fix_growth();
    // §12.5 第 3 步：多跨、不跨弹性轨道的项目，按跨度从小到大分组。
    let mut multi: Vec<Contribution> = input
        .items
        .iter()
        .copied()
        .filter(|c| c.end > c.start + 1 && !crosses_flex(c))
        .collect();
    multi.sort_by_key(|c| c.end - c.start);
    let mut group_start = 0;
    while group_start < multi.len() {
        let span = multi[group_start].end - multi[group_start].start;
        let group_end = multi[group_start..]
            .iter()
            .position(|c| c.end - c.start != span)
            .map_or(multi.len(), |p| group_start + p);
        let group = &multi[group_start..group_end];
        let max_content_space = input.space == Space::MaxContent;
        st.distribute(
            group,
            Target::Base,
            Kind::Minimum,
            &|t: &TrackFn| t.intrinsic_min(),
            false,
        );
        st.distribute(
            group,
            Target::Base,
            Kind::MinContent,
            &|t: &TrackFn| matches!(t.min, Sizing::MinContent | Sizing::MaxContent),
            false,
        );
        st.distribute(
            group,
            Target::Base,
            Kind::MaxContent,
            &|t: &TrackFn| {
                t.min == Sizing::MaxContent || (t.min == Sizing::Auto && max_content_space)
            },
            false,
        );
        st.fix_growth();
        st.infinitely_growable.iter_mut().for_each(|g| *g = false);
        st.distribute(
            group,
            Target::Growth,
            Kind::MinContent,
            &|t: &TrackFn| t.intrinsic_max(),
            true,
        );
        st.distribute(
            group,
            Target::Growth,
            Kind::MaxContent,
            &|t: &TrackFn| t.max_content_max(),
            false,
        );
        st.infinitely_growable.iter_mut().for_each(|g| *g = false);
        group_start = group_end;
    }
    // §12.5 第 4 步：跨越弹性轨道的项目（含单跨），一起处理。
    let flexible: Vec<Contribution> = input
        .items
        .iter()
        .copied()
        .filter(|c| crosses_flex(c))
        .collect();
    if !flexible.is_empty() {
        let max_content_space = input.space == Space::MaxContent;
        st.distribute_flexible(&flexible, Kind::Minimum, &|t: &TrackFn| t.intrinsic_min());
        st.distribute_flexible(&flexible, Kind::MinContent, &|t: &TrackFn| {
            matches!(t.min, Sizing::MinContent | Sizing::MaxContent)
        });
        st.distribute_flexible(&flexible, Kind::MaxContent, &|t: &TrackFn| {
            t.min == Sizing::MaxContent || (t.min == Sizing::Auto && max_content_space)
        });
    }
    // §12.5 第 5 步：仍为无限的增长上限取基础尺寸。
    for (g, &b) in st.growth.iter_mut().zip(&st.base) {
        if !g.is_finite() {
            *g = b;
        }
    }
    st.fix_growth();
    let visible = (0..n).filter(|&i| !collapsed(i)).count();
    let gaps = input.gap * visible.saturating_sub(1) as f64;
    let mut sizes = st.base.clone();
    // §12.6 最大化轨道。
    match input.space {
        Space::Definite(avail) => {
            let mut free = avail - gaps - sizes.iter().sum::<f64>();
            let mut pending: Vec<usize> = (0..n).filter(|&i| st.growth[i] > sizes[i]).collect();
            while free > EPS && !pending.is_empty() {
                let share = free / pending.len() as f64;
                pending.retain(|&i| {
                    let room = st.growth[i] - sizes[i];
                    let extra = room.min(share);
                    sizes[i] += extra;
                    free -= extra;
                    room > share
                });
            }
        }
        Space::MaxContent | Space::Indefinite => {
            for (s, &g) in sizes.iter_mut().zip(&st.growth) {
                *s = s.max(g);
            }
        }
        Space::MinContent => {}
    }
    // §12.7 扩展弹性轨道。
    let flex_tracks: Vec<usize> = (0..n)
        .filter(|&i| !collapsed(i) && tracks[i].flex().is_some())
        .collect();
    if !flex_tracks.is_empty() {
        let all: Vec<usize> = (0..n).filter(|&i| !collapsed(i)).collect();
        match input.space {
            Space::MinContent => {}
            Space::Definite(avail) => {
                let (_, flex, leftover) = find_fr(tracks, &sizes, &all, avail - gaps);
                // Blink 的 fr 份额以 1/64 px 为单位用单精度计算。每条轨道先取整数部分，
                // 再把小数余量留给下一条参与分配的轨道；不能四舍五入累计网格线。
                // https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/layout/grid/grid_track_sizing_algorithm.cc
                let weight = flex
                    .iter()
                    .filter_map(|&i| tracks[i].flex())
                    .sum::<f64>()
                    .max(1.);
                let fraction = (leftover.max(0.) * 64.) as f32 / weight as f32;
                let mut carry = 0_f32;
                for &i in &flex {
                    let factor = tracks[i].flex().unwrap_or(0.);
                    let share = fraction * factor as f32 + carry;
                    if share.is_finite() {
                        let raw = (share + f32::EPSILON).floor();
                        let width = f64::from(raw) / 64.;
                        if width >= sizes[i] {
                            sizes[i] = width;
                            carry = (share - raw).max(0.);
                        }
                    } else {
                        let unit = leftover / weight;
                        sizes[i] = sizes[i].max(floor_layout_unit(unit * factor));
                    }
                }
            }
            Space::MaxContent | Space::Indefinite => {
                // §12.7.1：不确定空间时取各弹性轨道「基础尺寸 / fr」与跨弹性轨道项目所需 fr 的最大值。
                let mut fr = 0f64;
                for &i in &flex_tracks {
                    let f = tracks[i].flex().unwrap_or(0.);
                    fr = fr.max(if f > 1. { sizes[i] / f } else { sizes[i] });
                }
                for c in &flexible {
                    let span = st.visible(c);
                    let space = c.max_content - st.gaps_in(&span);
                    let (unit, _, _) = find_fr(tracks, &sizes, &span, space);
                    fr = fr.max(unit);
                }
                for &i in &flex_tracks {
                    let f = tracks[i].flex().unwrap_or(0.);
                    sizes[i] = sizes[i].max(fr * f);
                }
            }
        }
    } else if input.stretch {
        // §12.8 拉伸 auto 轨道：auto 轨道在剩余轨道之间均分尚未分配的整数 LayoutUnit。
        if let Space::Definite(avail) = input.space {
            let mut free = avail - gaps - sizes.iter().sum::<f64>();
            if free > 0. {
                let mut auto = (0..n)
                    .filter(|&i| !collapsed(i) && tracks[i].max == Sizing::Auto)
                    .count();
                for i in 0..n {
                    if !collapsed(i) && tracks[i].max == Sizing::Auto {
                        let share = floor_layout_unit(free / auto as f64);
                        sizes[i] += share;
                        free -= share;
                        auto -= 1;
                    }
                }
            }
        }
    }
    // 内在轨道增长可能留下分数，按网格线量化。fr 轨道此时已经是整数 LayoutUnit。
    let mut offset = 0.;
    for s in &mut sizes {
        let start = snap_layout_unit(offset);
        offset += *s;
        *s = snap_layout_unit(offset) - start;
    }
    sizes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(min: Sizing, max: Sizing) -> TrackFn {
        TrackFn {
            min,
            max,
            fit: None,
        }
    }

    fn item(start: usize, end: usize, mn: f64, mx: f64) -> Contribution {
        Contribution {
            start,
            end,
            min_content: mn,
            max_content: mx,
            minimum: mn,
        }
    }

    #[test]
    fn auto_and_fr_share_definite_space() {
        let tracks = [
            track(Sizing::Auto, Sizing::Auto),
            track(Sizing::Auto, Sizing::Flex(1.)),
        ];
        let items = [item(0, 1, 20., 50.), item(1, 2, 10., 10.)];
        let sizes = size_tracks(&Input {
            tracks: &tracks,
            items: &items,
            gap: 10.,
            collapsed: &[false, false],
            space: Space::Definite(360.),
            stretch: true,
        });
        assert_eq!(sizes, vec![50., 300.]);
    }

    #[test]
    fn spanning_item_grows_intrinsic_tracks_equally() {
        let tracks = [
            track(Sizing::Auto, Sizing::Auto),
            track(Sizing::Auto, Sizing::Auto),
        ];
        let items = [item(0, 2, 100., 100.)];
        let sizes = size_tracks(&Input {
            tracks: &tracks,
            items: &items,
            gap: 0.,
            collapsed: &[false, false],
            space: Space::Indefinite,
            stretch: false,
        });
        assert_eq!(sizes, vec![50., 50.]);
    }

    #[test]
    fn indefinite_fr_uses_max_content() {
        let tracks = [
            track(Sizing::Auto, Sizing::Flex(1.)),
            track(Sizing::Auto, Sizing::Flex(2.)),
        ];
        let items = [item(0, 1, 10., 30.), item(1, 2, 10., 20.)];
        let sizes = size_tracks(&Input {
            tracks: &tracks,
            items: &items,
            gap: 0.,
            collapsed: &[false, false],
            space: Space::MaxContent,
            stretch: false,
        });
        assert_eq!(sizes, vec![30., 60.]);
    }
}
