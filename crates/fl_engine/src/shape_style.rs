//! CSS Shapes 1 §6–§8：`shape-outside`、`shape-margin`、`shape-image-threshold` 的计算值。
//!
//! 这里只解析并保存未解析的长度 / 百分比；参照盒尺寸要等浮动排版后才知道，
//! 几何求值与逐行排除区间见 layout/shapes.rs（对应 Blink `ShapeOutsideInfo` 与 `Shape`）。

use super::{parse_length_percentage, split_top_level, split_top_level_ws, ComputedStyle};
use super::LengthPercentage;
use crate::css_math::LengthContext;

/// `<shape-box>`：形状的参照盒。缺省（只写基本形状时）为外边距盒。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ShapeBox {
    #[default]
    Margin,
    Border,
    Padding,
    Content,
}

/// `<shape-radius>`。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ShapeRadius {
    Length(LengthPercentage),
    ClosestSide,
    FarthestSide,
}

/// `<position>` 的一个轴：从起始边（左 / 上）或结束边（右 / 下）量起的偏移。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PositionAxis {
    pub(crate) from_end: bool,
    pub(crate) offset: LengthPercentage,
}

impl PositionAxis {
    fn center() -> Self {
        Self {
            from_end: false,
            offset: LengthPercentage::Percent(50.),
        }
    }

    /// 在长度为 `size` 的参照边上求坐标。
    pub(crate) fn resolve(&self, size: f64) -> f64 {
        let v = self.offset.resolve(Some(size));
        if self.from_end {
            size - v
        } else {
            v
        }
    }
}

/// CSS Shapes 1 §4 `<basic-shape>`。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BasicShape {
    Circle {
        radius: ShapeRadius,
        center: [PositionAxis; 2],
    },
    Ellipse {
        radii: [ShapeRadius; 2],
        center: [PositionAxis; 2],
    },
    /// 上、右、下、左四个内缩量，以及左上、右上、右下、左下角的（水平, 垂直）半径。
    Inset {
        insets: [LengthPercentage; 4],
        radii: [[LengthPercentage; 2]; 4],
    },
    /// 顶点列表。排除区间只取边的投影，填充规则不影响结果。
    Polygon { points: Vec<[LengthPercentage; 2]> },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ShapeOutside {
    Basic { shape: BasicShape, reference: ShapeBox },
    Box(ShapeBox),
    /// `url(...)`：只接受 data: URL，按 alpha 通道与阈值取形状。
    Image(String),
}

/// 三个 shape 属性的计算值（均不继承）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ShapeStyle {
    pub(crate) outside: Option<Box<ShapeOutside>>,
    pub(crate) margin: LengthPercentage,
    pub(crate) threshold: f64,
}

impl Default for ShapeStyle {
    fn default() -> Self {
        Self {
            outside: None,
            margin: LengthPercentage::ZERO,
            threshold: 0.,
        }
    }
}

/// 处理三个 shape 属性。返回 `key` 是否属于本类；非法值整条忽略。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    let key = key.strip_prefix("-webkit-").unwrap_or(key);
    if !matches!(
        key,
        "shape-outside" | "shape-margin" | "shape-image-threshold"
    ) {
        return false;
    }
    let lower = val.trim().to_ascii_lowercase();
    let reset = matches!(lower.as_str(), "initial" | "unset");
    let inherit = lower == "inherit";
    match key {
        "shape-outside" => {
            if inherit {
                style.shape.outside = parent.shape.outside.clone();
            } else if reset || lower == "none" {
                style.shape.outside = None;
            } else if let Some(shape) = parse_shape_outside(val.trim(), ctx) {
                style.shape.outside = Some(Box::new(shape));
            }
        }
        "shape-margin" => {
            if inherit {
                style.shape.margin = parent.shape.margin.clone();
            } else if reset {
                style.shape.margin = LengthPercentage::ZERO;
            } else if let Some(v) = non_negative(val, ctx) {
                style.shape.margin = v;
            }
        }
        _ => {
            if inherit {
                style.shape.threshold = parent.shape.threshold;
            } else if reset {
                style.shape.threshold = 0.;
            } else if let Some(v) = parse_alpha(&lower) {
                style.shape.threshold = v;
            }
        }
    }
    true
}

/// `<alpha-value>`：数字或百分比，夹到 [0, 1]。
fn parse_alpha(v: &str) -> Option<f64> {
    let n = if let Some(p) = v.strip_suffix('%') {
        p.trim().parse::<f64>().ok()? / 100.
    } else {
        v.parse::<f64>().ok()?
    };
    n.is_finite().then(|| n.clamp(0., 1.))
}

