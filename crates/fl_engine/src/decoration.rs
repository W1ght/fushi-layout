//! CSS Text Decoration 3/4。线型、颜色、粗细和下划线偏移跟随发起装饰的盒
//! （Blink `AppliedTextDecoration`），下划线位置与避让墨迹为继承属性。
//! `-webkit-text-stroke` 同为继承属性，随装饰样式一并继承，见 [`TextStroke`]。
use super::{eval_length_px, split_top_level_ws, CascadedColor, ComputedStyle, LengthContext};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum Pattern {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// `text-decoration-thickness` 的计算值。长度已在声明元素上换算为 px，
/// 百分比留到使用时按装饰盒的字号解析（Blink `TextDecorationThickness`）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Thickness {
    #[default]
    Auto,
    FromFont,
    Px(f64),
    Percent(f64),
}

/// `text-underline-offset` 的计算值。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Offset {
    #[default]
    Auto,
    Px(f64),
    Percent(f64),
}

/// `text-underline-position` 的块向分量。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum Position {
    #[default]
    Auto,
    Under,
    FromFont,
}

/// `text-underline-position` 的竖排分量（`left` / `right`）。横排忽略。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum Side {
    #[default]
    Auto,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum SkipInk {
    #[default]
    Auto,
    None,
    All,
}

impl SkipInk {
    /// CSS Text Decoration 4 的自动避让保持东亚字形下方的线连续。
    /// 对齐 Blink unicode::CanTextDecorationSkipInk；按整形簇原始字符判定，
    /// 不能按段落语言或字体族排除同段的拉丁字形。`all` 不排除任何字符。
    pub(crate) fn excludes(self, ch: char) -> bool {
        self == Self::Auto
            && (crate::text::is_cjk_expansion_char(ch)
                || matches!(ch, '/' | '\\' | '_' | '\u{D7B0}'..='\u{D7FF}' | '\u{10080}'..='\u{100FF}' | '\u{30000}'..='\u{323AF}'))
    }
}

/// `-webkit-text-stroke-width` / `-webkit-text-stroke-color` 的计算值（均为继承属性）。
/// 宽度为 CSS px；颜色的 currentColor 留到使用时解析。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextStroke {
    width: f64,
    color: CascadedColor,
}

impl Default for TextStroke {
    fn default() -> Self {
        Self {
            width: 0.,
            color: CascadedColor::Current,
        }
    }
}

impl TextStroke {
    /// 描边的使用值：宽度为正时返回 `(宽度, 颜色)`。
    #[cfg(test)]
    pub(crate) fn resolve(self, current: [u8; 4]) -> Option<(f64, [u8; 4])> {
        self.cascaded()
            .map(|(width, color)| (width, color.resolve(current)))
    }

