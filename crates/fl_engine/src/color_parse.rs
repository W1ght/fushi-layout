//! CSS Color 4 / 5 的颜色值语法与求值：`rgb()` / `hsl()` / `hwb()` / `lab()` / `lch()` /
//! `oklab()` / `oklch()` / `color()`、相对颜色语法（`from`）、`color-mix()`、`light-dark()`、
//! `alpha()`、`contrast-color()` 与系统颜色。
//!
//! 解析规则移植 Blink `ColorFunctionParser`（css_color_function_parser.cc）、
//! `ConsumeColorMixFunction` / `ConsumeColorInterpolationSpace`（css_parsing_utils.cc）、
//! `CSSColorMixValue::NormalizePercentages` 与 `StyleColor::Unresolved*::Resolve`（style_color.cc）。
//! 颜色运算见 [`super::color_space`]。
//!
//! 依赖上下文的部分：
//! - `light-dark()` 与系统颜色取元素的使用配色（`color-scheme`）。级联在求值每个元素前调用
//!   [`set_dark_scheme`]，解析时直接代入，与 Blink 在计算值阶段按 `UsedColorScheme()` 解析一致。
//! - 系统颜色还取决于参考端平台：Chrome 经 `ui::ColorProvider` 给出 CSS 系统颜色，Linux 用
//!   `CompleteDefaultCssSystemColorDefinition` 的默认值，Windows 浅色模式改用系统原生颜色
//!   （`MapNativeColorsToCssSystemColors`）。平台跟随字形度量后端（参考端平台的同一开关）。
//! - 含 `currentColor` 的函数要到使用值阶段才能求值，解析结果是 [`Parsed::Deferred`]，
//!   由 [`resolve_deferred`] 按元素 `color` 的全精度值（[`Color`]，不是量化后的 8 位值）求值，
//!   与 Blink 把 `ComputedStyle::Color()` 的 `blink::Color` 直接交给
//!   `StyleColor::UnresolvedColorFunction::Resolve` 一致。

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use super::color_space::{blend_with_white, Color, HueMethod, Space};
use crate::glyph_metrics::{backend, GlyphMetricsBackend};

thread_local! {
    static DARK_SCHEME: Cell<bool> = const { Cell::new(false) };
}

/// 设置当前线程正在级联的元素的使用配色（`true` 为深色），返回原值。
pub(super) fn set_dark_scheme(dark: bool) -> bool {
    DARK_SCHEME.with(|cell| cell.replace(dark))
}

fn dark_scheme() -> bool {
    DARK_SCHEME.with(Cell::get)
}

/// 颜色值的解析结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Parsed {
    /// 已完全求值的颜色。
    Color(Color),
    /// 单独的 `currentColor`。
    Current,
    /// 含 `currentColor` 的颜色函数，等使用值阶段求值。
    Deferred(DeferredId),
}

/// 待求值颜色函数的编号（进程内去重登记，见 [`resolve_deferred`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DeferredId(u32);

/// 解析一个完整的 `<color>` 值；语法无效返回 `None`。
pub(super) fn parse(raw: &str) -> Option<Parsed> {
    let tokens = lex(raw.trim())?;
    let mut p = Parser {
        t: &tokens,
        i: 0,
        depth: 0,
    };
    let node = p.color()?;
    if p.i != tokens.len() {
        return None;
    }
    Some(match node {
        Node::Abs(c) => Parsed::Color(c),
        Node::Current => Parsed::Current,
        other => Parsed::Deferred(intern(other)),
    })
}

/// 以 `current`（元素 `color` 的全精度值）求值一个待求值颜色函数。
pub(super) fn resolve_deferred(id: DeferredId, current: Color) -> Color {
    let node = registry()
        .lock()
        .ok()
        .and_then(|reg| reg.nodes.get(id.0 as usize).cloned());
    node.map_or(current, |n| n.resolve(current))
}

