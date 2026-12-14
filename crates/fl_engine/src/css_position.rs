//! CSS Values 4 §9.3 `<position>` 与 CSS Backgrounds 3 `<bg-position>` 的唯一解析。
//!
//! object-position、perspective-origin、渐变与基本形状的 `at <position>`、background-position
//! 都调用 [`parse`]；两种语法只差三值写法（只有 `<bg-position>` 合法），用 [`Syntax`] 区分。
//!
//! 语义按 Blink `css_parsing_utils.cc` 的 `ConsumePosition`（`PositionFromOneValue`、
//! `PositionFromTwoValues`、`PositionFromThreeOrFourValues`）与 `ConsumeBackgroundPosition`；
//! 后者是唯一把三值写法放行的调用点（CfT 158 实测：object-position、perspective-origin、
//! mask-position、渐变与 clip-path / shape-outside 的 `at` 都拒绝 `left 10px top`）。
//! https://www.w3.org/TR/css-values-4/#position
//! https://www.w3.org/TR/css-backgrounds-3/#background-position
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/third_party/blink/renderer/core/css/properties/css_parsing_utils.cc
use super::{parse_length_percentage, LengthContext, LengthPercentage};

/// `<position>` 的一个轴：从起始边（左 / 上）或结束边（右 / 下）量起的偏移。
///
/// 单独的关键字按 Blink 的计算值存为起始边百分比（`right` → `100%`）；
/// 只有「结束边关键字 + 偏移」（如 `right 10px`，Blink 计算为 `calc(100% - 10px)`）才从结束边量起。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Edge {
    pub(crate) from_end: bool,
    pub(crate) offset: LengthPercentage,
}

impl Edge {
    /// 从起始边量起 `p`%。
    pub(crate) fn percent(p: f64) -> Self {
        Self {
            from_end: false,
            offset: LengthPercentage::Percent(p),
        }
    }

    pub(crate) fn center() -> Self {
        Self::percent(50.)
    }

    pub(crate) fn start() -> Self {
        Self::percent(0.)
    }