fn non_negative(raw: &str, ctx: LengthContext) -> Option<LengthPercentage> {
    let v = parse_length_percentage(raw, ctx)?;
    match v {
        LengthPercentage::Px(n) | LengthPercentage::Percent(n) if n < 0. => None,
        _ => Some(v),
    }
}

fn shape_box(token: &str) -> Option<ShapeBox> {
    Some(match token.to_ascii_lowercase().as_str() {
        "margin-box" => ShapeBox::Margin,
        "border-box" => ShapeBox::Border,
        "padding-box" => ShapeBox::Padding,
        "content-box" => ShapeBox::Content,
        _ => return None,
    })
}

/// 拆出 `name(...)` 的参数；函数名不区分大小写。
fn function_args<'a>(token: &'a str, name: &str) -> Option<&'a str> {
    let open = token.find('(')?;
    if !token[..open].eq_ignore_ascii_case(name) || !token.ends_with(')') {
        return None;
    }
    Some(&token[open + 1..token.len() - 1])
}

fn parse_url(token: &str) -> Option<String> {
    let inner = function_args(token, "url")?.trim();
    let unquoted = inner
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(inner);
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

/// `none | [<basic-shape> || <shape-box>] | <image>`。
fn parse_shape_outside(val: &str, ctx: LengthContext) -> Option<ShapeOutside> {
    let tokens = split_top_level_ws(val);
    if tokens.len() == 1 {
        if let Some(url) = parse_url(tokens[0]) {
            return Some(ShapeOutside::Image(url));
        }
    }
    if tokens.is_empty() || tokens.len() > 2 {
        return None;
    }
    let mut shape = None;
    let mut reference = None;
    for token in tokens {
        if let Some(b) = shape_box(token) {
            reference.replace(b).is_none().then_some(())?;
        } else {
            shape.replace(parse_basic_shape(token, ctx)?).is_none().then_some(())?;
        }
    }
    Some(match shape {
        Some(shape) => ShapeOutside::Basic {
            shape,
            reference: reference.unwrap_or_default(),
        },
        None => ShapeOutside::Box(reference?),
    })
}

fn parse_basic_shape(token: &str, ctx: LengthContext) -> Option<BasicShape> {
    if let Some(args) = function_args(token, "circle") {
        let (radii, center) = radii_and_center(args, ctx)?;
        let radius = match radii.len() {
            0 => ShapeRadius::ClosestSide,
            1 => radii.into_iter().next()?,
            _ => return None,
        };
        return Some(BasicShape::Circle { radius, center });
    }
    if let Some(args) = function_args(token, "ellipse") {
        let (radii, center) = radii_and_center(args, ctx)?;
        let radii = match radii.len() {
            0 => [ShapeRadius::ClosestSide, ShapeRadius::ClosestSide],
            2 => {
                let mut it = radii.into_iter();
                [it.next()?, it.next()?]
            }
            _ => return None,
        };
        return Some(BasicShape::Ellipse { radii, center });
    }
    if let Some(args) = function_args(token, "inset") {
        return parse_inset(args, ctx);
    }
    if let Some(args) = function_args(token, "polygon") {
        let mut parts = split_top_level(args, b',');
        if parts.first().is_some_and(|p| {
            matches!(
                p.trim().to_ascii_lowercase().as_str(),
                "nonzero" | "evenodd"
            )
        }) {
            parts.remove(0);
        }
        let mut points = Vec::with_capacity(parts.len());
        for part in parts {
            let xy = split_top_level_ws(part);
            if xy.len() != 2 {
                return None;
            }
            points.push([
                parse_length_percentage(xy[0], ctx)?,
                parse_length_percentage(xy[1], ctx)?,
            ]);
        }
        return (!points.is_empty()).then_some(BasicShape::Polygon { points });
    }
    None
}

/// `[<shape-radius>]{0,2} [at <position>]?`
fn radii_and_center(
    args: &str,
    ctx: LengthContext,
) -> Option<(Vec<ShapeRadius>, [PositionAxis; 2])> {
    let tokens = split_top_level_ws(args);
    let at = tokens.iter().position(|t| t.eq_ignore_ascii_case("at"));
    let (radius_tokens, position_tokens) = match at {
        Some(i) => (&tokens[..i], Some(&tokens[i + 1..])),
        None => (&tokens[..], None),
    };
    let mut radii = Vec::new();
    for t in radius_tokens {
        radii.push(match t.to_ascii_lowercase().as_str() {
            "closest-side" => ShapeRadius::ClosestSide,
            "farthest-side" => ShapeRadius::FarthestSide,
            _ => ShapeRadius::Length(non_negative(t, ctx)?),
        });
    }
    let center = match position_tokens {
        Some(p) => parse_position(p, ctx)?,
        None => [PositionAxis::center(), PositionAxis::center()],
    };
    Some((radii, center))
}

/// 位置关键字：(轴, 是否从结束边量起)。轴 2 表示 `center`，两个轴都可用。
fn position_keyword(t: &str) -> Option<(usize, bool)> {
    Some(match t.to_ascii_lowercase().as_str() {
        "left" => (0, false),
        "right" => (0, true),
        "top" => (1, false),
        "bottom" => (1, true),
        "center" => (2, false),
        _ => return None,
    })
}

fn keyword_axis((axis, from_end): (usize, bool)) -> PositionAxis {
    if axis == 2 {
        return PositionAxis::center();
    }
    PositionAxis {
        from_end,
        offset: LengthPercentage::ZERO,
    }
}

/// CSS Values 4 `<position>`（基本形状不接受三值写法）。返回 [水平, 垂直]。
fn parse_position(tokens: &[&str], ctx: LengthContext) -> Option<[PositionAxis; 2]> {
    match tokens {
        [one] => {
            if let Some(kw) = position_keyword(one) {
                let axis = keyword_axis(kw);
                return Some(if kw.0 == 1 {
                    [PositionAxis::center(), axis]
                } else {
                    [axis, PositionAxis::center()]
                });
            }
            let x = parse_length_percentage(one, ctx)?;
            Some([
                PositionAxis {
                    from_end: false,
                    offset: x,
                },
                PositionAxis::center(),
            ])
        }
        [a, b] => {
            let (ka, kb) = (position_keyword(a), position_keyword(b));
            match (ka, kb) {
                (Some(ka), Some(kb)) => {
                    // 两个关键字可以交换顺序（`top left`），但不能落在同一轴上。
                    if ka.0 == 1 || kb.0 == 0 {
                        (ka.0 != 1 || kb.0 != 1).then_some(())?;
                        (ka.0 != 0 || kb.0 != 0).then_some(())?;
                        Some([keyword_axis(kb), keyword_axis(ka)])
                    } else {
                        Some([keyword_axis(ka), keyword_axis(kb)])
                    }
                }
                (Some(ka), None) => {
                    (ka.0 != 1).then_some(())?;
                    Some([
                        keyword_axis(ka),
                        PositionAxis {
                            from_end: false,
                            offset: parse_length_percentage(b, ctx)?,
                        },
                    ])
                }
                (None, Some(kb)) => {
                    (kb.0 != 0).then_some(())?;
                    Some([
                        PositionAxis {
                            from_end: false,
                            offset: parse_length_percentage(a, ctx)?,
                        },
                        keyword_axis(kb),
                    ])
                }
                (None, None) => Some([
                    PositionAxis {
                        from_end: false,
                        offset: parse_length_percentage(a, ctx)?,
                    },
                    PositionAxis {
                        from_end: false,
                        offset: parse_length_percentage(b, ctx)?,
                    },
                ]),
            }
        }
        [k1, o1, k2, o2] => {
            let (a1, e1) = position_keyword(k1)?;
            let (a2, e2) = position_keyword(k2)?;
            if a1 == 2 || a2 == 2 || a1 == a2 {
                return None;
            }
            let first = PositionAxis {
                from_end: e1,
                offset: parse_length_percentage(o1, ctx)?,
            };
            let second = PositionAxis {
                from_end: e2,
                offset: parse_length_percentage(o2, ctx)?,
            };
            Some(if a1 == 0 {
                [first, second]
            } else {
                [second, first]
            })
        }
        _ => None,
    }
}

/// 按 margin 简写规则把 1–4 个值展开成四个。
fn expand_four<T: Clone>(v: &[T]) -> Option<[T; 4]> {
    Some(match v {
        [a] => [a.clone(), a.clone(), a.clone(), a.clone()],
        [a, b] => [a.clone(), b.clone(), a.clone(), b.clone()],
        [a, b, c] => [a.clone(), b.clone(), c.clone(), b.clone()],
        [a, b, c, d] => [a.clone(), b.clone(), c.clone(), d.clone()],
        _ => return None,
    })
}

/// 把顶层的 `/` 拆成独立记号，便于 `10px/20px` 与 `10px / 20px` 同样处理。
fn split_slash(tokens: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for t in tokens {
        let mut depth = 0usize;
        let mut cur = String::new();
        for ch in t.chars() {
            match ch {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                '/' if depth == 0 => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                    out.push("/".to_owned());
                    continue;
                }
                _ => {}
            }
            cur.push(ch);
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

/// `inset( <length-percentage>{1,4} [round <border-radius>]? )`。
fn parse_inset(args: &str, ctx: LengthContext) -> Option<BasicShape> {
    let tokens = split_top_level_ws(args);
    let round = tokens.iter().position(|t| t.eq_ignore_ascii_case("round"));
    let (inset_tokens, radius_tokens) = match round {
        Some(i) => (&tokens[..i], &tokens[i + 1..]),
        None => (&tokens[..], &tokens[..0]),
    };
    let insets: Vec<LengthPercentage> = inset_tokens
        .iter()
        .map(|t| parse_length_percentage(t, ctx))
        .collect::<Option<_>>()?;
    let insets = expand_four(&insets)?;
    let radii = if round.is_some() {
        let parts = split_slash(radius_tokens);
        let slash = parts.iter().position(|p| p == "/");
        let (h, v) = match slash {
            Some(i) => (&parts[..i], &parts[i + 1..]),
            None => (&parts[..], &parts[..]),
        };
        let parse = |list: &[String]| -> Option<[LengthPercentage; 4]> {
            let values: Vec<LengthPercentage> = list
                .iter()
                .map(|t| non_negative(t, ctx))
                .collect::<Option<_>>()?;
            // border-radius 简写的顺序是左上、右上、右下、左下，缺省值按对角规则补齐。
            expand_four(&values)
        };
        let (h, v) = (parse(h)?, parse(v)?);
        let [h0, h1, h2, h3] = h;
        let [v0, v1, v2, v3] = v;
        [[h0, v0], [h1, v1], [h2, v2], [h3, v3]]
    } else {
        [const { [LengthPercentage::ZERO; 2] }; 4]
    };
    Some(BasicShape::Inset { insets, radii })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 360.,
            viewport_h: 640.,
            percent_base: None,
        }
    }

    #[test]
    fn parses_basic_shapes_with_reference_box() {
        let s = parse_shape_outside("circle(50% at left 10px top 20%) content-box", ctx()).unwrap();
        let ShapeOutside::Basic { shape, reference } = s else {
            panic!("应为基本形状")
        };
        assert_eq!(reference, ShapeBox::Content);
        let BasicShape::Circle { radius, center } = shape else {
            panic!("应为 circle")
        };
        assert_eq!(radius, ShapeRadius::Length(LengthPercentage::Percent(50.)));
        assert_eq!(center[0].resolve(100.), 10.);
        assert_eq!(center[1].resolve(100.), 20.);
        assert!(parse_shape_outside("ellipse(1px)", ctx()).is_none());
        assert!(matches!(
            parse_shape_outside("border-box", ctx()),
            Some(ShapeOutside::Box(ShapeBox::Border))
        ));
    }

    #[test]
    fn position_keywords_swap_and_offsets_from_end() {
        let p = parse_position(&["bottom", "right"], ctx()).unwrap();
        assert_eq!(p[0].resolve(200.), 200.);
        assert_eq!(p[1].resolve(50.), 50.);
        let p = parse_position(&["right", "10px", "bottom", "25%"], ctx()).unwrap();
        assert_eq!(p[0].resolve(200.), 190.);
        assert_eq!(p[1].resolve(40.), 30.);
        assert!(parse_position(&["left", "right"], ctx()).is_none());
    }

    #[test]
    fn inset_round_and_polygon() {
        let Some(BasicShape::Inset { insets, radii }) =
            parse_basic_shape("inset(10px 20% round 5px 6px/7px)", ctx())
        else {
            panic!("应为 inset")
        };
        assert_eq!(insets[1], LengthPercentage::Percent(20.));
        assert_eq!(insets[3], LengthPercentage::Percent(20.));
        assert_eq!(radii[1][0], LengthPercentage::Px(6.));
        assert_eq!(radii[1][1], LengthPercentage::Px(7.));
        let Some(BasicShape::Polygon { points }) =
            parse_basic_shape("polygon(evenodd, 0 0, 100% 0, 50% 100%)", ctx())
        else {
            panic!("应为 polygon")
        };
        assert_eq!(points.len(), 3);
        assert_eq!(parse_alpha("50%"), Some(0.5));
    }
}