#[derive(Default)]
struct Registry {
    nodes: Vec<Node>,
    index: HashMap<String, u32>,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

/// 按结构去重登记。编号只作标识，求值结果与登记顺序无关。
fn intern(node: Node) -> DeferredId {
    let key = format!("{node:?}");
    let Ok(mut reg) = registry().lock() else {
        return DeferredId(u32::MAX);
    };
    if let Some(&id) = reg.index.get(&key) {
        return DeferredId(id);
    }
    let id = reg.nodes.len() as u32;
    reg.nodes.push(node);
    reg.index.insert(key, id);
    DeferredId(id)
}

// ───────────────────────────── 系统颜色 ─────────────────────────────

/// CSS Color 4 §6.2 系统颜色（含已废弃的别名）在给定配色下的值。
/// Chrome 158：`LayoutTheme::SystemColorFromColorProvider` / `DefaultSystemColor`。
pub(super) fn system_color(name: &str, dark: bool) -> Option<[u8; 4]> {
    // Windows 原生颜色只在浅色模式映射（ui/color/win/css_system_color_mixer_win.cc），
    // 取 Windows 10 / 11 默认主题的 GetSysColor 值。
    let win = !dark && backend() == GlyphMetricsBackend::DirectWrite;
    let pick = |light: u32, dark_value: u32| if dark { dark_value } else { light };
    let btn_face = if win {
        0xF0F0F0
    } else {
        pick(0xEFEFEF, 0x6B6B6B)
    };
    let btn_text = pick(0x000000, 0xFFFFFF);
    let window = pick(0xFFFFFF, 0x121212);
    let window_text = pick(0x000000, 0xFFFFFF);
    let field = if win {
        window
    } else {
        pick(0xFFFFFF, 0x3B3B3B)
    };
    let gray = if win { 0x6D6D6D } else { 0x808080 };
    let highlight = if win { 0x0078D7 } else { 0x1967D2 };
    let hotlight = if win {
        0x0066CC
    } else {
        pick(0x0000EE, 0x9E9EFF)
    };
    let visited = if win {
        hotlight
    } else {
        pick(0x551A8B, 0xD0ADF0)
    };
    let active = if win { hotlight } else { 0xFF0000 };
    let rgb = match name {
        "activetext" => active,
        "buttonface" | "buttonhighlight" | "buttonshadow" | "threedface" => btn_face,
        "buttonborder" | "buttontext" | "activeborder" | "inactiveborder" | "threeddarkshadow"
        | "threedhighlight" | "threedlightshadow" | "threedshadow" | "windowframe" => btn_text,
        "field" => field,
        "fieldtext" => window_text,
        "graytext" => gray,
        "highlight" => {
            let [_, r, g, b] = u32::to_be_bytes(highlight);
            return Some(blend_with_white([r, g, b, 255]));
        }
        "highlighttext" => 0xFFFFFF,
        "linktext" => hotlight,
        "visitedtext" => visited,
        "canvas" | "activecaption" | "appworkspace" | "background" | "inactivecaption"
        | "infobackground" | "menu" | "scrollbar" | "window" => window,
        "canvastext" | "captiontext" | "infotext" | "menutext" | "windowtext" => window_text,
        // 以下不经 ColorProvider，走 DefaultSystemColor。
        // AccentColor 关键字在 Linux / Windows 上稳定开放；普通网页不暴露系统强调色，取默认值。
        "accentcolor" => 0x0075FF,
        // GetRelativeLuminance4f 的结果在 [0, 1]，与 128 比较恒为真，所以总是白色。
        "accentcolortext" => 0xFFFFFF,
        "mark" => 0xFFFF00,
        "marktext" => 0x000000,
        "selecteditem" => pick(0x1967D2, 0x99C8FF),
        "selecteditemtext" => pick(0xFFFFFF, 0x3B3B3B),
        "inactivecaptiontext" => 0x808080,
        _ => return None,
    };
    let [_, r, g, b] = rgb.to_be_bytes();
    Some([r, g, b, 255])
}

// ───────────────────────────── 词法 ─────────────────────────────

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Func(String),
    /// 数值与单位（空串为纯数字，`%` 为百分比）。
    Num(f64, String),
    Hash(String),
    Comma,
    Slash,
    Open,
    Close,
    Delim(char),
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

fn is_name(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '-'
}

fn lex(s: &str) -> Option<Vec<Tok>> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let digit_at = |j: usize| chars.get(j).is_some_and(char::is_ascii_digit);
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let starts_number = c.is_ascii_digit()
            || (c == '.' && digit_at(i + 1))
            || ((c == '+' || c == '-')
                && (digit_at(i + 1) || (chars.get(i + 1) == Some(&'.') && digit_at(i + 2))));
        if starts_number {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            // 指数部分：e / E 后必须跟数字（可带符号），否则 e 属于单位。
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let sign = matches!(chars.get(i + 1), Some('+' | '-'));
                if digit_at(i + 1 + usize::from(sign)) {
                    i += 1 + usize::from(sign);
                    while digit_at(i) {
                        i += 1;
                    }
                }
            }
            let text: String = chars[start..i].iter().collect();
            let value = text.parse::<f64>().ok()?;
            let unit = if chars.get(i) == Some(&'%') {
                i += 1;
                "%".to_owned()
            } else {
                let u0 = i;
                while i < chars.len() && is_name(chars[i]) {
                    i += 1;
                }
                chars[u0..i].iter().collect::<String>().to_ascii_lowercase()
            };
            out.push(Tok::Num(value, unit));
            continue;
        }
        let starts_ident = is_name_start(c)
            || (c == '-'
                && chars
                    .get(i + 1)
                    .is_some_and(|&n| is_name_start(n) || n == '-'));
        if starts_ident {
            let start = i;
            while i < chars.len() && is_name(chars[i]) {
                i += 1;
            }
            let name = chars[start..i]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase();
            if chars.get(i) == Some(&'(') {
                i += 1;
                out.push(Tok::Func(name));
            } else {
                out.push(Tok::Ident(name));
            }
            continue;
        }
        match c {
            '#' => {
                let start = i + 1;
                i += 1;
                while i < chars.len() && is_name(chars[i]) {
                    i += 1;
                }
                out.push(Tok::Hash(chars[start..i].iter().collect()));
                continue;
            }
            ',' => out.push(Tok::Comma),
            '/' => out.push(Tok::Slash),
            '(' => out.push(Tok::Open),
            ')' => out.push(Tok::Close),
            '+' | '-' | '*' => out.push(Tok::Delim(c)),
            _ => return None,
        }
        i += 1;
    }
    Some(out)
}

// ───────────────────────────── 语法树 ─────────────────────────────

/// 数学表达式（`calc()` / `min()` / `max()` / `clamp()` 与相对颜色的通道关键字）。
/// 角度在解析时换算成度。
#[derive(Clone, Debug)]
enum Calc {
    Num(f64),
    Pct(f64),
    /// 通道关键字：0–2 为三个分量，3 为 alpha。
    Kw(usize),
    Add(Box<Calc>, Box<Calc>),
    Sub(Box<Calc>, Box<Calc>),
    Mul(Box<Calc>, Box<Calc>),
    Div(Box<Calc>, Box<Calc>),
    Min(Vec<Calc>),
    Max(Vec<Calc>),
    Clamp(Box<Calc>, Box<Calc>, Box<Calc>),
}

impl Calc {
    /// 百分比按 `base` 解析（Blink `CalculationValue::Evaluate(max_value)`）；`none` 的关键字按 0。
    fn eval(&self, base: f64, kw: &[Option<f64>; 4]) -> f64 {
        match self {
            Calc::Num(v) => *v,
            Calc::Pct(v) => v / 100.0 * base,
            Calc::Kw(i) => kw[*i].unwrap_or(0.0),
            Calc::Add(a, b) => a.eval(base, kw) + b.eval(base, kw),
            Calc::Sub(a, b) => a.eval(base, kw) - b.eval(base, kw),
            Calc::Mul(a, b) => a.eval(base, kw) * b.eval(base, kw),
            Calc::Div(a, b) => a.eval(base, kw) / b.eval(base, kw),
            Calc::Min(v) => v
                .iter()
                .map(|c| c.eval(base, kw))
                .fold(f64::INFINITY, f64::min),
            Calc::Max(v) => v
                .iter()
                .map(|c| c.eval(base, kw))
                .fold(f64::NEG_INFINITY, f64::max),
            Calc::Clamp(lo, v, hi) => {
                let lo = lo.eval(base, kw);
                v.eval(base, kw).min(hi.eval(base, kw)).max(lo)
            }
        }
    }