    /// 百分比相对 `extent` 求值；结束边换算为 `extent - 偏移`。
    pub(crate) fn resolve(&self, extent: f64) -> f64 {
        let v = self.offset.resolve(Some(extent));
        if self.from_end {
            extent - v
        } else {
            v
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Position {
    pub(crate) x: Edge,
    pub(crate) y: Edge,
}

impl Position {
    /// `50% 50%`（object-position、perspective-origin 与 `at` 省略时的值）。
    pub(crate) fn center() -> Self {
        Self {
            x: Edge::center(),
            y: Edge::center(),
        }
    }

    /// 左上角（`background-position` 的初值 `0% 0%`）。
    pub(crate) fn origin() -> Self {
        Self {
            x: Edge::start(),
            y: Edge::start(),
        }
    }
}

/// 调用点所用的语法。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Syntax {
    /// CSS Values 4 `<position>`：1、2、4 个分量。
    Position,
    /// CSS Backgrounds 3 `<bg-position>`：另允许三值写法（Blink `ConsumeBackgroundPosition`）。
    BgPosition,
}

/// 位置关键字（Blink `CSSValueID::kLeft` 等）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Keyword {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

impl Keyword {
    pub(crate) fn parse(t: &str) -> Option<Self> {
        Some(match t.to_ascii_lowercase().as_str() {
            "left" => Self::Left,
            "right" => Self::Right,
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            "center" => Self::Center,
            _ => return None,
        })
    }

    /// Blink `IsHorizontalPositionKeywordOnly`。
    fn horizontal_only(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    /// Blink `IsVerticalPositionKeywordOnly`。
    fn vertical_only(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    fn is_end_side(self) -> bool {
        matches!(self, Self::Right | Self::Bottom)
    }

    /// 单独关键字的计算值：`left` / `top` → 0%，`center` → 50%，`right` / `bottom` → 100%。
    pub(crate) fn edge(self) -> Edge {
        match self {
            Self::Left | Self::Top => Edge::percent(0.),
            Self::Center => Edge::center(),
            Self::Right | Self::Bottom => Edge::percent(100.),
        }
    }

    /// 关键字后跟偏移：偏移从该关键字所指的边量起。
    pub(crate) fn edge_with(self, offset: LengthPercentage) -> Edge {
        Edge {
            from_end: self.is_end_side(),
            offset,
        }
    }
}

/// 一个分量（Blink `ConsumePositionComponent`）：关键字或 `<length-percentage>`。
#[derive(Clone, Debug)]
enum Component {
    Keyword(Keyword),
    Length(LengthPercentage),
}

impl Component {
    fn parse(t: &str, ctx: LengthContext) -> Option<Self> {
        match Keyword::parse(t) {
            Some(k) => Some(Self::Keyword(k)),
            None => parse_length_percentage(t, ctx).map(Self::Length),
        }
    }

    fn keyword(&self) -> Option<Keyword> {
        match self {
            Self::Keyword(k) => Some(*k),
            Self::Length(_) => None,
        }
    }

    fn horizontal_only(&self) -> bool {
        self.keyword().is_some_and(Keyword::horizontal_only)
    }

    fn vertical_only(&self) -> bool {
        self.keyword().is_some_and(Keyword::vertical_only)
    }

    /// 单独出现（不带偏移）时的轴值。
    fn edge(&self) -> Edge {
        match self {
            Self::Keyword(k) => k.edge(),
            Self::Length(v) => Edge {
                from_end: false,
                offset: v.clone(),
            },
        }
    }
}

/// 解析已按顶层空白切好的分量。非法组合返回 `None`。
pub(crate) fn parse(tokens: &[&str], syntax: Syntax, ctx: LengthContext) -> Option<Position> {
    let values = tokens
        .iter()
        .map(|t| Component::parse(t, ctx))
        .collect::<Option<Vec<_>>>()?;
    match values.as_slice() {
        [v] => Some(from_one_value(v)),
        [a, b] => from_two_values(a, b),
        [_, _, _] if syntax == Syntax::BgPosition => from_three_or_four_values(&values),
        [_, _, _, _] => from_three_or_four_values(&values),
        _ => None,
    }
}

/// Blink `PositionFromOneValue`：`top` / `bottom` 定纵轴，其余定横轴，另一轴居中。
fn from_one_value(v: &Component) -> Position {
    if v.vertical_only() {
        Position {
            x: Edge::center(),
            y: v.edge(),
        }
    } else {
        Position {
            x: v.edge(),
            y: Edge::center(),
        }
    }
}

/// Blink `PositionFromTwoValues`：有长度时必须按「横 纵」次序；两个关键字可交换次序但不能同轴。
fn from_two_values(a: &Component, b: &Component) -> Option<Position> {
    let must_order_as_xy =
        a.horizontal_only() || b.vertical_only() || a.keyword().is_none() || b.keyword().is_none();
    let must_order_as_yx = a.vertical_only() || b.horizontal_only();
    if must_order_as_xy && must_order_as_yx {
        return None;
    }
    let (x, y) = if must_order_as_yx { (b, a) } else { (a, b) };
    Some(Position {
        x: x.edge(),
        y: y.edge(),
    })
}

/// Blink `PositionFromThreeOrFourValues`：每个分量都须是关键字，非 center 关键字后可跟一个偏移；
/// center 至多一个且不带偏移，用来补齐缺的那一轴；同一轴不能出现两次。
fn from_three_or_four_values(values: &[Component]) -> Option<Position> {
    let mut x: Option<Edge> = None;
    let mut y: Option<Edge> = None;
    let mut center = false;
    let mut i = 0;
    while i < values.len() {
        let k = values[i].keyword()?;
        i += 1;
        if k == Keyword::Center {
            if center {
                return None;
            }
            center = true;
            continue;
        }
        let edge = match values.get(i) {
            Some(Component::Length(v)) => {
                i += 1;
                k.edge_with(v.clone())
            }
            _ => k.edge(),
        };
        let slot = if k.horizontal_only() { &mut x } else { &mut y };
        if slot.replace(edge).is_some() {
            return None;
        }
    }
    match (x, y, center) {
        (Some(x), Some(y), false) => Some(Position { x, y }),
        (Some(x), None, true) => Some(Position {
            x,
            y: Edge::center(),
        }),
        (None, Some(y), true) => Some(Position {
            x: Edge::center(),
            y,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::split_top_level_ws;
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 390.,
            viewport_h: 844.,
            percent_base: None,
        }
    }

    /// 在 100×50 的区域里求值，便于直接与 Chrome 的计算值对照。
    fn at(v: &str, syntax: Syntax) -> Option<(f64, f64)> {
        let toks = split_top_level_ws(v);
        parse(&toks, syntax, ctx()).map(|p| (p.x.resolve(100.), p.y.resolve(50.)))
    }

    fn pos(v: &str) -> Option<(f64, f64)> {
        at(v, Syntax::Position)
    }

    fn bg(v: &str) -> Option<(f64, f64)> {
        at(v, Syntax::BgPosition)
    }

    #[test]
    fn one_value() {
        assert_eq!(pos("left"), Some((0., 25.)));
        assert_eq!(pos("right"), Some((100., 25.)));
        assert_eq!(pos("top"), Some((50., 0.)));
        assert_eq!(pos("bottom"), Some((50., 50.)));
        assert_eq!(pos("center"), Some((50., 25.)));
        assert_eq!(pos("10px"), Some((10., 25.)));
        assert_eq!(pos("20%"), Some((20., 25.)));
        assert_eq!(pos("CENTER"), Some((50., 25.)));
        assert_eq!(pos("calc(10px + 5%)"), Some((15., 25.)));
        assert_eq!(pos("auto"), None);
        assert_eq!(pos(""), None);
    }

    #[test]
    fn two_values() {
        assert_eq!(pos("left top"), Some((0., 0.)));
        assert_eq!(pos("top left"), Some((0., 0.)));
        assert_eq!(pos("center left"), Some((0., 25.)));
        assert_eq!(pos("left center"), Some((0., 25.)));
        assert_eq!(pos("top center"), Some((50., 0.)));
        assert_eq!(pos("center center"), Some((50., 25.)));
        assert_eq!(pos("bottom right"), Some((100., 50.)));
        assert_eq!(pos("10px 20px"), Some((10., 20.)));
        assert_eq!(pos("10px top"), Some((10., 0.)));
        assert_eq!(pos("left 10px"), Some((0., 10.)));
        assert_eq!(pos("right 10%"), Some((100., 5.)));
        assert_eq!(pos("center 10px"), Some((50., 10.)));
        assert_eq!(pos("10px center"), Some((10., 25.)));
        assert_eq!(pos("calc(50% - 10px) 40%"), Some((40., 20.)));
        // 长度在前时次序固定为「横 纵」；纵向关键字不能在前，横向关键字不能在后。
        assert_eq!(pos("top 10px"), None);
        assert_eq!(pos("bottom 10px"), None);
        assert_eq!(pos("10px left"), None);
        assert_eq!(pos("left right"), None);
        assert_eq!(pos("top bottom"), None);
    }

    #[test]
    fn four_values() {
        assert_eq!(pos("left 10px top 20px"), Some((10., 20.)));
        assert_eq!(pos("top 20px left 10px"), Some((10., 20.)));
        assert_eq!(pos("right 10px bottom 20%"), Some((90., 40.)));
        assert_eq!(pos("right 10% bottom calc(5px + 10%)"), Some((90., 40.)));
        assert_eq!(pos("center 10px left 5px"), None);
        assert_eq!(pos("left 10px center 5px"), None);
        assert_eq!(pos("left 10px left 10px"), None);
        assert_eq!(pos("left top 10px 20px"), None);
        assert_eq!(pos("10px 20px 30px 40px"), None);
        assert_eq!(pos("left 10px top 20px 5px"), None);
    }

    #[test]
    fn three_values_only_in_bg_position() {
        for v in [
            "left 10px top",
            "left top 10px",
            "center left 10px",
            "left 10px center",
            "right 10px bottom",
            "bottom right 10px",
            "center top 10px",
        ] {
            assert_eq!(pos(v), None, "{v}");
        }
        assert_eq!(bg("left 10px top"), Some((10., 0.)));
        assert_eq!(bg("left top 10px"), Some((0., 10.)));
        assert_eq!(bg("center left 10px"), Some((10., 25.)));
        assert_eq!(bg("left 10px center"), Some((10., 25.)));
        assert_eq!(bg("right 10px bottom"), Some((90., 50.)));
        assert_eq!(bg("bottom right 10px"), Some((90., 50.)));
        assert_eq!(bg("center top 10px"), Some((50., 10.)));
        // 三值里的非法组合：center 带偏移、两个 center、偏移跟偏移、同轴重复、长度打头。
        for v in [
            "center 10px left",
            "center center center",
            "left 10px 20px",
            "left top center",
            "center left top",
            "left 10px right",
            "10px left top",
        ] {
            assert_eq!(bg(v), None, "{v}");
        }
        // 其余写法两种语法一致。
        assert_eq!(bg("left 10px top 20px"), pos("left 10px top 20px"));
        assert_eq!(bg("top 10px"), None);
    }

    #[test]
    fn keyword_edges_follow_blink_computed_values() {
        let p = parse(&["right", "bottom"], Syntax::Position, ctx()).unwrap();
        assert_eq!(p.x, Edge::percent(100.));
        assert_eq!(p.y, Edge::percent(100.));
        let p = parse(&["right", "10px", "bottom", "20%"], Syntax::Position, ctx()).unwrap();
        assert!(p.x.from_end && p.y.from_end);
        assert_eq!(p.x.offset, LengthPercentage::Px(10.));
    }
}
