//! 页边距盒（css-page-3 §5）的位置与尺寸，对齐 Blink `PageContainerLayoutAlgorithm`
//! （`LayoutAllMarginBoxes`、`CalculateEdgeMarginBoxSizes`、`ResolveTwoEdgeMarginBoxLengths`、
//! `ResolveMarginsForPageMarginBox`）。这里只有纯几何；排版与绘制见 `layout/page_margin_layout.rs`。
use crate::fragments::Rect;
use crate::text::floor_layout_unit;

/// 16 个页边距盒。顺序即绘制顺序（css-page-3 §5.4、Blink：从左上角起顺时针，
/// 底边与左边按逆向推进排列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MarginSlot {
    TopLeftCorner,
    TopLeft,
    TopCenter,
    TopRight,
    TopRightCorner,
    RightTop,
    RightMiddle,
    RightBottom,
    BottomRightCorner,
    BottomRight,
    BottomCenter,
    BottomLeft,
    BottomLeftCorner,
    LeftBottom,
    LeftMiddle,
    LeftTop,
}

/// 页边距盒所在的页边。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Top,
    Right,
    Bottom,
    Left,
}

impl Edge {
    /// 沿这条边排开的三个盒（起始、居中、结束）。起始侧在上边与下边是左，在左边与右边是上。
    pub(crate) fn slots(self) -> [MarginSlot; 3] {
        use MarginSlot::*;
        match self {
            Self::Top => [TopLeft, TopCenter, TopRight],
            Self::Right => [RightTop, RightMiddle, RightBottom],
            Self::Bottom => [BottomLeft, BottomCenter, BottomRight],
            Self::Left => [LeftTop, LeftMiddle, LeftBottom],
        }
    }

    /// 主轴是否水平（上边与下边）。
    pub(crate) fn horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
}

/// 页边距盒在主轴上的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Start,
    Center,
    End,
}

impl MarginSlot {
    pub(crate) const ALL: [Self; 16] = [
        Self::TopLeftCorner,
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::TopRightCorner,
        Self::RightTop,
        Self::RightMiddle,
        Self::RightBottom,
        Self::BottomRightCorner,
        Self::BottomRight,
        Self::BottomCenter,
        Self::BottomLeft,
        Self::BottomLeftCorner,
        Self::LeftBottom,
        Self::LeftMiddle,
        Self::LeftTop,
    ];

    /// 由 at 规则名（不含 `@`，小写）得到页边距盒。
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "top-left-corner" => Self::TopLeftCorner,
            "top-left" => Self::TopLeft,
            "top-center" => Self::TopCenter,
            "top-right" => Self::TopRight,
            "top-right-corner" => Self::TopRightCorner,
            "right-top" => Self::RightTop,
            "right-middle" => Self::RightMiddle,
            "right-bottom" => Self::RightBottom,
            "bottom-right-corner" => Self::BottomRightCorner,
            "bottom-right" => Self::BottomRight,
            "bottom-center" => Self::BottomCenter,
            "bottom-left" => Self::BottomLeft,
            "bottom-left-corner" => Self::BottomLeftCorner,
            "left-bottom" => Self::LeftBottom,
            "left-middle" => Self::LeftMiddle,
            "left-top" => Self::LeftTop,
            _ => return None,
        })
    }

    /// UA 样式表的 `text-align` 与 `vertical-align`（css-page-3 §5.3.1，Blink html.css 的 `@page`）。
    pub(crate) fn ua_alignment(self) -> (&'static str, &'static str) {
        use MarginSlot::*;
        match self {
            TopLeftCorner | BottomLeftCorner => ("right", "middle"),
            TopRightCorner | BottomRightCorner => ("left", "middle"),
            TopLeft | BottomLeft => ("left", "middle"),
            TopCenter | BottomCenter => ("center", "middle"),
            TopRight | BottomRight => ("right", "middle"),
            RightTop | LeftTop => ("center", "top"),
            RightMiddle | LeftMiddle => ("center", "middle"),
            RightBottom | LeftBottom => ("center", "bottom"),
        }
    }

    /// 角上的盒返回 `None`，边上的盒返回所在页边与主轴位置。
    pub(crate) fn edge(self) -> Option<(Edge, Place)> {
        for edge in [Edge::Top, Edge::Right, Edge::Bottom, Edge::Left] {
            let slots = edge.slots();
            for (slot, place) in slots
                .into_iter()
                .zip([Place::Start, Place::Center, Place::End])
            {
                if slot == self {
                    return Some((edge, place));
                }
            }
        }
        None
    }

    /// 与页盒四边 `[上, 右, 下, 左]` 的相邻关系（Blink `EdgeAdjacency`）。
    pub(crate) fn adjacency(self) -> [bool; 4] {
        use MarginSlot::*;
        match self {
            TopLeftCorner => [true, false, false, true],
            TopRightCorner => [true, true, false, false],
            BottomRightCorner => [false, true, true, false],
            BottomLeftCorner => [false, false, true, true],
            _ => match self.edge().map(|(e, _)| e) {
                Some(Edge::Top) => [true, false, false, false],
                Some(Edge::Right) => [false, true, false, false],
                Some(Edge::Bottom) => [false, false, true, false],
                _ => [false, false, false, true],
            },
        }
    }
}