    fn has_percent(&self) -> bool {
        match self {
            Calc::Pct(_) => true,
            Calc::Num(_) | Calc::Kw(_) => false,
            Calc::Add(a, b) | Calc::Sub(a, b) | Calc::Mul(a, b) | Calc::Div(a, b) => {
                a.has_percent() || b.has_percent()
            }
            Calc::Min(v) | Calc::Max(v) => v.iter().any(Calc::has_percent),
            Calc::Clamp(a, b, c) => a.has_percent() || b.has_percent() || c.has_percent(),
        }
    }
}

/// 一个通道：`none` 或表达式。
#[derive(Clone, Debug)]
enum Chan {
    None,
    Expr(Calc),
}

impl Chan {
    /// Blink `ToChannelValue`：只有一个通道关键字时原样取其值（`none` 仍为缺失）。
    fn value(&self, base: f64, kw: &[Option<f64>; 4]) -> Option<f64> {
        match self {
            Chan::None => None,
            Chan::Expr(Calc::Kw(i)) => kw[*i],
            Chan::Expr(c) => {
                let base = if base.is_nan() {
                    f64::from(f32::MAX)
                } else {
                    base
                };
                // `CalculationValue::Evaluate`：结果为 NaN 时记 0（“Censor NaN”），再 `ClampTo<float>`。
                let v = c.eval(base, kw);
                let max = f64::from(f32::MAX);
                Some(if v.is_nan() { 0.0 } else { v.clamp(-max, max) })
            }
        }
    }
}

