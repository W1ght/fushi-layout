//! 图片与替换元素相关的样式：`object-fit`、`object-position`、`image-rendering`、
//! `aspect-ratio`，`url()` / `image-set()` 背景层（`background-*` 全部长写与简写），
//! 以及 `border-image` 全部属性。只做解析与级联，几何与绘制在 `replaced_paint.rs`。
//!
//! 规范：CSS Images 3 §5（object-fit / object-position）、CSS Images 3 §7.1（image-rendering）、
//! CSS Sizing 4 §5（aspect-ratio）、CSS Backgrounds 3 §3 与 §6（背景层与 border-image）、
//! CSS Images 4 §2.2（image-set）。无效声明整条丢弃，保留之前的级联值。

use super::{
    parse_length_percentage, split_top_level, split_top_level_ws, CascadedColor, ComputedStyle,
    LengthContext, LengthPercentage,
};
use crate::css_math::eval_length_px;
use crate::frame::Interpolation;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ObjectFit {
    #[default]
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

/// `<position>` 的一个分量：相对起始边（左 / 上）或末端边（右 / 下）的偏移。
/// 百分比相对「容器尺寸 − 对象尺寸」。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Offset {
    pub far: bool,
    pub value: LengthPercentage,
}

impl Offset {
    fn start(value: LengthPercentage) -> Self {
        Self { far: false, value }
    }
    fn percent(p: f64) -> Self {
        Self::start(LengthPercentage::Percent(p))
    }
    /// `room` = 容器尺寸 − 对象尺寸，返回对象起点相对容器起点的偏移。
    pub(crate) fn resolve(&self, room: f64) -> f64 {
        let v = self.value.resolve(Some(room));
        if self.far {
            room - v
        } else {
            v
        }
    }
}

/// `aspect-ratio`：初始值 `auto`。
///
/// `ratio` 按 Blink `StyleAspectRatio::ratio_`（`gfx::SizeF`）存分子与分母两个 float：
/// `16 / 9` 存 `[16, 9]`，单个 `<number>` 存 `[n, 1]`；布局表示在 `aspect_ratio::layout_ratio`
/// 里由它换成 LayoutUnit。任一分量为 0 的退化比例对布局等同 auto（Blink `GetType()`），这里直接存 `None`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AspectRatio {
    pub auto: bool,
    pub ratio: Option<[f32; 2]>,
}