/// 页盒坐标里（原点为页盒左上角）角上盒的可用矩形。负的页边距按 0 计。
pub(crate) fn corner_rect(slot: MarginSlot, page: [f64; 2], margins: [f64; 4]) -> Rect {
    let [mt, mr, mb, ml] = margins;
    let (left_w, right_w) = (libm::fmax(ml, 0.), libm::fmax(mr, 0.));
    let (top_h, bottom_h) = (libm::fmax(mt, 0.), libm::fmax(mb, 0.));
    let right_edge = page[0] - mr;
    let bottom_edge = page[1] - mb;
    let (x, y, width, height) = match slot {
        MarginSlot::TopRightCorner => (right_edge, 0., right_w, top_h),
        MarginSlot::BottomRightCorner => (right_edge, bottom_edge, right_w, bottom_h),
        MarginSlot::BottomLeftCorner => (0., bottom_edge, left_w, bottom_h),
        _ => (0., 0., left_w, top_h),
    };
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// 页盒坐标里一条页边的可用矩形。
pub(crate) fn edge_rect(edge: Edge, page: [f64; 2], margins: [f64; 4]) -> Rect {
    let [mt, mr, mb, ml] = margins;
    let right_edge = page[0] - mr;
    let bottom_edge = page[1] - mb;
    let (x, y, width, height) = match edge {
        Edge::Top => (ml, 0., page[0] - ml - mr, libm::fmax(mt, 0.)),
        Edge::Right => (right_edge, mt, libm::fmax(mr, 0.), page[1] - mt - mb),
        Edge::Bottom => (ml, bottom_edge, page[0] - ml - mr, libm::fmax(mb, 0.)),
        Edge::Left => (0., mt, libm::fmax(ml, 0.), page[1] - mt - mb),
    };
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// 边上盒在主轴上的首选尺寸（Blink `PreferredSizeInfo`）：border-box 的 min / max 尺寸、
/// 主轴两侧外边距之和、主轴尺寸是否为 `auto`。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Preferred {
    pub min: f64,
    pub max: f64,
    pub margin_sum: f64,
    pub auto: bool,
}

impl Preferred {
    fn min_len(self) -> f64 {
        self.min + self.margin_sum
    }

    fn max_len(self) -> f64 {
        self.max + self.margin_sum
    }

    fn doubled(self) -> Self {
        Self {
            min: self.min * 2.,
            max: self.max * 2.,
            margin_sum: self.margin_sum * 2.,
            auto: self.auto,
        }
    }
}

/// Blink `ResolveTwoEdgeMarginBoxLengths`：在第 0 与第 2 项之间分配主轴空间，第 1 项尺寸固定。
fn resolve_two(p: [Preferred; 3], available: f64) -> (f64, f64) {
    let mut available_for_flex = available;
    let (mut auto_min, mut auto_max) = (0., 0.);
    for b in p {
        if b.auto {
            auto_min += b.min_len();
            auto_max += b.max_len();
        } else {
            available_for_flex -= b.max_len();
        }
    }
    let (flex_space, unflexed, factors) = if available_for_flex > auto_max {
        let unflexed = p.map(Preferred::max_len);
        (available_for_flex - auto_max, unflexed, unflexed)
    } else {
        let space = available_for_flex - auto_min;
        let unflexed = p.map(Preferred::min_len);
        let factors = if space > 0. {
            p.map(|b| b.max_len() - b.min_len())
        } else {
            unflexed
        };
        (space, unflexed, factors)
    };
    let mut first = unflexed[0];
    let mut second = unflexed[2];
    if p[0].auto {
        if p[2].auto {
            let total = factors[0] + factors[2];
            if total > 0. {
                first += flex_space * factors[0] / total;
            }
        } else {
            first = available - second;
        }
    }
    if p[2].auto {
        second = available - first;
    }
    (first, second)
}

/// Blink `CalculateEdgeMarginBoxSizes`：一条页边上起始、居中、结束三个盒的主轴 border-box 尺寸。
/// `boxes` 中 `None` 表示该盒不生成。
pub(crate) fn resolve_edge_sizes(available: f64, boxes: [Option<Preferred>; 3]) -> [f64; 3] {
    let mut p = boxes.map(Option::unwrap_or_default);
    let mut sizes = p.map(Preferred::max_len);
    let any_auto = p.iter().any(|b| b.auto);
    let auto_total: f64 = p.iter().filter(|b| b.auto).map(|b| b.max_len()).sum();
    if any_auto && auto_total == 0. {
        // 自动尺寸的盒都没有内容时，各给 1 的 max-content，使剩余空间平均分配。
        for b in p.iter_mut().filter(|b| b.auto) {
            *b = Preferred {
                min: 1.,
                max: 1.,
                margin_sum: 0.,
                auto: true,
            };
        }
    }
    if boxes[1].is_some() {
        if p[1].auto {
            // 规范的假想 AC 盒：起始与结束分别加倍，各算一次，取较小的居中尺寸。
            let (c1, _) = resolve_two([p[1], Preferred::default(), p[0].doubled()], available);
            let (c2, _) = resolve_two([p[1], Preferred::default(), p[2].doubled()], available);
            // Blink 在 LayoutUnit 上求居中盒尺寸，两侧的剩余空间也由量化后的居中尺寸算出，
            // 否则两侧各自量化会不对称。
            sizes[1] = floor_layout_unit(libm::fmin(c1, c2));
        }
        let side = available - sizes[1];
        let half = libm::trunc(side * 32.) / 64.;
        if p[0].auto {
            sizes[0] = half;
        }
        if p[2].auto {
            sizes[2] = side - half;
        }
    } else {
        let (a, b) = resolve_two(p, available);
        sizes[0] = a;
        sizes[2] = b;
    }
    // 外边距盒尺寸换成 border-box 尺寸。
    for i in 0..3 {
        sizes[i] = libm::fmax(floor_layout_unit(sizes[i] - p[i].margin_sum), 0.);
    }
    sizes
}

/// Blink `ResolveMarginsForPageMarginBox`：与页边相邻的轴上解析 `auto` 外边距；仍然过约束时
/// 调整背向页面中心的那一侧。`None` 为 `auto`。返回（起始侧，结束侧）外边距。
pub(crate) fn resolve_axis_margins(
    start: Option<f64>,
    end: Option<f64>,
    border_box: f64,
    available: f64,
    at_start_edge: bool,
) -> (f64, f64) {
    let mut s = start.unwrap_or(0.);
    let mut e = end.unwrap_or(0.);
    let additional = libm::fmax(available - border_box - s - e, 0.);
    match (start, end) {
        (None, None) => {
            s = libm::trunc(additional * 32.) / 64.;
            e = additional - s;
        }
        (None, Some(_)) => s = additional,
        (Some(_), None) => e = additional,
        _ => {}
    }
    let inequality = available - (border_box + s + e);
    if inequality != 0. {
        if at_start_edge {
            s += inequality;
        } else {
            e += inequality;
        }
    }
    (s, e)
}

/// 边上盒沿主轴的偏移（Blink `LayoutEdgeMarginNode`）：`outer` 为含外边距的盒长。
pub(crate) fn main_axis_offset(place: Place, available: f64, outer: f64) -> f64 {
    match place {
        Place::Start => 0.,
        Place::Center => (available - outer) / 2.,
        Place::End => available - outer,
    }
}

/// 页边距盒的 `vertical-align`（top / middle / bottom）把内容在块轴上对齐的比例。
pub(crate) fn content_alignment(value: &str) -> f64 {
    match value.trim().to_ascii_lowercase().as_str() {
        "top" => 0.,
        "bottom" => 1.,
        "middle" => 0.5,
        _ => 0.,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto(max: f64) -> Option<Preferred> {
        Some(Preferred {
            min: max,
            max,
            margin_sum: 0.,
            auto: true,
        })
    }

    #[test]
    fn rects_follow_the_page_margins() {
        let page = [400., 300.];
        let m = [40., 30., 20., 10.];
        let top = edge_rect(Edge::Top, page, m);
        assert_eq!((top.x, top.y, top.width, top.height), (10., 0., 360., 40.));
        let right = edge_rect(Edge::Right, page, m);
        assert_eq!(
            (right.x, right.y, right.width, right.height),
            (370., 40., 30., 240.)
        );
        let corner = corner_rect(MarginSlot::BottomLeftCorner, page, m);
        assert_eq!(
            (corner.x, corner.y, corner.width, corner.height),
            (0., 280., 10., 20.)
        );
    }

    #[test]
    fn auto_center_is_centered_and_sides_share_the_rest() {
        // 只有居中盒：占满整条边，起始与结束盒不生成。
        assert_eq!(resolve_edge_sizes(300., [None, auto(60.), None])[1], 300.);
        // 起始 40、居中 60、结束 20：AC 分别取两倍的起始（80）与结束（40），
        // 居中 = min(60 + 160 × 60 / 140, 60 + 200 × 60 / 100)，量化到 1/64 为 128.5625；
        // 两侧平分剩余的 171.4375（10972/64），各 5486/64 = 85.71875，保持居中。
        let sizes = resolve_edge_sizes(300., [auto(40.), auto(60.), auto(20.)]);
        assert_eq!(sizes[1], floor_layout_unit(60. + 160. * 60. / 140.));
        assert_eq!(sizes[0], 85.71875);
        assert_eq!(sizes[2], 85.71875);
    }

    #[test]
    fn two_auto_boxes_flex_by_max_content() {
        let sizes = resolve_edge_sizes(300., [auto(100.), None, auto(50.)]);
        assert_eq!(sizes, [200., 0., 100.]);
        // 固定尺寸的盒不伸缩，另一侧取剩余空间。
        let fixed = Some(Preferred {
            min: 80.,
            max: 80.,
            margin_sum: 0.,
            auto: false,
        });
        assert_eq!(
            resolve_edge_sizes(300., [fixed, None, auto(10.)]),
            [80., 0., 220.]
        );
    }

    #[test]
    fn auto_margins_center_and_overconstraint_moves_away_from_center() {
        assert_eq!(resolve_axis_margins(None, None, 20., 50., true), (15., 15.));
        // 过约束：上边的盒调整背向中心的上外边距。
        assert_eq!(
            resolve_axis_margins(Some(5.), Some(5.), 20., 50., true),
            (25., 5.)
        );
        assert_eq!(
            resolve_axis_margins(Some(5.), Some(5.), 20., 50., false),
            (5., 25.)
        );
    }

    #[test]
    fn slots_know_their_edges_and_ua_alignment() {
        assert_eq!(
            MarginSlot::from_name("bottom-center"),
            Some(MarginSlot::BottomCenter)
        );
        assert_eq!(
            MarginSlot::BottomCenter.edge(),
            Some((Edge::Bottom, Place::Center))
        );
        assert_eq!(MarginSlot::TopLeftCorner.edge(), None);
        assert_eq!(MarginSlot::LeftTop.ua_alignment(), ("center", "top"));
        assert_eq!(MarginSlot::ALL.len(), 16);
    }
}