/// 绝对颜色语法里 calc() 通道的求值结果：NaN 记 0。Blink 在解析期可解的单值 calc 经
/// `ClampedDoubleValue`（百分比）或 `Color::ResolveNonFiniteValues`（计算值阶段）、
/// 其余经 `CSSMathFunctionValue::ComputeNumber` 的 `CSSValueClampingUtils::ClampDouble`
/// 落到同一结果：`calc(NaN)` 的计算值为 0；±∞ 保留，交给各颜色空间的钳制。
fn censor_nan(v: f64) -> f64 {
    if v.is_nan() {
        0.0
    } else {
        v
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChanType {
    None,
    Number,
    Percent,
}

#[derive(Clone, Debug)]
enum Node {
    Abs(Color),
    Current,
    Mix {
        space: Space,
        hue: HueMethod,
        a: Box<Node>,
        b: Box<Node>,
        amount: f32,
        alpha_mult: f32,
    },
    Relative {
        origin: Box<Node>,
        space: Space,
        ch: Box<[Chan; 3]>,
        /// `None`：未写 alpha，沿用 `alpha` 关键字。
        alpha: Option<Chan>,
    },
    AlphaFn {
        origin: Box<Node>,
        alpha: Chan,
    },
    /// `contrast-color(<color>)`。
    Contrast(Box<Node>),
}

impl Node {
    fn resolve(&self, current: Color) -> Color {
        match self {
            Node::Abs(c) => *c,
            Node::Current => current,
            Node::Mix {
                space,
                hue,
                a,
                b,
                amount,
                alpha_mult,
            } => Color::mix(
                *space,
                Some(*hue),
                a.resolve(current),
                b.resolve(current),
                *amount,
                *alpha_mult,
            ),
            Node::Relative {
                origin,
                space,
                ch,
                alpha,
            } => resolve_relative(origin.resolve(current), *space, ch, alpha.as_ref()),
            Node::AlphaFn { origin, alpha } => {
                let o = origin.resolve(current);
                let kw = [None, None, None, opt(o.alpha, o.alpha_none)];
                let a = alpha.value(1.0, &kw).map(|v| v.clamp(0.0, 1.0));
                Color::from_space(
                    o.space,
                    [0, 1, 2].map(|i| (!o.none[i]).then_some(o.p[i])),
                    a.map(|v| v as f32),
                )
            }
            Node::Contrast(param) => Color::from_rgba8(super::contrast_color::resolve(
                param.resolve(current).to_rgba8(),
            )),
        }
    }

    fn has_current(&self) -> bool {
        match self {
            Node::Abs(_) => false,
            Node::Current => true,
            Node::Mix { a, b, .. } => a.has_current() || b.has_current(),
            Node::Relative { origin, .. } | Node::AlphaFn { origin, .. } => origin.has_current(),
            Node::Contrast(param) => param.has_current(),
        }
    }

    /// 不含 `currentColor` 的函数在解析时直接求值。
    fn fold(self) -> Node {
        if self.has_current() {
            self
        } else {
            Node::Abs(self.resolve(Color::from_rgba8([0, 0, 0, 255])))
        }
    }
}

fn opt(v: f32, none: bool) -> Option<f64> {
    (!none).then_some(f64::from(v))
}

/// Blink `ColorFunction::MetadataForColorSpace` 的百分比基准。
fn percent_base(space: Space) -> [f64; 3] {
    match space {
        Space::SrgbLegacy => [255.0; 3],
        Space::Hsl | Space::Hwb => [f64::NAN, 100.0, 100.0],
        Space::Lab => [100.0, 125.0, 125.0],
        Space::Oklab => [1.0, 0.4, 0.4],
        Space::Lch => [100.0, 150.0, f64::NAN],
        Space::Oklch => [1.0, 0.4, f64::NAN],
        _ => [1.0; 3],
    }
}

/// 相对颜色语法的通道关键字。
fn channel_names(space: Space) -> [&'static str; 3] {
    match space {
        Space::Hsl => ["h", "s", "l"],
        Space::Hwb => ["h", "w", "b"],
        Space::Lab | Space::Oklab => ["l", "a", "b"],
        Space::Lch | Space::Oklch => ["l", "c", "h"],
        Space::XyzD50 | Space::XyzD65 => ["x", "y", "z"],
        _ => ["r", "g", "b"],
    }
}

/// Blink `ColorFunctionParser::MakePerColorSpaceAdjustments`。
fn adjust(
    relative: bool,
    legacy: bool,
    space: Space,
    ch: &mut [Option<f64>; 3],
    alpha: &mut Option<f64>,
) {
    if let Some(h) = space.hue_index() {
        if let Some(v) = ch[h].as_mut() {
            if !v.is_finite() {
                *v = 0.0;
            }
            *v = ((*v % 360.0) + 360.0) % 360.0;
        }
    }
    if space == Space::SrgbLegacy {
        for v in ch.iter_mut().flatten() {
            if !v.is_finite() {
                *v = if *v > 0.0 { 255.0 } else { 0.0 };
            } else if !relative {
                *v = v.clamp(0.0, 255.0);
            }
        }
        if legacy {
            if let Some(a) = alpha.as_mut() {
                *a = (*a * 255.0).round() / 255.0;
            }
        }
    }
    if matches!(space, Space::Hsl | Space::Hwb) {
        for v in ch.iter_mut().skip(1).flatten() {
            let mut val = *v / 100.0;
            if legacy {
                val = val.clamp(0.0, 1.0);
            } else if !relative {
                val = val.max(0.0);
            }
            *v = val;
        }
    }
}

fn to_f32(v: Option<f64>) -> Option<f32> {
    v.map(|x| x as f32)
}

/// Blink `StyleColor::UnresolvedRelativeColor::Resolve`。
fn resolve_relative(origin: Color, space: Space, ch: &[Chan; 3], alpha: Option<&Chan>) -> Color {
    let mut o = origin;
    o.convert_for_interpolation(space);
    let mut kw32 = [
        (!o.none[0]).then_some(o.p[0]),
        (!o.none[1]).then_some(o.p[1]),
        (!o.none[2]).then_some(o.p[2]),
        (!o.alpha_none).then_some(o.alpha),
    ];
    if matches!(space, Space::Hsl | Space::Hwb) {
        // `value * 100`：单精度乘法。
        kw32[1] = kw32[1].map(|v| v * 100.0);
        kw32[2] = kw32[2].map(|v| v * 100.0);
    }
    let kw = kw32.map(|v| v.map(f64::from));
    let base = percent_base(space);
    let mut params = [0, 1, 2].map(|i| ch[i].value(base[i], &kw));
    let mut a = match alpha {
        Some(c) => c.value(1.0, &kw),
        None => kw[3],
    };
    adjust(true, false, space, &mut params, &mut a);
    Color::from_space(space, params.map(to_f32), to_f32(a))
}

// ───────────────────────────── 语法分析 ─────────────────────────────

struct Parser<'a> {
    t: &'a [Tok],
    i: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 32;

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.peek() == Some(tok) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn eat_ident(&mut self, name: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Ident(n)) if n == name) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    /// `<color>`：失败时不移动位置。
    fn color(&mut self) -> Option<Node> {
        let start = self.i;
        let r = self.color_inner();
        if r.is_none() {
            self.i = start;
        }
        r
    }

    fn color_inner(&mut self) -> Option<Node> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        let tok = self.peek()?.clone();
        self.i += 1;
        self.depth += 1;
        let node = match tok {
            Tok::Ident(name) => self.keyword(&name),
            Tok::Hash(hex) => super::css_colors::named_color(&format!("#{hex}"))
                .map(|c| Node::Abs(Color::from_rgba8(c))),
            Tok::Func(name) => match name.as_str() {
                "rgb" | "rgba" | "hsl" | "hsla" | "hwb" | "lab" | "lch" | "oklab" | "oklch"
                | "color" => self.color_function(&name),
                "color-mix" => self.color_mix(),
                "light-dark" => self.light_dark(),
                "alpha" => self.alpha_function(),
                "contrast-color" => self.contrast_color(),
                _ => None,
            },
            _ => None,
        };
        self.depth -= 1;
        node
    }

    fn keyword(&mut self, name: &str) -> Option<Node> {
        if name == "currentcolor" {
            return Some(Node::Current);
        }
        if let Some(c) = super::css_colors::named_color(name) {
            return Some(Node::Abs(Color::from_rgba8(c)));
        }
        system_color(name, dark_scheme()).map(|c| Node::Abs(Color::from_rgba8(c)))
    }

    /// `light-dark(<color>, <color>)`：按元素使用配色取其一。
    fn light_dark(&mut self) -> Option<Node> {
        let light = self.color()?;
        if !self.eat(&Tok::Comma) {
            return None;
        }
        let dark = self.color()?;
        if !self.eat(&Tok::Close) {
            return None;
        }
        Some(if dark_scheme() { dark } else { light })
    }

    /// `alpha(from <color> / <alpha>)`（CSS Color 5 相对 alpha，Chrome 158 要求写出 alpha）。
    fn alpha_function(&mut self) -> Option<Node> {
        if !self.eat_ident("from") {
            return None;
        }
        let origin = self.color()?;
        if !self.eat(&Tok::Slash) {
            return None;
        }
        let (alpha, _) = self.alpha_channel(&["alpha"], true)?;
        if !self.eat(&Tok::Close) {
            return None;
        }
        Some(
            Node::AlphaFn {
                origin: Box::new(origin),
                alpha,
            }
            .fold(),
        )
    }

    /// `contrast-color(<color>)`：恰好一个颜色参数（`ConsumeContrastColorFunction`）。
    fn contrast_color(&mut self) -> Option<Node> {
        let param = self.color()?;
        if !self.eat(&Tok::Close) {
            return None;
        }
        Some(Node::Contrast(Box::new(param)).fold())
    }

    /// `color-mix([in <space> [<hue> hue]] ,? <color> <pct>?, <color> <pct>?)`。
    fn color_mix(&mut self) -> Option<Node> {
        let mut space = Space::Oklab;
        let mut hue = HueMethod::Shorter;
        if self.eat_ident("in") {
            let Some(Tok::Ident(name)) = self.peek().cloned() else {
                return None;
            };
            space = interpolation_space(&name)?;
            self.i += 1;
            if space.hue_index().is_some() {
                let method = match self.peek() {
                    Some(Tok::Ident(m)) => hue_method(m),
                    _ => None,
                };
                if let Some(m) = method {
                    self.i += 1;
                    if !self.eat_ident("hue") {
                        return None;
                    }
                    hue = m;
                }
            }
            if !self.eat(&Tok::Comma) {
                return None;
            }
        }
        let (c1, p1) = self.mix_operand()?;
        if !self.eat(&Tok::Comma) {
            return None;
        }
        let (c2, p2) = self.mix_operand()?;
        if !self.eat(&Tok::Close) {
            return None;
        }
        let (amount, alpha_mult) = normalize_percentages(p1, p2);
        Some(
            Node::Mix {
                space,
                hue,
                a: Box::new(c1),
                b: Box::new(c2),
                amount: amount as f32,
                alpha_mult: alpha_mult as f32,
            }
            .fold(),
        )
    }

    /// 混合项：颜色与可选百分比，顺序不限；字面量超出 [0%, 100%] 无效（calc 不检查）。
    fn mix_operand(&mut self) -> Option<(Node, Option<f64>)> {
        let mut color = self.color();
        let pct = self.mix_percent()?;
        if color.is_none() {
            color = Some(self.color()?);
        }
        Some((color?, pct.map(|(v, _)| v)))
    }

    /// 返回 `Some(None)` 表示没有百分比；`None` 表示无效。
    #[allow(clippy::option_option)]
    fn mix_percent(&mut self) -> Option<Option<(f64, bool)>> {
        match self.peek().cloned() {
            Some(Tok::Num(v, unit)) if unit == "%" => {
                self.i += 1;
                if !(0.0..=100.0).contains(&v) {
                    return None;
                }
                Some(Some((v, true)))
            }
            Some(Tok::Func(f)) if is_math_function(&f) => {
                let start = self.i;
                self.i += 1;
                let Some(expr) = self.math_function(&f, &[]) else {
                    self.i = start;
                    return Some(None);
                };
                if !expr.has_percent() {
                    return None;
                }
                Some(Some((expr.eval(100.0, &[None; 4]), false)))
            }
            _ => Some(None),
        }
    }

    /// `rgb()` 等颜色函数（Blink `ConsumeFunctionalSyntaxColor`）。
    fn color_function(&mut self, name: &str) -> Option<Node> {
        let mut origin = None;
        if self.eat_ident("from") {
            origin = Some(self.color()?);
        }
        let space = match name {
            "rgb" | "rgba" => Space::SrgbLegacy,
            "hsl" | "hsla" => Space::Hsl,
            "hwb" => Space::Hwb,
            "lab" => Space::Lab,
            "lch" => Space::Lch,
            "oklab" => Space::Oklab,
            "oklch" => Space::Oklch,
            _ => {
                let Some(Tok::Ident(arg)) = self.peek().cloned() else {
                    return None;
                };
                self.i += 1;
                match arg.as_str() {
                    "srgb" => Space::Srgb,
                    "rec2020" => Space::Rec2020,
                    "srgb-linear" => Space::SrgbLinear,
                    "display-p3" => Space::DisplayP3,
                    "display-p3-linear" => Space::DisplayP3Linear,
                    "a98-rgb" => Space::A98Rgb,
                    "prophoto-rgb" => Space::ProPhotoRgb,
                    "xyz-d50" => Space::XyzD50,
                    "xyz" | "xyz-d65" => Space::XyzD65,
                    _ => return None,
                }
            }
        };
        let relative = origin.is_some();
        let names = channel_names(space);
        let keywords: Vec<&str> = if relative {
            vec![names[0], names[1], names[2], "alpha"]
        } else {
            Vec::new()
        };
        let mut chans: Vec<Chan> = Vec::with_capacity(3);
        let mut types = [ChanType::None; 3];
        let mut comma = [false; 2];
        for i in 0..3 {
            let (chan, ty) = self.channel(space, i, &keywords)?;
            chans.push(chan);
            types[i] = ty;
            if i < 2 {
                comma[i] = self.eat(&Tok::Comma);
            }
        }
        if comma[0] != comma[1] {
            return None;
        }
        let legacy = comma[0];
        let mut alpha = None;
        if legacy {
            if relative || !matches!(space, Space::SrgbLegacy | Space::Hsl) {
                return None;
            }
            if self.eat(&Tok::Comma) {
                alpha = Some(self.alpha_channel(&keywords, relative)?);
            }
        } else if self.eat(&Tok::Slash) {
            alpha = Some(self.alpha_channel(&keywords, relative)?);
        }
        if !self.eat(&Tok::Close) {
            return None;
        }
        if legacy {
            let has_none =
                types.contains(&ChanType::None) || matches!(alpha, Some((_, ChanType::None)));
            if has_none {
                return None;
            }
            if space == Space::SrgbLegacy {
                if types.iter().any(|&t| t != types[0]) {
                    return None;
                }
            } else if types[1] == ChanType::Number || types[2] == ChanType::Number {
                return None;
            }
        }
        let ch: [Chan; 3] = chans.try_into().ok()?;
        if let Some(origin) = origin {
            return Some(
                Node::Relative {
                    origin: Box::new(origin),
                    space,
                    ch: Box::new(ch),
                    alpha: alpha.map(|(c, _)| c),
                }
                .fold(),
            );
        }
        let base = percent_base(space);
        let none_kw = [None; 4];
        let mut params = [0, 1, 2].map(|i| match &ch[i] {
            Chan::None => None,
            // 百分比字面量按 `(v / 100) * base` 解析（ResolveColorChannelForNumericLiteral）。
            Chan::Expr(Calc::Pct(v)) => Some(v / 100.0 * base[i]),
            Chan::Expr(c) => Some(censor_nan(
                c.eval(if base[i].is_nan() { 1.0 } else { base[i] }, &none_kw),
            )),
        });
        let mut a = match &alpha {
            None => Some(1.0),
            Some((Chan::None, _)) => None,
            Some((Chan::Expr(c), ty)) => {
                // 绝对语法的百分比 alpha 在 `alpha_channel` 里已记成百分数，这里除以 100。
                let v = censor_nan(c.eval(100.0, &none_kw));
                let v = if *ty == ChanType::Percent {
                    v / 100.0
                } else {
                    v
                };
                Some(v.clamp(0.0, 1.0))
            }
        };
        adjust(false, legacy, space, &mut params, &mut a);
        Some(Node::Abs(Color::from_space(
            space,
            params.map(to_f32),
            to_f32(a),
        )))
    }

    /// 一个分量（Blink `ConsumeChannel`）。色相只收数字或角度，其余收数字或百分比。
    fn channel(&mut self, space: Space, i: usize, keywords: &[&str]) -> Option<(Chan, ChanType)> {
        if self.eat_ident("none") {
            return Some((Chan::None, ChanType::None));
        }
        let hue = space.hue_index() == Some(i);
        match self.peek().cloned()? {
            Tok::Num(v, unit) => {
                self.i += 1;
                if unit.is_empty() {
                    Some((Chan::Expr(Calc::Num(v)), ChanType::Number))
                } else if unit == "%" && !hue {
                    Some((Chan::Expr(Calc::Pct(v)), ChanType::Percent))
                } else if hue {
                    Some((
                        Chan::Expr(Calc::Num(angle_degrees(v, &unit)?)),
                        ChanType::Number,
                    ))
                } else {
                    None
                }
            }
            Tok::Ident(name) => {
                let k = keywords.iter().position(|&n| n == name)?;
                self.i += 1;
                Some((Chan::Expr(Calc::Kw(k)), ChanType::Number))
            }
            Tok::Func(f) if is_math_function(&f) => {
                self.i += 1;
                let expr = self.math_function(&f, keywords)?;
                if hue && expr.has_percent() {
                    return None;
                }
                let ty = if expr.has_percent() {
                    ChanType::Percent
                } else {
                    ChanType::Number
                };
                Some((Chan::Expr(expr), ty))
            }
            _ => None,
        }
    }

    /// alpha 分量（Blink `ConsumeAlpha`）：数字、百分比、`none`，相对语法还收关键字与表达式。
    fn alpha_channel(&mut self, keywords: &[&str], relative: bool) -> Option<(Chan, ChanType)> {
        if self.eat_ident("none") {
            return Some((Chan::None, ChanType::None));
        }
        match self.peek().cloned()? {
            Tok::Num(v, unit) if unit.is_empty() => {
                self.i += 1;
                Some((Chan::Expr(Calc::Num(v)), ChanType::Number))
            }
            Tok::Num(v, unit) if unit == "%" => {
                self.i += 1;
                // 相对语法里百分比按基准 1 解析；绝对语法在调用处除以 100。
                if relative {
                    Some((Chan::Expr(Calc::Pct(v)), ChanType::Percent))
                } else {
                    Some((Chan::Expr(Calc::Num(v)), ChanType::Percent))
                }
            }
            Tok::Ident(name) if relative => {
                // alpha 位置的关键字可以是任一通道名；`alpha()` 只有 alpha。
                let k = if keywords.len() == 1 {
                    (name == keywords[0]).then_some(3)?
                } else {
                    keywords.iter().position(|&n| n == name)?
                };
                self.i += 1;
                Some((Chan::Expr(Calc::Kw(k)), ChanType::Number))
            }
            Tok::Func(f) if is_math_function(&f) => {
                self.i += 1;
                let kw: Vec<&str> = if keywords.len() == 1 {
                    // `alpha()` 的表达式里 alpha 关键字对应下标 3。
                    vec!["", "", "", keywords[0]]
                } else {
                    keywords.to_vec()
                };
                let expr = self.math_function(&f, &kw)?;
                let ty = if expr.has_percent() {
                    ChanType::Percent
                } else {
                    ChanType::Number
                };
                if !relative && ty == ChanType::Percent {
                    // 绝对语法：先按百分数求值，调用处再除以 100。
                    return Some((Chan::Expr(Calc::Num(expr.eval(100.0, &[None; 4]))), ty));
                }
                Some((Chan::Expr(expr), ty))
            }
            _ => None,
        }
    }

    /// 已消费函数名之后解析 `calc()` / `min()` / `max()` / `clamp()`，直到右括号。
    fn math_function(&mut self, name: &str, keywords: &[&str]) -> Option<Calc> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let r = self.math_body(name, keywords);
        self.depth -= 1;
        r
    }

    fn math_body(&mut self, name: &str, keywords: &[&str]) -> Option<Calc> {
        match name {
            "calc" => {
                let e = self.sum(keywords)?;
                self.eat(&Tok::Close).then_some(e)
            }
            "min" | "max" => {
                let mut args = vec![self.sum(keywords)?];
                while self.eat(&Tok::Comma) {
                    args.push(self.sum(keywords)?);
                }
                if !self.eat(&Tok::Close) {
                    return None;
                }
                Some(if name == "min" {
                    Calc::Min(args)
                } else {
                    Calc::Max(args)
                })
            }
            "clamp" => {
                let lo = self.sum(keywords)?;
                let mid = self
                    .eat(&Tok::Comma)
                    .then(|| self.sum(keywords))
                    .flatten()?;
                let hi = self
                    .eat(&Tok::Comma)
                    .then(|| self.sum(keywords))
                    .flatten()?;
                self.eat(&Tok::Close)
                    .then(|| Calc::Clamp(Box::new(lo), Box::new(mid), Box::new(hi)))
            }
            _ => None,
        }
    }

    fn sum(&mut self, keywords: &[&str]) -> Option<Calc> {
        let mut left = self.product(keywords)?;
        loop {
            if self.eat(&Tok::Delim('+')) {
                left = Calc::Add(Box::new(left), Box::new(self.product(keywords)?));
            } else if self.eat(&Tok::Delim('-')) {
                left = Calc::Sub(Box::new(left), Box::new(self.product(keywords)?));
            } else {
                return Some(left);
            }
        }
    }

    fn product(&mut self, keywords: &[&str]) -> Option<Calc> {
        let mut left = self.value(keywords)?;
        loop {
            if self.eat(&Tok::Delim('*')) {
                left = Calc::Mul(Box::new(left), Box::new(self.value(keywords)?));
            } else if self.eat(&Tok::Slash) {
                left = Calc::Div(Box::new(left), Box::new(self.value(keywords)?));
            } else {
                return Some(left);
            }
        }
    }

    fn value(&mut self, keywords: &[&str]) -> Option<Calc> {
        match self.peek().cloned()? {
            Tok::Num(v, unit) => {
                self.i += 1;
                if unit.is_empty() {
                    Some(Calc::Num(v))
                } else if unit == "%" {
                    Some(Calc::Pct(v))
                } else {
                    angle_degrees(v, &unit).map(Calc::Num)
                }
            }
            Tok::Ident(name) => {
                self.i += 1;
                if let Some(k) = keywords.iter().position(|&n| !n.is_empty() && n == name) {
                    return Some(Calc::Kw(k));
                }
                match name.as_str() {
                    "pi" => Some(Calc::Num(std::f64::consts::PI)),
                    "e" => Some(Calc::Num(std::f64::consts::E)),
                    "infinity" => Some(Calc::Num(f64::INFINITY)),
                    "-infinity" => Some(Calc::Num(f64::NEG_INFINITY)),
                    "nan" => Some(Calc::Num(f64::NAN)),
                    _ => None,
                }
            }
            Tok::Open => {
                self.i += 1;
                let e = self.sum(keywords)?;
                self.eat(&Tok::Close).then_some(e)
            }
            Tok::Func(f) if is_math_function(&f) => {
                self.i += 1;
                self.math_function(&f, keywords)
            }
            _ => None,
        }
    }
}