impl Default for AspectRatio {
    fn default() -> Self {
        Self {
            auto: true,
            ratio: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RepeatMode {
    #[default]
    Repeat,
    Space,
    Round,
    NoRepeat,
    /// 仅 `border-image-repeat`。
    Stretch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Attachment {
    #[default]
    Scroll,
    Fixed,
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoxArea {
    Border,
    Padding,
    Content,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SizeComponent {
    Auto,
    Length(LengthPercentage),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BgSize {
    Cover,
    Contain,
    Explicit(SizeComponent, SizeComponent),
}

/// 一个图片值：`url()` 只有一个密度 1 的候选；`image-set()` 有多个候选。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ImageValue {
    pub options: Vec<(String, f64)>,
}

impl ImageValue {
    /// Blink `CSSImageSetValue::GetBestOption`：按分辨率稳定排序，取第一个不低于 DPR 的，
    /// 都低于时取最高的一个。返回 URL 与分辨率（自然尺寸要除以它）。
    pub(crate) fn pick(&self, dpr: f64) -> Option<(&str, f64)> {
        let mut options: Vec<&(String, f64)> = self.options.iter().collect();
        options.sort_by(|a, b| a.1.total_cmp(&b.1));
        options
            .iter()
            .find(|o| o.1 >= dpr)
            .or_else(|| options.last())
            .map(|&o| (o.0.as_str(), o.1))
    }
}

/// 背景图片层。各长写列表按图片层数循环取值（CSS Backgrounds 3 §2.2）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Backgrounds {
    pub images: Vec<Option<ImageValue>>,
    pub sizes: Vec<BgSize>,
    pub position_x: Vec<Offset>,
    pub position_y: Vec<Offset>,
    pub repeats: Vec<[RepeatMode; 2]>,
    pub attachments: Vec<Attachment>,
    pub origins: Vec<BoxArea>,
    pub clips: Vec<BoxArea>,
}

impl Default for Backgrounds {
    fn default() -> Self {
        Self {
            images: Vec::new(),
            sizes: vec![BgSize::Explicit(SizeComponent::Auto, SizeComponent::Auto)],
            position_x: vec![Offset::percent(0.)],
            position_y: vec![Offset::percent(0.)],
            repeats: vec![[RepeatMode::Repeat; 2]],
            attachments: vec![Attachment::Scroll],
            origins: vec![BoxArea::Padding],
            clips: vec![BoxArea::Border],
        }
    }
}

/// 展开后的单个背景层。
pub(crate) struct BgLayer<'a> {
    pub image: &'a ImageValue,
    pub size: &'a BgSize,
    pub position: [&'a Offset; 2],
    pub repeat: [RepeatMode; 2],
    pub attachment: Attachment,
    pub origin: BoxArea,
    pub clip: BoxArea,
}

fn cycle<T>(list: &[T], i: usize) -> Option<&T> {
    (!list.is_empty()).then(|| &list[i % list.len()])
}

impl Backgrounds {
    /// 有图片的层，按从底到顶的绘制顺序（列表首项在最上层）。
    pub(crate) fn layers_bottom_up(&self) -> Vec<BgLayer<'_>> {
        let mut out = Vec::new();
        for i in (0..self.images.len()).rev() {
            let Some(image) = self.images[i].as_ref() else {
                continue;
            };
            let (Some(size), Some(x), Some(y), Some(repeat), Some(att), Some(origin), Some(clip)) = (
                cycle(&self.sizes, i),
                cycle(&self.position_x, i),
                cycle(&self.position_y, i),
                cycle(&self.repeats, i),
                cycle(&self.attachments, i),
                cycle(&self.origins, i),
                cycle(&self.clips, i),
            ) else {
                continue;
            };
            out.push(BgLayer {
                image,
                size,
                position: [x, y],
                repeat: *repeat,
                attachment: *att,
                origin: *origin,
                clip: *clip,
            });
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SliceValue {
    Number(f64),
    Percent(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BorderImageWidth {
    Number(f64),
    Length(LengthPercentage),
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BorderImageOutset {
    Number(f64),
    Length(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BorderImage {
    pub source: Option<ImageValue>,
    /// 上、右、下、左。
    pub slice: [SliceValue; 4],
    pub fill: bool,
    pub width: [BorderImageWidth; 4],
    pub outset: [BorderImageOutset; 4],
    /// 水平、垂直。
    pub repeat: [RepeatMode; 2],
}

impl Default for BorderImage {
    fn default() -> Self {
        Self {
            source: None,
            slice: [SliceValue::Percent(100.); 4],
            fill: false,
            width: [const { BorderImageWidth::Number(1.) }; 4],
            outset: [BorderImageOutset::Number(0.); 4],
            repeat: [RepeatMode::Stretch; 2],
        }
    }
}

/// 计算样式里的图片相关属性。只有 `image-rendering` 继承。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ImageStyle {
    pub fit: ObjectFit,
    pub position: Option<[Offset; 2]>,
    pub rendering: Interpolation,
    pub aspect: AspectRatio,
    pub backgrounds: Backgrounds,
    pub border_image: BorderImage,
}

impl ImageStyle {
    pub(crate) fn inherit(parent: &Self) -> Self {
        Self {
            rendering: parent.rendering,
            ..Self::default()
        }
    }

    /// `object-position` 的计算值，初始为 `50% 50%`。
    pub(crate) fn object_position(&self) -> [Offset; 2] {
        self.position
            .clone()
            .unwrap_or_else(|| [Offset::percent(50.), Offset::percent(50.)])
    }
}

// ---------------------------------------------------------------- 词法辅助

fn lower(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

/// `url(...)`，可带引号。只返回去掉空白与引号后的地址。
fn parse_url(token: &str) -> Option<String> {
    let t = token.trim();
    let inner = t
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("url("))
        .and(t.strip_suffix(')'))
        .map(|s| &s[4..])?;
    let inner = inner.trim();
    let unquoted = inner
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(inner);
    Some(unquoted.trim().to_owned())
}

fn is_gradient(token: &str) -> bool {
    let t = lower(token);
    t.contains("gradient(") && !t.starts_with("url(")
}

/// `<image>`：`url()`、`image-set()` / `-webkit-image-set()`。渐变返回 None（由 gradient.rs 处理）。
fn parse_image(token: &str) -> Option<ImageValue> {
    if let Some(url) = parse_url(token) {
        return Some(ImageValue {
            options: vec![(url, 1.)],
        });
    }
    let t = token.trim();
    let open = t.find('(')?;
    let name = t[..open].trim().to_ascii_lowercase();
    if name != "image-set" && name != "-webkit-image-set" {
        return None;
    }
    let args = t[open + 1..].strip_suffix(')')?;
    let mut options = Vec::new();
    for option in split_top_level(args, b',') {
        let parts = split_top_level_ws(option);
        let (first, rest) = parts.split_first()?;
        let url = parse_url(first).or_else(|| {
            let q = first.trim();
            q.strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .or_else(|| q.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
                .map(str::to_owned)
        })?;
        let mut density = 1.;
        let mut supported = true;
        for part in rest {
            let p = lower(part);
            if let Some(ty) = p.strip_prefix("type(").and_then(|x| x.strip_suffix(')')) {
                let ty = ty.trim().trim_matches(|c| c == '"' || c == '\'');
                supported = crate::images::supported_type(ty);
            } else {
                density = parse_resolution(&p)?;
            }
        }
        if supported {
            options.push((url, density));
        }
    }
    (!options.is_empty()).then_some(ImageValue { options })
}

fn parse_resolution(p: &str) -> Option<f64> {
    let v = if let Some(n) = p.strip_suffix("dppx") {
        n.parse::<f64>().ok()?
    } else if let Some(n) = p.strip_suffix("dpcm") {
        n.parse::<f64>().ok()? * 2.54 / 96.
    } else if let Some(n) = p.strip_suffix("dpi") {
        n.parse::<f64>().ok()? / 96.
    } else {
        p.strip_suffix('x')?.parse::<f64>().ok()?
    };
    (v.is_finite() && v > 0.).then_some(v)
}

/// 把顶层的 `/` 拆成独立记号（`center/cover` → `center`、`/`、`cover`）。
fn tokens(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for t in split_top_level_ws(value) {
        let parts = split_top_level(t, b'/');
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                out.push("/".to_owned());
            }
            if !part.is_empty() {
                out.push((*part).to_owned());
            }
        }
    }
    out
}

fn parse_number(t: &str) -> Option<f64> {
    t.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_length(t: &str, ctx: LengthContext) -> Option<f64> {
    let t = t.trim();
    if t.ends_with('%') {
        return None;
    }
    if parse_number(t).is_some_and(|v| v != 0.) {
        return None;
    }
    eval_length_px(t, ctx)
}

// ---------------------------------------------------------------- <position>

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    X,
    Y,
    Either,
}

fn keyword(t: &str) -> Option<(Axis, f64)> {
    match lower(t).as_str() {
        "left" => Some((Axis::X, 0.)),
        "right" => Some((Axis::X, 100.)),
        "top" => Some((Axis::Y, 0.)),
        "bottom" => Some((Axis::Y, 100.)),
        "center" => Some((Axis::Either, 50.)),
        _ => None,
    }
}

fn is_position_token(t: &str, ctx: LengthContext) -> bool {
    keyword(t).is_some() || parse_length_percentage(t, ctx).is_some()
}

/// CSS Values 4 `<position>`（1 到 4 个分量）。返回 [x, y]。
fn parse_position(parts: &[&str], ctx: LengthContext) -> Option<[Offset; 2]> {
    let kw = |t: &str| keyword(t);
    let lp = |t: &str| {
        if keyword(t).is_some() {
            None
        } else {
            parse_length_percentage(t, ctx)
        }
    };
    let from_kw = |(_, p): (Axis, f64)| Offset::percent(p);
    match parts {
        [a] => {
            if let Some(k) = kw(a) {
                return Some(match k.0 {
                    Axis::Y => [Offset::percent(50.), from_kw(k)],
                    _ => [from_kw(k), Offset::percent(50.)],
                });
            }
            Some([Offset::start(lp(a)?), Offset::percent(50.)])
        }
        [a, b] => {
            let (ka, kb) = (kw(a), kw(b));
            match (ka, kb) {
                (Some(x), Some(y)) => {
                    // 两个关键字可交换次序，但不能同轴。
                    let (x, y) = if x.0 == Axis::Y || y.0 == Axis::X {
                        (y, x)
                    } else {
                        (x, y)
                    };
                    if x.0 == Axis::Y || y.0 == Axis::X {
                        return None;
                    }
                    Some([from_kw(x), from_kw(y)])
                }
                (Some(x), None) => {
                    if x.0 == Axis::Y {
                        return None;
                    }
                    Some([from_kw(x), Offset::start(lp(b)?)])
                }
                (None, Some(y)) => {
                    if y.0 == Axis::X {
                        return None;
                    }
                    Some([Offset::start(lp(a)?), from_kw(y)])
                }
                (None, None) => Some([Offset::start(lp(a)?), Offset::start(lp(b)?)]),
            }
        }
        [_, _, _] | [_, _, _, _] => {
            // 关键字后可跟偏移；center 不能带偏移。
            let mut i = 0;
            let mut found: Vec<(Axis, Offset)> = Vec::new();
            while i < parts.len() {
                let (axis, base) = kw(parts[i])?;
                let lower_kw = lower(parts[i]);
                let offset = parts.get(i + 1).and_then(|t| lp(t));
                let entry = match offset {
                    Some(v) if lower_kw != "center" => {
                        i += 2;
                        Offset {
                            far: base == 100.,
                            value: v,
                        }
                    }
                    _ => {
                        i += 1;
                        Offset::percent(base)
                    }
                };
                found.push((axis, entry));
            }
            if found.len() != 2 {
                return None;
            }
            let (a, b) = (found.remove(0), found.remove(0));
            let ordered = match (a.0, b.0) {
                (Axis::X, Axis::Y | Axis::Either) | (Axis::Either, Axis::Y) => [a.1, b.1],
                (Axis::Y, Axis::X | Axis::Either) | (Axis::Either, Axis::X) => [b.1, a.1],
                _ => return None,
            };
            Some(ordered)
        }
        _ => None,
    }
}

// ---------------------------------------------------------------- 背景长写

fn parse_size(parts: &[&str], ctx: LengthContext) -> Option<BgSize> {
    let comp = |t: &str| -> Option<SizeComponent> {
        if t.eq_ignore_ascii_case("auto") {
            return Some(SizeComponent::Auto);
        }
        let v = parse_length_percentage(t, ctx)?;
        if matches!(v, LengthPercentage::Px(p) | LengthPercentage::Percent(p) if p < 0.) {
            return None;
        }
        Some(SizeComponent::Length(v))
    };
    match parts {
        [one] if one.eq_ignore_ascii_case("cover") => Some(BgSize::Cover),
        [one] if one.eq_ignore_ascii_case("contain") => Some(BgSize::Contain),
        [one] => Some(BgSize::Explicit(comp(one)?, SizeComponent::Auto)),
        [a, b] => Some(BgSize::Explicit(comp(a)?, comp(b)?)),
        _ => None,
    }
}

fn repeat_keyword(t: &str) -> Option<RepeatMode> {
    match lower(t).as_str() {
        "repeat" => Some(RepeatMode::Repeat),
        "space" => Some(RepeatMode::Space),
        "round" => Some(RepeatMode::Round),
        "no-repeat" => Some(RepeatMode::NoRepeat),
        _ => None,
    }
}

fn parse_repeat(parts: &[&str]) -> Option<[RepeatMode; 2]> {
    match parts {
        [one] => match lower(one).as_str() {
            "repeat-x" => Some([RepeatMode::Repeat, RepeatMode::NoRepeat]),
            "repeat-y" => Some([RepeatMode::NoRepeat, RepeatMode::Repeat]),
            _ => repeat_keyword(one).map(|r| [r, r]),
        },
        [a, b] => Some([repeat_keyword(a)?, repeat_keyword(b)?]),
        _ => None,
    }
}

fn parse_attachment(t: &str) -> Option<Attachment> {
    match lower(t).as_str() {
        "scroll" => Some(Attachment::Scroll),
        "fixed" => Some(Attachment::Fixed),
        "local" => Some(Attachment::Local),
        _ => None,
    }
}

fn parse_box(t: &str) -> Option<BoxArea> {
    match lower(t).as_str() {
        "border-box" => Some(BoxArea::Border),
        "padding-box" => Some(BoxArea::Padding),
        "content-box" => Some(BoxArea::Content),
        _ => None,
    }
}

/// 逗号分隔的长写列表。
fn list<T>(val: &str, mut item: impl FnMut(&[&str]) -> Option<T>) -> Option<Vec<T>> {
    split_top_level(val, b',')
        .into_iter()
        .map(|layer| item(&split_top_level_ws(layer)))
        .collect()
}

/// `background-position-x` / `-y` 的单轴值：关键字、偏移或「关键字 偏移」。
fn parse_axis_position(parts: &[&str], axis: Axis, ctx: LengthContext) -> Option<Offset> {
    let start_kw = if axis == Axis::X { "left" } else { "top" };
    let end_kw = if axis == Axis::X { "right" } else { "bottom" };
    let k = |t: &str| {
        let l = lower(t);
        if l == start_kw {
            Some(0.)
        } else if l == end_kw {
            Some(100.)
        } else if l == "center" {
            Some(50.)
        } else {
            None
        }
    };
    match parts {
        [one] => match k(one) {
            Some(p) => Some(Offset::percent(p)),
            None => Some(Offset::start(parse_length_percentage(one, ctx)?)),
        },
        [kw, off] => {
            let base = k(kw)?;
            if base == 50. {
                return None;
            }
            Some(Offset {
                far: base == 100.,
                value: parse_length_percentage(off, ctx)?,
            })
        }
        _ => None,
    }
}

/// 背景简写里的一层。末层可带颜色。
struct ShorthandLayer {
    image: Option<ImageValue>,
    gradient: Option<String>,
    position: Option<[Offset; 2]>,
    size: Option<BgSize>,
    repeat: Option<[RepeatMode; 2]>,
    attachment: Option<Attachment>,
    boxes: Vec<BoxArea>,
    color: Option<CascadedColor>,
}

fn parse_shorthand_layer(layer: &str, last: bool, ctx: LengthContext) -> Option<ShorthandLayer> {
    let toks = tokens(layer);
    let mut out = ShorthandLayer {
        image: None,
        gradient: None,
        position: None,
        size: None,
        repeat: None,
        attachment: None,
        boxes: Vec::new(),
        color: None,
    };
    let mut seen_image = false;
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i].as_str();
        if !seen_image
            && (t.eq_ignore_ascii_case("none") || is_gradient(t) || parse_image(t).is_some())
        {
            seen_image = true;
            if is_gradient(t) {
                out.gradient = Some(t.to_owned());
            } else {
                out.image = parse_image(t);
            }
            i += 1;
            continue;
        }
        if out.repeat.is_none()
            && (repeat_keyword(t).is_some() || matches!(lower(t).as_str(), "repeat-x" | "repeat-y"))
        {
            let two = toks
                .get(i + 1)
                .filter(|n| repeat_keyword(n).is_some() && repeat_keyword(t).is_some());
            if let Some(n) = two {
                out.repeat = parse_repeat(&[t, n.as_str()]);
                i += 2;
            } else {
                out.repeat = parse_repeat(&[t]);
                i += 1;
            }
            continue;
        }
        if out.attachment.is_none() {
            if let Some(a) = parse_attachment(t) {
                out.attachment = Some(a);
                i += 1;
                continue;
            }
        }
        if let Some(b) = parse_box(t) {
            if out.boxes.len() >= 2 {
                return None;
            }
            out.boxes.push(b);
            i += 1;
            continue;
        }
        if out.position.is_none() && is_position_token(t, ctx) {
            let mut j = i;
            while j < toks.len() && j - i < 4 && is_position_token(&toks[j], ctx) {
                j += 1;
            }
            // 从最长的前缀开始尝试，剩余记号交给后续规则。
            let parts: Vec<&str> = toks[i..j].iter().map(String::as_str).collect();
            let mut matched = None;
            for n in (1..=parts.len()).rev() {
                if let Some(p) = parse_position(&parts[..n], ctx) {
                    matched = Some((p, n));
                    break;
                }
            }
            let (p, n) = matched?;
            out.position = Some(p);
            i += n;
            if toks.get(i).map(String::as_str) == Some("/") {
                let mut k = i + 1;
                while k < toks.len() && k - i - 1 < 2 {
                    let s = toks[k].as_str();
                    let ok = s.eq_ignore_ascii_case("auto")
                        || s.eq_ignore_ascii_case("cover")
                        || s.eq_ignore_ascii_case("contain")
                        || (keyword(s).is_none() && parse_length_percentage(s, ctx).is_some());
                    if !ok {
                        break;
                    }
                    k += 1;
                }
                let size_parts: Vec<&str> = toks[i + 1..k].iter().map(String::as_str).collect();
                out.size = Some(parse_size(&size_parts, ctx)?);
                i = k;
            }
            continue;
        }
        if last && out.color.is_none() {
            if let Some(c) = CascadedColor::parse(t) {
                out.color = Some(c);
                i += 1;
                continue;
            }
        }
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------- border-image

fn parse_slice(parts: &[&str]) -> Option<([SliceValue; 4], bool)> {
    let mut fill = false;
    let mut values = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if p.eq_ignore_ascii_case("fill") {
            // fill 只能出现在首或尾。
            if fill || (i != 0 && i + 1 != parts.len()) {
                return None;
            }
            fill = true;
            continue;
        }
        let v = if let Some(pct) = p.strip_suffix('%') {
            SliceValue::Percent(parse_number(pct).filter(|v| *v >= 0.)?)
        } else {
            SliceValue::Number(parse_number(p).filter(|v| *v >= 0.)?)
        };
        values.push(v);
    }
    Some((four(&values)?, fill))
}

/// 1 到 4 个值按上、右、下、左展开。
fn four<T: Clone>(v: &[T]) -> Option<[T; 4]> {
    match v {
        [a] => Some([a.clone(), a.clone(), a.clone(), a.clone()]),
        [a, b] => Some([a.clone(), b.clone(), a.clone(), b.clone()]),
        [a, b, c] => Some([a.clone(), b.clone(), c.clone(), b.clone()]),
        [a, b, c, d] => Some([a.clone(), b.clone(), c.clone(), d.clone()]),
        _ => None,
    }
}

fn parse_bi_width(parts: &[&str], ctx: LengthContext) -> Option<[BorderImageWidth; 4]> {
    let values: Option<Vec<_>> = parts
        .iter()
        .map(|p| {
            if p.eq_ignore_ascii_case("auto") {
                return Some(BorderImageWidth::Auto);
            }
            if let Some(n) = parse_number(p) {
                return (n >= 0.).then_some(BorderImageWidth::Number(n));
            }
            let v = parse_length_percentage(p, ctx)?;
            if matches!(v, LengthPercentage::Px(n) | LengthPercentage::Percent(n) if n < 0.) {
                return None;
            }
            Some(BorderImageWidth::Length(v))
        })
        .collect();
    four(&values?)
}

fn parse_bi_outset(parts: &[&str], ctx: LengthContext) -> Option<[BorderImageOutset; 4]> {
    let values: Option<Vec<_>> = parts
        .iter()
        .map(|p| {
            if let Some(n) = parse_number(p) {
                return (n >= 0.).then_some(BorderImageOutset::Number(n));
            }
            let v = parse_length(p, ctx)?;
            (v >= 0.).then_some(BorderImageOutset::Length(v))
        })
        .collect();
    four(&values?)
}

fn bi_repeat_keyword(t: &str) -> Option<RepeatMode> {
    match lower(t).as_str() {
        "stretch" => Some(RepeatMode::Stretch),
        "repeat" => Some(RepeatMode::Repeat),
        "round" => Some(RepeatMode::Round),
        "space" => Some(RepeatMode::Space),
        _ => None,
    }
}

fn parse_bi_repeat(parts: &[&str]) -> Option<[RepeatMode; 2]> {
    match parts {
        [a] => bi_repeat_keyword(a).map(|r| [r, r]),
        [a, b] => Some([bi_repeat_keyword(a)?, bi_repeat_keyword(b)?]),
        _ => None,
    }
}

/// `border-image` 简写：`<source> || <slice> [/ <width> | / <width>? / <outset>]? || <repeat>`。
fn parse_border_image(val: &str, ctx: LengthContext) -> Option<BorderImage> {
    let toks = tokens(val);
    let mut out = BorderImage::default();
    let (mut seen_source, mut seen_slice, mut seen_repeat) = (false, false, false);
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i].as_str();
        if !seen_source
            && (t.eq_ignore_ascii_case("none") || parse_image(t).is_some() || is_gradient(t))
        {
            seen_source = true;
            out.source = parse_image(t);
            i += 1;
            continue;
        }
        if !seen_repeat && bi_repeat_keyword(t).is_some() {
            seen_repeat = true;
            let mut j = i + 1;
            if toks.get(j).is_some_and(|n| bi_repeat_keyword(n).is_some()) {
                j += 1;
            }
            let parts: Vec<&str> = toks[i..j].iter().map(String::as_str).collect();
            out.repeat = parse_bi_repeat(&parts)?;
            i = j;
            continue;
        }
        if !seen_slice
            && (t.eq_ignore_ascii_case("fill") || parse_number(t.trim_end_matches('%')).is_some())
        {
            seen_slice = true;
            let mut j = i;
            while j < toks.len()
                && (toks[j].eq_ignore_ascii_case("fill")
                    || parse_number(toks[j].trim_end_matches('%')).is_some())
            {
                j += 1;
            }
            let parts: Vec<&str> = toks[i..j].iter().map(String::as_str).collect();
            let (slice, fill) = parse_slice(&parts)?;
            out.slice = slice;
            out.fill = fill;
            i = j;
            // 可选的 / width / outset。
            let group = |start: usize| -> usize {
                let mut k = start;
                while k < toks.len()
                    && toks[k] != "/"
                    && bi_repeat_keyword(&toks[k]).is_none()
                    && parse_image(&toks[k]).is_none()
                    && !toks[k].eq_ignore_ascii_case("none")
                    && k - start < 4
                {
                    k += 1;
                }
                k
            };
            if toks.get(i).map(String::as_str) == Some("/") {
                let start = i + 1;
                let end = group(start);
                let has_width = end > start;
                if has_width {
                    let parts: Vec<&str> = toks[start..end].iter().map(String::as_str).collect();
                    out.width = parse_bi_width(&parts, ctx)?;
                }
                i = end;
                if toks.get(i).map(String::as_str) == Some("/") {
                    let end = group(i + 1);
                    if end == i + 1 {
                        return None;
                    }
                    let parts: Vec<&str> = toks[i + 1..end].iter().map(String::as_str).collect();
                    out.outset = parse_bi_outset(&parts, ctx)?;
                    i = end;
                } else if !has_width {
                    return None;
                }
            }
            continue;
        }
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------- 级联入口

/// 返回 true 表示本模块已处理（含无效值丢弃）；`background` / `background-image`
/// 不含 url / image-set 时返回 false，交给渐变与底色的既有处理。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    let v = lower(val);
    let reset = matches!(v.as_str(), "initial" | "unset" | "revert" | "revert-layer");
    let inherit = v == "inherit";
    let img = &mut style.image;
    match key {
        "object-fit" => {
            let fit = match v.as_str() {
                "fill" => ObjectFit::Fill,
                "contain" => ObjectFit::Contain,
                "cover" => ObjectFit::Cover,
                "none" => ObjectFit::None,
                "scale-down" => ObjectFit::ScaleDown,
                _ if reset => ObjectFit::Fill,
                _ if inherit => parent.image.fit,
                _ => return true,
            };
            img.fit = fit;
        }
        "object-position" => {
            if reset {
                img.position = None;
            } else if inherit {
                img.position.clone_from(&parent.image.position);
            } else if let Some(p) = parse_position(&split_top_level_ws(val), ctx) {
                img.position = Some(p);
            }
        }
        "image-rendering" => {
            // Chromium 158 接受 auto、-webkit-optimize-contrast、pixelated 与 crisp-edges
            // （css_parser_fast_paths.cc）；smooth / high-quality 声明无效。
            // `ComputedStyle::GetInterpolationQuality`：pixelated 与 crisp-edges 都是最近邻。
            img.rendering = match v.as_str() {
                "auto" | "initial" | "revert" | "revert-layer" => Interpolation::Default,
                "pixelated" | "crisp-edges" => Interpolation::None,
                "-webkit-optimize-contrast" => Interpolation::Low,
                "inherit" | "unset" => parent.image.rendering,
                _ => return true,
            };
        }
        "aspect-ratio" => {
            if reset {
                img.aspect = AspectRatio::default();
            } else if inherit {
                img.aspect = parent.image.aspect;
            } else if let Some(a) = parse_aspect_ratio(&v) {
                img.aspect = a;
            }
        }
        "background-image" => {
            if inherit {
                img.backgrounds
                    .images
                    .clone_from(&parent.image.backgrounds.images);
                return false;
            }
            let layers = split_top_level(val, b',');
            let parsed: Vec<Option<ImageValue>> = layers.iter().map(|l| parse_image(l)).collect();
            if parsed.iter().all(Option::is_none) {
                img.backgrounds.images.clear();
                return false;
            }
            // 每层都必须是图片、none 或渐变，否则整条无效。
            if layers.iter().zip(&parsed).any(|(l, p)| {
                p.is_none() && !l.trim().eq_ignore_ascii_case("none") && !is_gradient(l)
            }) {
                return true;
            }
            img.backgrounds.images = parsed;
            adopt_bottom_gradient(style, parent, &layers, ctx);
        }
        "background" => {
            if inherit {
                img.backgrounds.clone_from(&parent.image.backgrounds);
                return false;
            }
            let layers = split_top_level(val, b',');
            let has_image = layers
                .iter()
                .any(|l| tokens(l).iter().any(|t| parse_image(t).is_some()));
            if !has_image {
                // 简写重置所有背景长写，底色与渐变由既有处理设置。
                img.backgrounds = Backgrounds::default();
                return false;
            }
            let n = layers.len();
            let parsed: Option<Vec<ShorthandLayer>> = layers
                .iter()
                .enumerate()
                .map(|(i, l)| parse_shorthand_layer(l, i + 1 == n, ctx))
                .collect();
            let Some(parsed) = parsed else {
                return true;
            };
            let mut bg = Backgrounds {
                images: Vec::new(),
                sizes: Vec::new(),
                position_x: Vec::new(),
                position_y: Vec::new(),
                repeats: Vec::new(),
                attachments: Vec::new(),
                origins: Vec::new(),
                clips: Vec::new(),
            };
            let mut color = None;
            let mut gradient_layers = Vec::new();
            for layer in &parsed {
                bg.images.push(layer.image.clone());
                gradient_layers.push(layer.gradient.clone().unwrap_or_else(|| "none".to_owned()));
                bg.sizes.push(
                    layer
                        .size
                        .clone()
                        .unwrap_or(BgSize::Explicit(SizeComponent::Auto, SizeComponent::Auto)),
                );
                let [x, y] = layer
                    .position
                    .clone()
                    .unwrap_or_else(|| [Offset::percent(0.), Offset::percent(0.)]);
                bg.position_x.push(x);
                bg.position_y.push(y);
                bg.repeats
                    .push(layer.repeat.unwrap_or([RepeatMode::Repeat; 2]));
                bg.attachments.push(layer.attachment.unwrap_or_default());
                // 一个 <box> 同时设置 origin 与 clip；两个时依次为 origin、clip。
                let (origin, clip) = match layer.boxes.as_slice() {
                    [] => (BoxArea::Padding, BoxArea::Border),
                    [b] => (*b, *b),
                    [o, c, ..] => (*o, *c),
                };
                bg.origins.push(origin);
                bg.clips.push(clip);
                if layer.color.is_some() {
                    color = layer.color;
                }
            }
            style.image.backgrounds = bg;
            style.background_paint = color.unwrap_or(CascadedColor::Absolute([0; 4]));
            style.gradient = None;
            let refs: Vec<&str> = gradient_layers.iter().map(String::as_str).collect();
            adopt_bottom_gradient(style, parent, &refs, ctx);
        }
        "background-size" => {
            if reset || inherit {
                img.backgrounds.sizes = if inherit {
                    parent.image.backgrounds.sizes.clone()
                } else {
                    Backgrounds::default().sizes
                };
            } else if let Some(l) = list(val, |p| parse_size(p, ctx)) {
                img.backgrounds.sizes = l;
            }
        }
        "background-position" => {
            if reset || inherit {
                let src = if inherit {
                    parent.image.backgrounds.clone()
                } else {
                    Backgrounds::default()
                };
                img.backgrounds.position_x = src.position_x;
                img.backgrounds.position_y = src.position_y;
            } else if let Some(l) = list(val, |p| parse_position(p, ctx)) {
                img.backgrounds.position_x = l.iter().map(|[x, _]| x.clone()).collect();
                img.backgrounds.position_y = l.into_iter().map(|[_, y]| y).collect();
            }
        }
        "background-position-x" | "background-position-y" => {
            let axis = if key.ends_with('x') { Axis::X } else { Axis::Y };
            let value = if reset {
                Some(vec![Offset::percent(0.)])
            } else if inherit {
                Some(if axis == Axis::X {
                    parent.image.backgrounds.position_x.clone()
                } else {
                    parent.image.backgrounds.position_y.clone()
                })
            } else {
                list(val, |p| parse_axis_position(p, axis, ctx))
            };
            if let Some(l) = value {
                if axis == Axis::X {
                    img.backgrounds.position_x = l;
                } else {
                    img.backgrounds.position_y = l;
                }
            }
        }
        "background-repeat" => {
            if reset {
                img.backgrounds.repeats = Backgrounds::default().repeats;
            } else if inherit {
                img.backgrounds
                    .repeats
                    .clone_from(&parent.image.backgrounds.repeats);
            } else if let Some(l) = list(val, parse_repeat) {
                img.backgrounds.repeats = l;
            }
        }
        "background-attachment" => {
            if reset {
                img.backgrounds.attachments = Backgrounds::default().attachments;
            } else if inherit {
                img.backgrounds
                    .attachments
                    .clone_from(&parent.image.backgrounds.attachments);
            } else if let Some(l) = list(val, |p| match p {
                [one] => parse_attachment(one),
                _ => None,
            }) {
                img.backgrounds.attachments = l;
            }
        }
        "background-origin" | "background-clip" => {
            let origin = key == "background-origin";
            let value = if reset {
                Some(if origin {
                    Backgrounds::default().origins
                } else {
                    Backgrounds::default().clips
                })
            } else if inherit {
                Some(if origin {
                    parent.image.backgrounds.origins.clone()
                } else {
                    parent.image.backgrounds.clips.clone()
                })
            } else {
                list(val, |p| match p {
                    [one] => parse_box(one),
                    _ => None,
                })
            };
            if let Some(l) = value {
                if origin {
                    img.backgrounds.origins = l;
                } else {
                    img.backgrounds.clips = l;
                }
            }
        }
        "border-image" => {
            if reset {
                img.border_image = BorderImage::default();
            } else if inherit {
                img.border_image.clone_from(&parent.image.border_image);
            } else if let Some(b) = parse_border_image(val, ctx) {
                img.border_image = b;
            }
        }
        "border-image-source" => {
            if reset || v == "none" {
                img.border_image.source = None;
            } else if inherit {
                img.border_image
                    .source
                    .clone_from(&parent.image.border_image.source);
            } else if let Some(i) = parse_image(val) {
                img.border_image.source = Some(i);
            } else if is_gradient(val) {
                img.border_image.source = None;
            }
        }
        "border-image-slice" => {
            let d = BorderImage::default();
            if reset {
                (img.border_image.slice, img.border_image.fill) = (d.slice, d.fill);
            } else if inherit {
                img.border_image.slice = parent.image.border_image.slice;
                img.border_image.fill = parent.image.border_image.fill;
            } else if let Some((s, f)) = parse_slice(&split_top_level_ws(val)) {
                (img.border_image.slice, img.border_image.fill) = (s, f);
            }
        }
        "border-image-width" => {
            if reset {
                img.border_image.width = BorderImage::default().width;
            } else if inherit {
                img.border_image
                    .width
                    .clone_from(&parent.image.border_image.width);
            } else if let Some(w) = parse_bi_width(&split_top_level_ws(val), ctx) {
                img.border_image.width = w;
            }
        }
        "border-image-outset" => {
            if reset {
                img.border_image.outset = BorderImage::default().outset;
            } else if inherit {
                img.border_image.outset = parent.image.border_image.outset;
            } else if let Some(o) = parse_bi_outset(&split_top_level_ws(val), ctx) {
                img.border_image.outset = o;
            }
        }
        "border-image-repeat" => {
            if reset {
                img.border_image.repeat = BorderImage::default().repeat;
            } else if inherit {
                img.border_image.repeat = parent.image.border_image.repeat;
            } else if let Some(r) = parse_bi_repeat(&split_top_level_ws(val)) {
                img.border_image.repeat = r;
            }
        }
        _ => return false,
    }
    true
}

/// 与 url 层混排时，只有位于最底层的单个渐变能保持正确的层叠次序，交给 gradient.rs。
fn adopt_bottom_gradient(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    layers: &[&str],
    ctx: LengthContext,
) {
    style.gradient = None;
    let gradients: Vec<&&str> = layers.iter().filter(|l| is_gradient(l)).collect();
    if let ([g], Some(last)) = (gradients.as_slice(), layers.last()) {
        if is_gradient(last) {
            let paint = style.background_paint;
            super::gradient::apply(style, parent, "background-image", g, ctx);
            style.background_paint = paint;
        }
    }
}

/// `auto || <ratio>`；`<ratio>` 为 `<number> [/ <number>]?`，任一为 0 时视为退化比例（等同 auto）。
fn parse_aspect_ratio(v: &str) -> Option<AspectRatio> {
    if v == "auto" {
        return Some(AspectRatio::default());
    }
    let mut auto = false;
    let mut rest = v.trim();
    if let Some(r) = rest.strip_prefix("auto") {
        auto = true;
        rest = r.trim();
    } else if let Some(r) = rest.strip_suffix("auto") {
        auto = true;
        rest = r.trim();
    }
    let (a, b) = match rest.split_once('/') {
        Some((a, b)) => (parse_number(a)?, parse_number(b)?),
        None => (parse_number(rest)?, 1.),
    };
    if a < 0. || b < 0. {
        return None;
    }
    // `CSSPrimitiveValue::GetFloatValue`：double 饱和转换为 float。
    let float = |v: f64| v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
    let (a, b) = (float(a), float(b));
    let ratio = (a > 0. && b > 0.).then_some([a, b]);
    Some(AspectRatio { auto, ratio })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 400.,
            viewport_h: 800.,
            percent_base: None,
        }
    }

    #[test]
    fn image_rendering_keywords_follow_blink() {
        let parent = ComputedStyle::root_default(16., super::super::LineHeight::Normal);
        let mut style = parent.clone();
        // Chromium 158 接受 crisp-edges，按最近邻绘制；smooth 仍是无效声明。
        assert!(apply(
            &mut style,
            &parent,
            "image-rendering",
            "crisp-edges",
            ctx()
        ));
        assert_eq!(style.image.rendering, Interpolation::None);
        apply(&mut style, &parent, "image-rendering", "smooth", ctx());
        assert_eq!(style.image.rendering, Interpolation::None);
    }

    #[test]
    fn positions() {
        let p = parse_position(&["right", "10px", "bottom", "20%"], ctx()).unwrap();
        assert!(p[0].far && p[1].far);
        assert_eq!(p[0].resolve(100.), 90.);
        assert_eq!(p[1].resolve(100.), 80.);
        let p = parse_position(&["top"], ctx()).unwrap();
        assert_eq!(p[0].resolve(10.), 5.);
        assert_eq!(p[1].resolve(10.), 0.);
        assert!(parse_position(&["left", "right"], ctx()).is_none());
        let p = parse_position(&["bottom", "left"], ctx()).unwrap();
        assert_eq!((p[0].resolve(10.), p[1].resolve(10.)), (0., 10.));
    }

    #[test]
    fn background_shorthand_layers() {
        let l = parse_shorthand_layer(
            "url(data:image/png;base64,AA) center / 50% auto no-repeat fixed content-box red",
            true,
            ctx(),
        )
        .unwrap();
        assert!(l.image.is_some());
        assert_eq!(l.repeat, Some([RepeatMode::NoRepeat; 2]));
        assert_eq!(l.attachment, Some(Attachment::Fixed));
        assert_eq!(l.boxes, [BoxArea::Content]);
        assert!(matches!(
            l.size,
            Some(BgSize::Explicit(
                SizeComponent::Length(_),
                SizeComponent::Auto
            ))
        ));
        assert!(l.color.is_some());
    }

    #[test]
    fn border_image_shorthand() {
        let b = parse_border_image("url(a.png) 30 fill / 2 / 4px round space", ctx()).unwrap();
        assert!(b.fill);
        assert_eq!(b.slice[0], SliceValue::Number(30.));
        assert_eq!(b.width[1], BorderImageWidth::Number(2.));
        assert_eq!(b.outset[2], BorderImageOutset::Length(4.));
        assert_eq!(b.repeat, [RepeatMode::Round, RepeatMode::Space]);
        assert!(parse_border_image("url(a.png) 30 / / ", ctx()).is_none());
    }

    #[test]
    fn image_set_picks_by_dpr() {
        let i =
            parse_image("image-set(url(a) 1x, url(b) 2x, url(c) type('image/avif') 3x)").unwrap();
        assert_eq!(i.options.len(), 2);
        assert_eq!(i.pick(1.5), Some(("b", 2.)));
        assert_eq!(i.pick(3.), Some(("b", 2.)));
        assert_eq!(i.pick(1.), Some(("a", 1.)));
    }

    #[test]
    fn aspect_ratio_values() {
        assert_eq!(parse_aspect_ratio("16 / 9").unwrap().ratio, Some([16., 9.]));
        let a = parse_aspect_ratio("auto 2").unwrap();
        assert!(a.auto);
        assert_eq!(a.ratio, Some([2., 1.]));
        assert_eq!(parse_aspect_ratio("0 / 1").unwrap().ratio, None);
        assert!(parse_aspect_ratio("-1").is_none());
    }
}