    /// 宽度为正时返回 `(宽度, 颜色的级联值)`。
    pub(crate) fn cascaded(self) -> Option<(f64, CascadedColor)> {
        (self.width > 0. && self.width.is_finite()).then_some((self.width, self.color))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Decoration {
    pub pattern: Pattern,
    color: Option<CascadedColor>,
    thickness: Thickness,
    position: Position,
    side: Side,
    offset: Offset,
    pub skip: SkipInk,
    pub(crate) stroke: TextStroke,
}

impl Decoration {
    /// 子元素继承的部分：下划线位置、偏移（继承属性，装饰仍取发起盒的值）、避让墨迹与描边。
    pub(super) fn inherited(self) -> Self {
        Self {
            position: self.position,
            side: self.side,
            offset: self.offset,
            skip: self.skip,
            stroke: self.stroke,
            ..Self::default()
        }
    }

    /// `text-decoration-color` 的级联值（缺省为 currentColor）。
    pub(crate) fn cascaded_color(self) -> CascadedColor {
        self.color.unwrap_or(CascadedColor::Current)
    }

    /// Blink `TextDecorationThickness::Resolve` 加 `TextDecorationInfo::ComputeThickness`：
    /// `auto` 为字号的十分之一，`from-font` 取字体 post 表（缺失时同 auto），
    /// 长度和百分比四舍五入到整数 px；HTML 文字的结果至少为 1px。
    /// `used_size` 是装饰盒主字体的使用字号，`from_font` 是该字体的下划线粗细（px）。
    pub fn thickness(self, used_size: f64, from_font: Option<f64>) -> f64 {
        let auto = used_size / 10.;
        let value = match self.thickness {
            Thickness::Auto => auto,
            Thickness::FromFont => from_font.unwrap_or(auto),
            Thickness::Percent(ratio) => (used_size * ratio).round(),
            Thickness::Px(px) => px.round(),
        };
        if value.is_finite() {
            value.max(1.)
        } else {
            1.
        }
    }

    /// Blink `TextDecorationOffset::StyleUnderlineOffsetToPixels`。返回 `(px, 是否 auto)`；
    /// 百分比相对计算字号。
    pub fn underline_offset(self, computed_size: f64) -> (f64, bool) {
        match self.offset {
            Offset::Auto => (0., true),
            Offset::Px(px) => (px, false),
            Offset::Percent(ratio) => (computed_size * ratio, false),
        }
    }

    pub fn position(self) -> Position {
        self.position
    }

    pub fn side(self) -> Side {
        self.side
    }
}

fn pattern(token: &str) -> Option<Pattern> {
    match token {
        "solid" => Some(Pattern::Solid),
        "double" => Some(Pattern::Double),
        "dashed" => Some(Pattern::Dashed),
        "dotted" => Some(Pattern::Dotted),
        "wavy" => Some(Pattern::Wavy),
        _ => None,
    }
}

fn percentage(token: &str) -> Option<f64> {
    let value = token.strip_suffix('%')?.parse::<f64>().ok()?;
    value.is_finite().then_some(value / 100.)
}

fn px(token: &str, ctx: LengthContext) -> Option<f64> {
    eval_length_px(
        token,
        LengthContext {
            percent_base: Some(ctx.em),
            ..ctx
        },
    )
    .filter(|v| v.is_finite())
}

fn thickness(token: &str, ctx: LengthContext) -> Option<Thickness> {
    match token {
        "auto" => Some(Thickness::Auto),
        "from-font" => Some(Thickness::FromFont),
        _ if token.ends_with('%') => percentage(token)
            .filter(|n| *n >= 0.)
            .map(Thickness::Percent),
        _ => px(token, ctx).filter(|n| *n >= 0.).map(Thickness::Px),
    }
}

/// `auto | [ from-font | under ] || [ left | right ]`。重复或冲突的分量使声明无效。
fn underline_position(val: &str) -> Option<(Position, Side)> {
    if val == "auto" {
        return Some((Position::Auto, Side::Auto));
    }
    let (mut block, mut side) = (None, None);
    for token in val.split_ascii_whitespace() {
        match token {
            "under" | "from-font" if block.is_none() => {
                block = Some(if token == "under" {
                    Position::Under
                } else {
                    Position::FromFont
                })
            }
            "left" | "right" if side.is_none() => {
                side = Some(if token == "left" {
                    Side::Left
                } else {
                    Side::Right
                })
            }
            _ => return None,
        }
    }
    if block.is_none() && side.is_none() {
        return None;
    }
    Some((block.unwrap_or_default(), side.unwrap_or_default()))
}

/// Blink `StyleBuilderConverter::ConvertTextStrokeWidth`：关键字按边框线宽
/// （thin 1、medium 3、thick 5）除以 48 后以 em 计，长度直接换算为 px；不接受负值和百分比。
fn stroke_width(token: &str, ctx: LengthContext) -> Option<f64> {
    let keyword = match token {
        "thin" => Some(1.),
        "medium" => Some(3.),
        "thick" => Some(5.),
        _ => None,
    };
    if let Some(multiplier) = keyword {
        return Some(multiplier / 48. * ctx.em);
    }
    if token.ends_with('%') {
        return None;
    }
    eval_length_px(token, ctx).filter(|v| v.is_finite() && *v >= 0.)
}

fn lines(style: &ComputedStyle) -> u8 {
    u8::from(style.text_underline)
        | (u8::from(style.text_overline) << 1)
        | (u8::from(style.text_line_through) << 2)
}

fn set_lines(style: &mut ComputedStyle, bits: u8) {
    style.text_underline = bits & 1 != 0;
    style.text_overline = bits & 2 != 0;
    style.text_line_through = bits & 4 != 0;
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
    ctx: LengthContext,
) {
    let lower = value.trim().to_ascii_lowercase();
    let val = lower.as_str();
    let inherited = matches!(
        key,
        "text-underline-offset"
            | "text-underline-position"
            | "text-decoration-skip-ink"
            | "-webkit-text-stroke"
            | "-webkit-text-stroke-width"
            | "-webkit-text-stroke-color"
    );
    let inherit = val == "inherit" || val == "unset" && inherited;
    let reset = matches!(val, "initial" | "unset" | "inherit");
    let basis = if inherit {
        parent.decoration
    } else {
        Decoration::default()
    };
    let mut d = style.decoration;
    match key {
        "text-underline-position" => {
            if reset {
                d.position = basis.position;
                d.side = basis.side;
            } else {
                let Some((position, side)) = underline_position(val) else {
                    return;
                };
                d.position = position;
                d.side = side;
            }
        }
        "text-underline-offset" => {
            d.offset = if reset {
                basis.offset
            } else if val == "auto" {
                Offset::Auto
            } else if let Some(p) = percentage(val) {
                Offset::Percent(p)
            } else if let Some(v) = px(val, ctx) {
                Offset::Px(v)
            } else {
                return;
            };
        }
        "text-decoration-skip-ink" => {
            d.skip = if reset {
                basis.skip
            } else {
                match val {
                    "auto" => SkipInk::Auto,
                    "all" => SkipInk::All,
                    "none" => SkipInk::None,
                    _ => return,
                }
            }
        }
        "-webkit-text-stroke-width" => {
            d.stroke.width = if reset {
                basis.stroke.width
            } else if let Some(w) = stroke_width(val, ctx) {
                w
            } else {
                return;
            };
        }
        "-webkit-text-stroke-color" => {
            d.stroke.color = if reset {
                basis.stroke.color
            } else if let Some(c) = CascadedColor::parse(val) {
                c
            } else {
                return;
            };
        }
        "-webkit-text-stroke" => {
            if reset {
                d.stroke = basis.stroke;
            } else {
                // `<line-width> || <color>`，缺省分量回到初始值。
                let (mut width, mut color) = (None, None);
                let tokens = split_top_level_ws(val);
                if tokens.is_empty() {
                    return;
                }
                for token in tokens {
                    if let Some(w) = stroke_width(token, ctx) {
                        if width.replace(w).is_some() {
                            return;
                        }
                    } else if let Some(c) = CascadedColor::parse(token) {
                        if color.replace(c).is_some() {
                            return;
                        }
                    } else {
                        return;
                    }
                }
                d.stroke = TextStroke {
                    width: width.unwrap_or(0.),
                    color: color.unwrap_or(CascadedColor::Current),
                };
            }
        }
        "text-decoration-color" => {
            d.color = if reset {
                basis.color
            } else {
                let Some(value) = CascadedColor::parse(val) else {
                    return;
                };
                Some(value)
            }
        }
        "text-decoration-style" => {
            if reset {
                d.pattern = basis.pattern
            } else if let Some(p) = pattern(val) {
                d.pattern = p
            } else {
                return;
            }
        }
        "text-decoration-thickness" => {
            if reset {
                d.thickness = basis.thickness
            } else if let Some(t) = thickness(val, ctx) {
                d.thickness = t
            } else {
                return;
            }
        }
        "text-decoration" | "text-decoration-line" => {
            let shorthand = key == "text-decoration";
            if reset {
                set_lines(style, if inherit { lines(parent) } else { 0 });
                if shorthand {
                    d.pattern = basis.pattern;
                    d.color = basis.color;
                    d.thickness = basis.thickness;
                }
            } else {
                // 先校验完整值。重复分量或非法关键字使整条声明无效，不能只提交部分样式。
                let (mut bits, mut paint, mut stroke, mut weight) = (0u8, None, None, None);
                let tokens = split_top_level_ws(val);
                if tokens.is_empty() {
                    return;
                }
                for token in tokens {
                    let flag = match token {
                        "underline" => 1,
                        "overline" => 2,
                        "line-through" => 4,
                        "blink" => 8,
                        "none" => 16,
                        _ if shorthand => {
                            if let Some(c) = CascadedColor::parse(token) {
                                if paint.replace(c).is_some() {
                                    return;
                                }
                            } else if let Some(p) = pattern(token) {
                                if stroke.replace(p).is_some() {
                                    return;
                                }
                            } else if let Some(t) = thickness(token, ctx) {
                                if weight.replace(t).is_some() {
                                    return;
                                }
                            } else {
                                return;
                            }
                            continue;
                        }
                        _ => return,
                    };
                    if bits & flag != 0 {
                        return;
                    }
                    bits |= flag;
                }
                if bits & 16 != 0 && bits != 16 {
                    return;
                }
                set_lines(style, bits);
                if shorthand {
                    d.pattern = stroke.unwrap_or_default();
                    d.color = paint;
                    d.thickness = weight.unwrap_or_default();
                }
            }
        }
        _ => return,
    }
    style.decoration = d;
}
