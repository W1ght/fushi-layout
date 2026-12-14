//! CSS Images 3/4 渐变函数的语法：linear / radial / conic 及 repeating 版本，
//! 色标的双位置、颜色提示与 `in <色彩空间> [<色相方法> hue]`。
//! 另含 Blink 仍支持的 `-webkit-linear-gradient()` 旧语法（起始边与数学角度）。
//! https://www.w3.org/TR/css-images-4/#gradients
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/third_party/blink/renderer/core/css/properties/css_parsing_utils.cc
use super::super::{
    parse_length_percentage, split_top_level, split_top_level_ws, LengthContext, LengthPercentage,
};
use super::color::{HueMethod, Space, StopColor};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LinearDir {
    /// CSS 方位角（0deg 向上，顺时针）。
    Angle(f64),
    /// `to <角>`：x 为 -1（左）或 1（右），y 为 -1（上）或 1（下）。
    Corner(f64, f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Extent {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RadialSize {
    Extent(Extent),
    Circle(f64),
    Ellipse(LengthPercentage, LengthPercentage),
}

/// `<position>` 的一个轴：从起始边（左 / 上）或结束边（右 / 下）量起的偏移。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Edge {
    pub(crate) from_end: bool,
    pub(crate) offset: LengthPercentage,
}

impl Edge {
    pub(crate) fn center() -> Self {
        Self {
            from_end: false,
            offset: LengthPercentage::Percent(50.),
        }
    }

    pub(crate) fn start() -> Self {
        Self {
            from_end: false,
            offset: LengthPercentage::Percent(0.),
        }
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
    pub(crate) fn center() -> Self {
        Self {
            x: Edge::center(),
            y: Edge::center(),
        }
    }

    pub(crate) fn origin() -> Self {
        Self {
            x: Edge::start(),
            y: Edge::start(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Kind {
    Linear(LinearDir),
    Radial {
        circle: bool,
        size: RadialSize,
        at: Position,
    },
    Conic {
        from: f64,
        at: Position,
    },
}

/// 色标或提示的位置。圆锥渐变用角度（度）或百分比，其余用长度百分比。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StopPos {
    Length(LengthPercentage),
    Angle(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    Stop(StopColor, Option<StopPos>),
    Hint(StopPos),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Gradient {
    pub(crate) kind: Kind,
    pub(crate) repeating: bool,
    pub(crate) items: Vec<Item>,
    pub(crate) interpolation: Option<(Space, HueMethod)>,
}

impl Gradient {
    /// 未写 `in` 时：色标全为旧式颜色用 srgb-legacy，否则用 oklab（CSS Images 4 §3.1、Blink）。
    pub(crate) fn interpolation(&self) -> (Space, HueMethod) {
        self.interpolation.unwrap_or_else(|| {
            let legacy = self.items.iter().all(|item| match item {
                Item::Stop(c, _) => c.legacy(),
                Item::Hint(_) => true,
            });
            let space = if legacy {
                Space::SrgbLegacy
            } else {
                Space::Oklab
            };
            (space, HueMethod::Shorter)
        })
    }

    pub(crate) fn parse(raw: &str, ctx: LengthContext) -> Option<Self> {
        let raw = raw.trim();
        let (name, rest) = raw.split_once('(')?;
        let args = rest.strip_suffix(')')?;
        let name = name.trim().to_ascii_lowercase();
        let (webkit, name) = match name.strip_prefix("-webkit-") {
            Some(n) => (true, n.to_owned()),
            None => (false, name),
        };
        let (repeating, base) = match name.strip_prefix("repeating-") {
            Some(n) => (true, n),
            None => (false, name.as_str()),
        };
        if webkit && base != "linear-gradient" {
            return None;
        }
        let parts = split_top_level(args, b',');
        let first = parts.first()?;
        let conic = base == "conic-gradient";
        let (kind, interpolation, used) = match base {
            "linear-gradient" if webkit => match webkit_direction(first) {
                Some(dir) => (Kind::Linear(dir), None, true),
                None => (Kind::Linear(LinearDir::Angle(180.)), None, false),
            },
            "linear-gradient" | "radial-gradient" | "conic-gradient" => {
                match preamble(base, first, ctx) {
                    Some((kind, interp)) => (kind, interp, true),
                    None => (default_kind(base), None, false),
                }
            }
            _ => return None,
        };
        let items = stops(&parts[usize::from(used)..], conic, ctx)?;
        Some(Self {
            kind,
            repeating,
            items,
            interpolation,
        })
    }
}

fn default_kind(base: &str) -> Kind {
    match base {
        "radial-gradient" => Kind::Radial {
            circle: false,
            size: RadialSize::Extent(Extent::FarthestCorner),
            at: Position::center(),
        },
        "conic-gradient" => Kind::Conic {
            from: 0.,
            at: Position::center(),
        },
        _ => Kind::Linear(LinearDir::Angle(180.)),
    }
}

/// `<angle>`，单位 deg / grad / rad / turn；`zero` 为真时接受无单位的 0。
pub(crate) fn angle(token: &str, zero: bool) -> Option<f64> {
    let t = token.trim().to_ascii_lowercase();
    if zero && t.parse::<f64>().ok() == Some(0.) {
        return Some(0.);
    }
    for (unit, scale) in [
        ("deg", 1.),
        ("grad", 0.9),
        ("turn", 360.),
        ("rad", 180. / std::f64::consts::PI),
    ] {
        if let Some(n) = t.strip_suffix(unit) {
            let v = n.parse::<f64>().ok()? * scale;
            return v.is_finite().then_some(v);
        }
    }
    None
}

/// 取出 `in <space> [<hue-method> hue]`，返回其余记号。
fn take_interpolation(tokens: Vec<&str>) -> Option<(Vec<&str>, Option<(Space, HueMethod)>)> {
    let Some(at) = tokens.iter().position(|t| t.eq_ignore_ascii_case("in")) else {
        return Some((tokens, None));
    };
    let space = Space::parse(tokens.get(at + 1)?)?;
    let mut end = at + 2;
    let mut hue = HueMethod::Shorter;
    if let (Some(m), Some(h)) = (tokens.get(at + 2), tokens.get(at + 3)) {
        if h.eq_ignore_ascii_case("hue") {
            hue = match m.to_ascii_lowercase().as_str() {
                "shorter" => HueMethod::Shorter,
                "longer" => HueMethod::Longer,
                "increasing" => HueMethod::Increasing,
                "decreasing" => HueMethod::Decreasing,
                _ => return None,
            };
            if space.hue_index().is_none() {
                return None;
            }
            end = at + 4;
        }
    }
    let mut rest = tokens[..at].to_vec();
    rest.extend_from_slice(&tokens[end..]);
    // `in` 只能整体出现在前导参数的开头或结尾。
    if at != 0 && end != tokens.len() {
        return None;
    }
    Some((rest, Some((space, hue))))
}

fn preamble(
    base: &str,
    part: &str,
    ctx: LengthContext,
) -> Option<(Kind, Option<(Space, HueMethod)>)> {
    let (rest, interp) = take_interpolation(split_top_level_ws(part))?;
    let kind = match base {
        "linear-gradient" => linear(&rest),
        "radial-gradient" => radial(&rest, ctx),
        _ => conic(&rest, ctx),
    };
    match kind {
        Some(k) => Some((k, interp)),
        None if rest.is_empty() && interp.is_some() => Some((default_kind(base), interp)),
        None => None,
    }
}

fn linear(tokens: &[&str]) -> Option<Kind> {
    match tokens {
        [a] => angle(a, true).map(|v| Kind::Linear(LinearDir::Angle(v))),
        [to, sides @ ..] if to.eq_ignore_ascii_case("to") && (1..=2).contains(&sides.len()) => {
            let (mut x, mut y) = (0., 0.);
            for side in sides {
                match side.to_ascii_lowercase().as_str() {
                    "left" if x == 0. => x = -1.,
                    "right" if x == 0. => x = 1.,
                    "top" if y == 0. => y = -1.,
                    "bottom" if y == 0. => y = 1.,
                    _ => return None,
                }
            }
            Some(Kind::Linear(match (x, y) {
                (0., 1.) => LinearDir::Angle(180.),
                (0., _) => LinearDir::Angle(0.),
                (1., 0.) => LinearDir::Angle(90.),
                (_, 0.) => LinearDir::Angle(270.),
                _ => LinearDir::Corner(x, y),
            }))
        }
        _ => None,
    }
}

/// `-webkit-linear-gradient` 的首参：起始边（与 `to` 相反）或数学角度（0deg 向右、逆时针）。
fn webkit_direction(part: &str) -> Option<LinearDir> {
    let tokens = split_top_level_ws(part);
    if let [a] = tokens.as_slice() {
        if let Some(v) = angle(a, true) {
            return Some(LinearDir::Angle(90. - v));
        }
    }
    let (mut x, mut y) = (0., 0.);
    if tokens.is_empty() || tokens.len() > 2 {
        return None;
    }
    for side in tokens {
        match side.to_ascii_lowercase().as_str() {
            "left" if x == 0. => x = 1.,
            "right" if x == 0. => x = -1.,
            "top" if y == 0. => y = 1.,
            "bottom" if y == 0. => y = -1.,
            "center" => {}
            _ => return None,
        }
    }
    Some(match (x, y) {
        (0., 0.) => return None,
        (0., 1.) => LinearDir::Angle(180.),
        (0., _) => LinearDir::Angle(0.),
        (1., 0.) => LinearDir::Angle(90.),
        (_, 0.) => LinearDir::Angle(270.),
        _ => LinearDir::Corner(x, y),
    })
}

fn split_at_keyword<'a>(tokens: &'a [&'a str]) -> (&'a [&'a str], Option<&'a [&'a str]>) {
    match tokens.iter().position(|t| t.eq_ignore_ascii_case("at")) {
        Some(i) => (&tokens[..i], Some(&tokens[i + 1..])),
        None => (tokens, None),
    }
}

fn radial(tokens: &[&str], ctx: LengthContext) -> Option<Kind> {
    let (head, at) = split_at_keyword(tokens);
    let at = match at {
        Some(p) => position(p, ctx)?,
        None => Position::center(),
    };
    let mut shape: Option<bool> = None;
    let mut extent = None;
    let mut lengths = Vec::new();
    for t in head {
        match t.to_ascii_lowercase().as_str() {
            "circle" if shape.is_none() => shape = Some(true),
            "ellipse" if shape.is_none() => shape = Some(false),
            "closest-side" if extent.is_none() && lengths.is_empty() => {
                extent = Some(Extent::ClosestSide)
            }
            "farthest-side" if extent.is_none() && lengths.is_empty() => {
                extent = Some(Extent::FarthestSide)
            }
            "closest-corner" if extent.is_none() && lengths.is_empty() => {
                extent = Some(Extent::ClosestCorner)
            }
            "farthest-corner" if extent.is_none() && lengths.is_empty() => {
                extent = Some(Extent::FarthestCorner)
            }
            _ if extent.is_none() => {
                let v = parse_length_percentage(t, ctx)?;
                if matches!(v, LengthPercentage::Px(n) | LengthPercentage::Percent(n) if n < 0.) {
                    return None;
                }
                lengths.push(v);
            }
            _ => return None,
        }
    }
    let size = match (shape, extent, lengths.as_slice()) {
        (_, Some(e), []) => RadialSize::Extent(e),
        (Some(true) | None, None, [LengthPercentage::Px(r)]) => {
            shape = Some(true);
            RadialSize::Circle(*r)
        }
        (Some(false) | None, None, [x, y]) => {
            shape = Some(false);
            RadialSize::Ellipse(x.clone(), y.clone())
        }
        (_, None, []) => RadialSize::Extent(Extent::FarthestCorner),
        _ => return None,
    };
    if head.is_empty() && tokens.is_empty() {
        return None;
    }
    Some(Kind::Radial {
        circle: shape == Some(true),
        size,
        at,
    })
}

fn conic(tokens: &[&str], ctx: LengthContext) -> Option<Kind> {
    let (head, at) = split_at_keyword(tokens);
    let from = match head {
        [] => 0.,
        [f, a] if f.eq_ignore_ascii_case("from") => angle(a, true)?,
        _ => return None,
    };
    let at = match at {
        Some(p) => position(p, ctx)?,
        None => Position::center(),
    };
    if tokens.is_empty() {
        return None;
    }
    Some(Kind::Conic { from, at })
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    X,
    Y,
    Either,
}

fn keyword(t: &str) -> Option<(Axis, Option<bool>)> {
    // (轴, 是否从结束边量起；None 表示 center)
    Some(match t.to_ascii_lowercase().as_str() {
        "left" => (Axis::X, Some(false)),
        "right" => (Axis::X, Some(true)),
        "top" => (Axis::Y, Some(false)),
        "bottom" => (Axis::Y, Some(true)),
        "center" => (Axis::Either, None),
        _ => return None,
    })
}

/// CSS Values 4 `<position>`（含 background-position 的三值与四值写法）。
pub(crate) fn position(tokens: &[&str], ctx: LengthContext) -> Option<Position> {
    let edge = |from_end: Option<bool>, offset: Option<LengthPercentage>| match from_end {
        None => Edge::center(),
        Some(e) => Edge {
            from_end: e,
            offset: offset.unwrap_or(LengthPercentage::Percent(0.)),
        },
    };
    let lp = |t: &str| parse_length_percentage(t, ctx);
    match tokens {
        [a] => {
            if let Some((axis, side)) = keyword(a) {
                let e = edge(side, None);
                return Some(match axis {
                    Axis::Y => Position {
                        x: Edge::center(),
                        y: e,
                    },
                    _ => Position {
                        x: e,
                        y: Edge::center(),
                    },
                });
            }
            Some(Position {
                x: Edge {
                    from_end: false,
                    offset: lp(a)?,
                },
                y: Edge::center(),
            })
        }
        [a, b] => match (keyword(a), keyword(b)) {
            (Some((ax, sa)), Some((bx, sb))) => {
                let swap = ax == Axis::Y || bx == Axis::X;
                let (xa, xs, ya, ys) = if swap {
                    (bx, sb, ax, sa)
                } else {
                    (ax, sa, bx, sb)
                };
                if xa == Axis::Y || ya == Axis::X {
                    return None;
                }
                Some(Position {
                    x: edge(xs, None),
                    y: edge(ys, None),
                })
            }
            (ka, kb) => {
                let x = match ka {
                    Some((Axis::Y, _)) => return None,
                    Some((_, s)) => edge(s, None),
                    None => Edge {
                        from_end: false,
                        offset: lp(a)?,
                    },
                };
                let y = match kb {
                    Some((Axis::X, _)) => return None,
                    Some((_, s)) => edge(s, None),
                    None => Edge {
                        from_end: false,
                        offset: lp(b)?,
                    },
                };
                Some(Position { x, y })
            }
        },
        [_, _, _] | [_, _, _, _] => {
            // 关键字后可跟偏移量：[关键字 偏移?] [关键字 偏移?]，center 不带偏移。
            let mut groups: Vec<(Axis, Option<bool>, Option<LengthPercentage>)> = Vec::new();
            let mut i = 0;
            while i < tokens.len() {
                let (axis, side) = keyword(tokens[i])?;
                let offset = match tokens.get(i + 1) {
                    Some(t) if keyword(t).is_none() => {
                        side?;
                        i += 1;
                        Some(lp(t)?)
                    }
                    _ => None,
                };
                groups.push((axis, side, offset));
                i += 1;
            }
            let [g0, g1] = <[_; 2]>::try_from(groups).ok()?;
            let swap = g0.0 == Axis::Y || g1.0 == Axis::X;
            let (gx, gy) = if swap { (g1, g0) } else { (g0, g1) };
            if gx.0 == Axis::Y || gy.0 == Axis::X {
                return None;
            }
            Some(Position {
                x: edge(gx.1, gx.2),
                y: edge(gy.1, gy.2),
            })
        }
        _ => None,
    }
}

fn stop_position(token: &str, conic: bool, ctx: LengthContext) -> Option<StopPos> {
    if conic {
        if let Some(p) = token.trim().strip_suffix('%') {
            let v = p.trim().parse::<f64>().ok().filter(|v| v.is_finite())?;
            return Some(StopPos::Length(LengthPercentage::Percent(v)));
        }
        return angle(token, true).map(StopPos::Angle);
    }
    parse_length_percentage(token, ctx).map(StopPos::Length)
}

/// 色标列表：`<color> <位置>{0,2}`，或单独的提示位置。提示不能在首尾或相邻。
fn stops(parts: &[&str], conic: bool, ctx: LengthContext) -> Option<Vec<Item>> {
    let mut items = Vec::new();
    for part in parts {
        let fields = split_top_level_ws(part);
        match fields.as_slice() {
            [] => return None,
            [only] if StopColor::parse(only).is_none() => {
                items.push(Item::Hint(stop_position(only, conic, ctx)?));
            }
            [color, positions @ ..] if positions.len() <= 2 => {
                let color = StopColor::parse(color)?;
                if positions.is_empty() {
                    items.push(Item::Stop(color, None));
                }
                for p in positions {
                    items.push(Item::Stop(color, Some(stop_position(p, conic, ctx)?)));
                }
            }
            _ => return None,
        }
    }
    let colors = items.iter().filter(|i| matches!(i, Item::Stop(..))).count();
    let bad_hint = matches!(items.first(), Some(Item::Hint(_)))
        || matches!(items.last(), Some(Item::Hint(_)))
        || items
            .windows(2)
            .any(|w| matches!(w, [Item::Hint(_), Item::Hint(_)]));
    (colors >= 2 && !bad_hint).then_some(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 200.,
            viewport_h: 100.,
            percent_base: None,
        }
    }

    fn parse(css: &str) -> Option<Gradient> {
        Gradient::parse(css, ctx())
    }

    #[test]
    fn all_three_kinds_and_repeating_variants_parse() {
        for css in [
            "linear-gradient(red, blue)",
            "repeating-linear-gradient(45deg, red 0 10px, blue 10px 20px)",
            "radial-gradient(circle 20px at 10% 20%, red, blue)",
            "radial-gradient(closest-side ellipse at right 5px bottom, red, 30%, blue)",
            "repeating-radial-gradient(10px 20%, red, blue 20%)",
            "conic-gradient(from 90deg at 25% 75%, red, blue 0.25turn, green)",
            "repeating-conic-gradient(red 0 10%, blue 10% 20%)",
            "linear-gradient(in oklch longer hue, red, blue)",
            "linear-gradient(to right in hsl, red, blue)",
            "radial-gradient(in lab circle, red, blue)",
            "conic-gradient(in srgb-linear from 10deg, red, blue)",
            "-webkit-linear-gradient(top, red, blue)",
        ] {
            assert!(parse(css).is_some(), "{css}");
        }
    }

    #[test]
    fn invalid_gradients_are_rejected() {
        for css in [
            "linear-gradient(red)",
            "linear-gradient(to top bottom, red, blue)",
            "linear-gradient(2px, red, black)",
            "linear-gradient(red, 10%, 20%, blue)",
            "linear-gradient(10%, red, blue)",
            "linear-gradient(in srgb shorter hue, red, blue)",
            "radial-gradient(circle 10% 10%, red, blue)",
            "radial-gradient(ellipse 10px, red, blue)",
            "conic-gradient(red 10px, blue)",
        ] {
            assert!(parse(css).is_none(), "{css}");
        }
    }

    #[test]
    fn double_position_stops_expand_and_hints_are_kept() {
        let g = parse("linear-gradient(red 10% 20%, 40%, blue)").unwrap();
        assert_eq!(g.items.len(), 4);
        assert!(matches!(g.items[2], Item::Hint(_)));
    }

    #[test]
    fn default_interpolation_depends_on_stop_colors() {
        assert_eq!(
            parse("linear-gradient(red, blue)")
                .unwrap()
                .interpolation()
                .0,
            Space::SrgbLegacy
        );
        assert_eq!(
            parse("linear-gradient(red, oklch(0.5 0.1 20))")
                .unwrap()
                .interpolation()
                .0,
            Space::Oklab
        );
    }

    #[test]
    fn positions_accept_edge_offsets() {
        let p = position(&["right", "10px", "bottom"], ctx()).unwrap();
        assert!(p.x.from_end && p.y.from_end);
        assert_eq!(p.x.resolve(100.), 90.);
        assert!(position(&["top", "left"], ctx()).is_some());
        assert!(position(&["left", "right"], ctx()).is_none());
    }
}
