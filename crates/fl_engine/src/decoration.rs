//! CSS Text Decoration 3/4。线型、颜色和粗细跟随发起装饰的盒，
//! 偏移、位置与避让墨迹为继承属性。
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

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Thickness {
    #[default]
    Auto,
    FromFont,
    Px(f64),
    Percent(f64),
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Offset {
    #[default]
    Auto,
    Px(f64),
    Percent(f64),
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Position {
    #[default]
    Auto,
    Under,
    FromFont,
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
    /// 不能按段落语言或字体族排除同段的拉丁字形。
    pub(crate) fn excludes(self, ch: char) -> bool {
        self == Self::Auto
            && (crate::text::is_cjk_expansion_char(ch)
                || matches!(ch, '/' | '\\' | '_' | '\u{D7B0}'..='\u{D7FF}' | '\u{10080}'..='\u{100FF}' | '\u{30000}'..='\u{323AF}'))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Decoration {
    pub pattern: Pattern,
    color: Option<CascadedColor>,
    thickness: Thickness,
    position: Position,
    offset: Offset,
    pub skip: SkipInk,
}

impl Decoration {
    pub(super) fn inherited(self) -> Self {
        Self {
            position: self.position,
            offset: self.offset,
            skip: self.skip,
            ..Self::default()
        }
    }

    pub fn color(self, color: [u8; 4]) -> [u8; 4] {
        self.color.unwrap_or(CascadedColor::Current).resolve(color)
    }

    pub fn thickness(self, size: f64, from_font: Option<f64>) -> f64 {
        match self.thickness {
            Thickness::Auto => (size / 10.).max(1.),
            Thickness::FromFont => from_font.unwrap_or(size / 10.).max(1.),
            Thickness::Percent(ratio) => size * ratio,
            Thickness::Px(px) => px,
        }
    }

    pub fn underline(self, size: f64, descent: f64, from_font: Option<f64>, width: f64) -> f64 {
        let under = if self.position == Position::Under {
            descent.floor() + 1.
        } else {
            0.
        };
        match self.offset {
            Offset::Auto => match self.position {
                Position::Under => under,
                Position::FromFont => from_font.unwrap_or(width / 2.).round(),
                // 默认下划线至少离开基线半个笔宽，并向远离墨迹的一侧取整。
                Position::Auto => (width / 2.).ceil(),
            },
            Offset::Percent(ratio) => under + size * ratio,
            Offset::Px(px) => under + px,
        }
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
        "text-underline-offset" | "text-underline-position" | "text-decoration-skip-ink"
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
            d.position = if reset {
                basis.position
            } else {
                match val {
                    "auto" | "left" | "right" => Position::Auto,
                    "under" | "under left" | "under right" | "left under" | "right under" => {
                        Position::Under
                    }
                    "from-font" => Position::FromFont,
                    _ => return,
                }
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