/// `<color-space>`（Blink `ConsumeColorInterpolationSpace` 接受的关键字，小写）。
/// `color-mix()` 与渐变的 `in <color-space>` 共用。
pub(super) fn interpolation_space(name: &str) -> Option<Space> {
    Some(match name {
        "xyz" | "xyz-d65" => Space::XyzD65,
        "xyz-d50" => Space::XyzD50,
        "srgb-linear" => Space::SrgbLinear,
        "display-p3" => Space::DisplayP3,
        "display-p3-linear" => Space::DisplayP3Linear,
        "a98-rgb" => Space::A98Rgb,
        "prophoto-rgb" => Space::ProPhotoRgb,
        "rec2020" => Space::Rec2020,
        "lab" => Space::Lab,
        "oklab" => Space::Oklab,
        "lch" => Space::Lch,
        "oklch" => Space::Oklch,
        "srgb" => Space::Srgb,
        "hsl" => Space::Hsl,
        "hwb" => Space::Hwb,
        _ => return None,
    })
}

/// `<hue-interpolation-method>` 的方法关键字（小写，不含其后的 `hue`）。
pub(super) fn hue_method(name: &str) -> Option<HueMethod> {
    Some(match name {
        "shorter" => HueMethod::Shorter,
        "longer" => HueMethod::Longer,
        "increasing" => HueMethod::Increasing,
        "decreasing" => HueMethod::Decreasing,
        _ => return None,
    })
}

fn is_math_function(name: &str) -> bool {
    matches!(name, "calc" | "min" | "max" | "clamp")
}

/// `CSSPrimitiveValue::ComputeDegrees`。
fn angle_degrees(v: f64, unit: &str) -> Option<f64> {
    Some(match unit {
        "deg" => v,
        "rad" => v * (180.0 / std::f64::consts::PI),
        "grad" => v * 360.0 / 400.0,
        "turn" => v * 360.0,
        _ => return None,
    })
}

/// Blink `CSSColorMixValue::NormalizePercentages`：返回（第二个颜色的权重, alpha 乘数）。
fn normalize_percentages(p1: Option<f64>, p2: Option<f64>) -> (f64, f64) {
    let mut a = p1.map_or(0.5, |v| v.clamp(0.0, 100.0) / 100.0);
    let mut b = p2.map_or(0.5, |v| v.clamp(0.0, 100.0) / 100.0);
    if p1.is_some() && p2.is_none() {
        b = 1.0 - a;
    } else if p2.is_some() && p1.is_none() {
        a = 1.0 - b;
    }
    let sum = a + b;
    if sum == 0.0 {
        return (0.5, 0.0);
    }
    (b / sum, if sum <= 1.0 { sum } else { 1.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(raw: &str) -> Option<[u8; 4]> {
        match parse(raw)? {
            Parsed::Color(c) => Some(c.to_rgba8()),
            _ => None,
        }
    }

    #[test]
    fn modern_functions_round_trip_primaries() {
        assert_eq!(rgba("color(srgb 1 0 0)"), Some([255, 0, 0, 255]));
        assert_eq!(
            rgba("color(srgb-linear 0 1 0 / 50%)"),
            Some([0, 255, 0, 128])
        );
        assert_eq!(rgba("hsl(120deg 100% 25%)"), Some([0, 128, 0, 255]));
        assert_eq!(rgba("hsl(120, 100%, 25%)"), Some([0, 128, 0, 255]));
        assert_eq!(rgba("hwb(0.5turn 0% 0%)"), Some([0, 255, 255, 255]));
        assert_eq!(rgba("lab(100 0 0)"), Some([255, 255, 255, 255]));
        assert_eq!(rgba("rgb(none 255 0)"), Some([0, 255, 0, 255]));
        assert_eq!(rgba("rgb(calc(255 / 2) 0 0)"), Some([128, 0, 0, 255]));
    }

    #[test]
    fn invalid_syntax_is_rejected() {
        for raw in [
            "rgb(1, 2 3)",
            "rgb(10%, 20, 30)",
            "hsl(120, 50, 50)",
            "rgb(none, 0, 0)",
            "lab(50 0 0 0)",
            "color(nonsense 1 1 1)",
            "color-mix(in srgb, red 120%, blue)",
            "color-mix(in oklch longer, red, blue)",
            "oklch(0.5 0.1 10%)",
            "rgb(from red, r, g, b)",
        ] {
            assert!(parse(raw).is_none(), "{raw}");
        }
    }

    #[test]
    fn calc_nan_channels_compute_to_zero() {
        let color = |raw: &str| match parse(raw) {
            Some(Parsed::Color(c)) => c,
            _ => panic!("{raw}"),
        };
        // 绝对语法：非色相通道的 calc(NaN) 计算值为 0（ClampDouble / ResolveNonFiniteValues）。
        assert_eq!(color("lab(calc(nan) 20 30)").p, [0.0, 20.0, 30.0]);
        assert_eq!(color("lab(50 calc(nan) 10)").p, [50.0, 0.0, 10.0]);
        assert_eq!(color("color(srgb calc(nan) 0.5 1)").p, [0.0, 0.5, 1.0]);
        assert_eq!(color("oklab(calc(nan * 1%) 0.1 0.1)").p[0], 0.0);
        assert_eq!(color("hwb(0 calc(nan) 0)").p[1], 0.0);
        assert_eq!(color("rgb(1 2 3 / calc(nan))").alpha, 0.0);
        // 色相照旧落到 0。
        assert_eq!(color("lch(50 10 calc(nan))").p[2], 0.0);
        // 相对语法：CalculationValue::Evaluate 把 NaN 记 0、把结果夹到 float 范围。
        assert_eq!(color("lab(from red l calc(nan) b)").p[1], 0.0);
        assert_eq!(color("lab(from red l a b / calc(nan))").alpha, 0.0);
        assert_eq!(
            color("color(from red srgb calc(infinity) g b)").p[0],
            f32::MAX
        );
        assert_eq!(
            color("color(from red srgb calc(-infinity) g b)").p[0],
            f32::MIN
        );
    }

    #[test]
    fn color_mix_and_relative_colors() {
        assert_eq!(
            rgba("color-mix(in srgb, red, blue)"),
            Some([128, 0, 128, 255])
        );
        assert_eq!(
            rgba("color-mix(in srgb, red 25%, blue 25%)"),
            Some([128, 0, 128, 128])
        );
        assert_eq!(rgba("rgb(from red b g r)"), Some([0, 0, 255, 255]));
        assert_eq!(
            rgba("hsl(from red calc(h + 120) s l)"),
            Some([0, 255, 0, 255])
        );
        assert_eq!(
            rgba("rgb(from #ff000080 r g b / alpha)"),
            Some([255, 0, 0, 128])
        );
        assert_eq!(rgba("alpha(from red / 0.5)"), Some([255, 0, 0, 128]));
        assert_eq!(normalize_percentages(None, None), (0.5, 1.0));
        assert_eq!(normalize_percentages(Some(0.0), Some(0.0)), (0.5, 0.0));
    }

    #[test]
    fn current_color_defers_to_used_value() {
        let Some(Parsed::Deferred(id)) = parse("color-mix(in srgb, currentColor, white)") else {
            panic!("应当推迟求值");
        };
        assert_eq!(
            resolve_deferred(id, Color::from_rgba8([0, 0, 0, 255])).to_rgba8(),
            [128, 128, 128, 255]
        );
        assert_eq!(parse("currentcolor"), Some(Parsed::Current));
    }

    #[test]
    fn current_color_keeps_full_precision() {
        // oklch(60% 0.1 200) 的 sRGB 分量不是 1/255 的整数倍；按 8 位还原后再混合，
        // 结果与按全精度混合可能差 1。这里检查混合确实用的是全精度值。
        let Some(Parsed::Color(exact)) = parse("oklch(60% 0.1 200)") else {
            panic!();
        };
        let Some(Parsed::Deferred(id)) = parse("color-mix(in oklab, currentColor 37%, white)")
        else {
            panic!();
        };
        let Some(Parsed::Color(direct)) =
            parse("color-mix(in oklab, oklch(60% 0.1 200) 37%, white)")
        else {
            panic!();
        };
        assert_eq!(resolve_deferred(id, exact), direct);
        let Some(Parsed::Deferred(rel)) = parse("oklch(from currentColor l c calc(h + 30))") else {
            panic!();
        };
        let Some(Parsed::Color(rel_direct)) =
            parse("oklch(from oklch(60% 0.1 200) l c calc(h + 30))")
        else {
            panic!();
        };
        assert_eq!(resolve_deferred(rel, exact), rel_direct);
    }

    #[test]
    fn contrast_color_parses_and_resolves() {
        assert_eq!(rgba("contrast-color(white)"), Some([0, 0, 0, 255]));
        assert_eq!(rgba("contrast-color(navy)"), Some([255, 255, 255, 255]));
        assert_eq!(
            rgba("contrast-color(rgb(255 255 0 / 0.2))"),
            Some([0, 0, 0, 255])
        );
        assert_eq!(
            rgba("contrast-color(color-mix(in srgb, black, white 80%))"),
            Some([0, 0, 0, 255])
        );
        assert!(parse("contrast-color()").is_none());
        assert!(parse("contrast-color(red, blue)").is_none());
        assert!(parse("contrast-color(red max)").is_none());
        let Some(Parsed::Deferred(id)) = parse("contrast-color(currentColor)") else {
            panic!("应当推迟求值");
        };
        assert_eq!(
            resolve_deferred(id, Color::from_rgba8([20, 20, 20, 255])).to_rgba8(),
            [255, 255, 255, 255]
        );
    }

    #[test]
    fn light_dark_and_system_colors_follow_the_scheme() {
        crate::glyph_metrics::with_backend(GlyphMetricsBackend::FreeType, scheme_cases);
        // Windows 浅色模式改用系统原生颜色；深色模式仍用默认值。
        crate::glyph_metrics::with_backend(GlyphMetricsBackend::DirectWrite, || {
            let old = set_dark_scheme(false);
            assert_eq!(rgba("LinkText"), Some([0, 102, 204, 255]));
            assert_eq!(rgba("ButtonFace"), Some([240, 240, 240, 255]));
            set_dark_scheme(true);
            assert_eq!(rgba("LinkText"), Some([158, 158, 255, 255]));
            set_dark_scheme(old);
        });
    }

    fn scheme_cases() {
        let old = set_dark_scheme(true);
        assert_eq!(rgba("light-dark(white, black)"), Some([0, 0, 0, 255]));
        assert_eq!(rgba("Canvas"), Some([18, 18, 18, 255]));
        assert_eq!(rgba("CanvasText"), Some([255, 255, 255, 255]));
        set_dark_scheme(false);
        assert_eq!(rgba("light-dark(white, black)"), Some([255, 255, 255, 255]));
        assert_eq!(rgba("Canvas"), Some([255, 255, 255, 255]));
        assert_eq!(rgba("Highlight"), Some([0, 65, 198, 204]));
        assert_eq!(rgba("LinkText"), Some([0, 0, 238, 255]));
        set_dark_scheme(old);
    }
}
