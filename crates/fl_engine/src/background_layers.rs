//! CSS Backgrounds 3 的多层背景：background-image / size / position / repeat /
//! origin / clip / attachment 的列表值与 `background` 简写，以及每层的定位区、
//! 图块尺寸、平铺相位、间距与绘制区（Blink `BackgroundImageGeometry`）。
//! 只有渐变层会绘制；`url()` 等图片层占据列表位置但不绘制。
//! https://www.w3.org/TR/css-backgrounds-3/#backgrounds
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/third_party/blink/renderer/core/paint/background_image_geometry.cc
use super::super::{
    parse_length_percentage, split_top_level, split_top_level_ws, CascadedColor, LengthContext,
    LengthPercentage,
};
use super::syntax::{position, Edge, Gradient};
use crate::{fragments::Rect, frame::Radii};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoxArea {
    Border,
    Padding,
    Content,
    /// `background-clip: text` 需要字形蒙版，本层不绘制。
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SizeAxis {
    Auto,
    Length(LengthPercentage),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BgSize {
    Cover,
    Contain,
    Explicit(SizeAxis, SizeAxis),
}

/// `background-repeat` 的单轴关键字（与 CSS 关键字同名）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum Repeat {
    Repeat,
    Space,
    Round,
    NoRepeat,
}

/// 各背景属性的列表值。层数由 background-image 决定，其余列表循环补齐。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Backgrounds {
    pub(crate) images: Vec<Option<Gradient>>,
    pub(crate) sizes: Vec<BgSize>,
    pub(crate) x: Vec<Edge>,
    pub(crate) y: Vec<Edge>,
    pub(crate) repeats: Vec<[Repeat; 2]>,
    pub(crate) origins: Vec<BoxArea>,
    pub(crate) clips: Vec<BoxArea>,
}

impl Default for Backgrounds {
    fn default() -> Self {
        Self {
            images: Vec::new(),
            sizes: vec![BgSize::Explicit(SizeAxis::Auto, SizeAxis::Auto)],
            x: vec![Edge::start()],
            y: vec![Edge::start()],
            repeats: vec![[Repeat::Repeat; 2]],
            origins: vec![BoxArea::Padding],
            clips: vec![BoxArea::Border],
        }
    }
}

fn nth<T>(list: &[T], i: usize) -> &T {
    &list[i % list.len()]
}

impl Backgrounds {
    /// 是否有需要绘制的渐变层。
    pub(crate) fn paints(&self) -> bool {
        self.images.iter().any(Option::is_some)
    }

    /// 背景色的裁剪区取最底层（列表末项）的 background-clip。
    pub(crate) fn color_clip(&self) -> BoxArea {
        let n = self.images.len().max(1);
        *nth(&self.clips, n - 1)
    }
}

fn image(token: &str, ctx: LengthContext) -> Option<Option<Gradient>> {
    let lower = token.trim().to_ascii_lowercase();
    if lower == "none" {
        return Some(None);
    }
    if let Some(g) = Gradient::parse(token, ctx) {
        return Some(Some(g));
    }
    // 位图与其他图片函数暂不绘制，但仍是合法的层。
    for prefix in [
        "url(",
        "image-set(",
        "-webkit-image-set(",
        "cross-fade(",
        "image(",
    ] {
        if lower.starts_with(prefix) && lower.ends_with(')') {
            return Some(None);
        }
    }
    None
}

fn box_area(token: &str, clip: bool) -> Option<BoxArea> {
    Some(match token.to_ascii_lowercase().as_str() {
        "border-box" => BoxArea::Border,
        "padding-box" => BoxArea::Padding,
        "content-box" => BoxArea::Content,
        "text" if clip => BoxArea::Text,
        _ => return None,
    })
}

fn repeat_keyword(token: &str) -> Option<Repeat> {
    Some(match token.to_ascii_lowercase().as_str() {
        "repeat" => Repeat::Repeat,
        "space" => Repeat::Space,
        "round" => Repeat::Round,
        "no-repeat" => Repeat::NoRepeat,
        _ => return None,
    })
}

fn repeat_style(tokens: &[&str]) -> Option<[Repeat; 2]> {
    match tokens {
        [one] => match one.to_ascii_lowercase().as_str() {
            "repeat-x" => Some([Repeat::Repeat, Repeat::NoRepeat]),
            "repeat-y" => Some([Repeat::NoRepeat, Repeat::Repeat]),
            _ => repeat_keyword(one).map(|r| [r, r]),
        },
        [a, b] => Some([repeat_keyword(a)?, repeat_keyword(b)?]),
        _ => None,
    }
}

fn size_axis(token: &str, ctx: LengthContext) -> Option<SizeAxis> {
    if token.eq_ignore_ascii_case("auto") {
        return Some(SizeAxis::Auto);
    }
    let v = parse_length_percentage(token, ctx)?;
    if matches!(v, LengthPercentage::Px(n) | LengthPercentage::Percent(n) if n < 0.) {
        return None;
    }
    Some(SizeAxis::Length(v))
}

fn bg_size(tokens: &[&str], ctx: LengthContext) -> Option<BgSize> {
    match tokens {
        [one] if one.eq_ignore_ascii_case("cover") => Some(BgSize::Cover),
        [one] if one.eq_ignore_ascii_case("contain") => Some(BgSize::Contain),
        [one] => Some(BgSize::Explicit(size_axis(one, ctx)?, SizeAxis::Auto)),
        [a, b] => Some(BgSize::Explicit(size_axis(a, ctx)?, size_axis(b, ctx)?)),
        _ => None,
    }
}

/// 按空白与顶层 `/` 切分（`/` 单独成为一个记号）。
fn tokens(layer: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for word in split_top_level_ws(layer) {
        let parts = split_top_level(word, b'/');
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                out.push("/");
            }
            if !p.is_empty() {
                out.push(p);
            }
        }
    }
    out
}

fn position_like(token: &str, ctx: LengthContext) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "left" | "right" | "top" | "bottom" | "center"
    ) || parse_length_percentage(token, ctx).is_some()
}

#[derive(Default)]
struct ShorthandLayer {
    image: Option<Option<Gradient>>,
    position: Option<(Edge, Edge)>,
    size: Option<BgSize>,
    repeat: Option<[Repeat; 2]>,
    attachment: bool,
    origin: Option<BoxArea>,
    clip: Option<BoxArea>,
    color: Option<CascadedColor>,
}

fn shorthand_layer(layer: &str, last: bool, ctx: LengthContext) -> Option<ShorthandLayer> {
    let toks = tokens(layer);
    let mut out = ShorthandLayer::default();
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        if out.image.is_none() {
            if let Some(img) = image(t, ctx) {
                out.image = Some(img);
                i += 1;
                continue;
            }
        }
        if out.position.is_none() && position_like(t, ctx) {
            let mut end = i;
            while end < toks.len() && end - i < 4 && position_like(toks[end], ctx) {
                end += 1;
            }
            let p = position(&toks[i..end], ctx)?;
            out.position = Some((p.x, p.y));
            i = end;
            if toks.get(i) == Some(&"/") {
                let mut end = i + 1;
                while end < toks.len() && end - i <= 2 {
                    let s = toks[end];
                    if s.eq_ignore_ascii_case("auto")
                        || s.eq_ignore_ascii_case("cover")
                        || s.eq_ignore_ascii_case("contain")
                        || parse_length_percentage(s, ctx).is_some()
                    {
                        end += 1;
                    } else {
                        break;
                    }
                }
                out.size = Some(bg_size(&toks[i + 1..end], ctx)?);
                i = end;
            }
            continue;
        }
        if out.repeat.is_none() {
            let two = toks.get(i + 1).and_then(|n| repeat_style(&[t, *n]));
            if let Some(r) = two {
                out.repeat = Some(r);
                i += 2;
                continue;
            }
            if let Some(r) = repeat_style(&[t]) {
                out.repeat = Some(r);
                i += 1;
                continue;
            }
        }
        if !out.attachment
            && matches!(
                t.to_ascii_lowercase().as_str(),
                "scroll" | "fixed" | "local"
            )
        {
            // 背景附着按 scroll 处理：本引擎的渲染单元不滚动。
            out.attachment = true;
            i += 1;
            continue;
        }
        if let Some(b) = box_area(t, true) {
            if out.origin.is_none() && b != BoxArea::Text {
                out.origin = Some(b);
            } else if out.clip.is_none() {
                out.clip = Some(b);
            } else {
                return None;
            }
            i += 1;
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

/// 返回 `None` 表示声明无效。成功时同时给出底色。
pub(super) fn parse_shorthand(
    val: &str,
    ctx: LengthContext,
) -> Option<(Backgrounds, CascadedColor)> {
    let layers = split_top_level(val, b',');
    let mut bg = Backgrounds {
        images: Vec::new(),
        sizes: Vec::new(),
        x: Vec::new(),
        y: Vec::new(),
        repeats: Vec::new(),
        origins: Vec::new(),
        clips: Vec::new(),
    };
    let mut color = CascadedColor::Absolute([0; 4]);
    let n = layers.len();
    for (i, layer) in layers.iter().enumerate() {
        if layer.trim().is_empty() {
            return None;
        }
        let l = shorthand_layer(layer, i + 1 == n, ctx)?;
        bg.images.push(l.image.unwrap_or(None));
        let (x, y) = l.position.unwrap_or((Edge::start(), Edge::start()));
        bg.x.push(x);
        bg.y.push(y);
        bg.sizes.push(
            l.size
                .unwrap_or(BgSize::Explicit(SizeAxis::Auto, SizeAxis::Auto)),
        );
        bg.repeats.push(l.repeat.unwrap_or([Repeat::Repeat; 2]));
        let origin = l.origin.unwrap_or(BoxArea::Padding);
        bg.origins.push(origin);
        bg.clips.push(l.clip.unwrap_or(match l.origin {
            Some(o) => o,
            None => BoxArea::Border,
        }));
        if let Some(c) = l.color {
            color = c;
        }
    }
    // 全部为 none 时不保留层，避免无意义的绘制判定。
    if bg.images.iter().all(Option::is_none) {
        bg.images.clear();
    }
    Some((bg, color))
}

/// 单项属性（逗号列表）。返回 `false` 表示声明无效而被忽略。
pub(crate) fn apply_longhand(
    bg: &mut Backgrounds,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    let items = split_top_level(val, b',');
    if items.iter().any(|s| s.trim().is_empty()) {
        return false;
    }
    let each = |f: &dyn Fn(&[&str]) -> bool| items.iter().all(|s| f(&split_top_level_ws(s)));
    match key {
        "background-image" => {
            let mut out = Vec::new();
            for s in &items {
                match image(s, ctx) {
                    Some(img) => out.push(img),
                    None => return false,
                }
            }
            if out.iter().all(Option::is_none) {
                out.clear();
            }
            bg.images = out;
        }
        "background-size" | "-webkit-background-size" => {
            if !each(&|t| bg_size(t, ctx).is_some()) {
                return false;
            }
            bg.sizes = items
                .iter()
                .filter_map(|s| bg_size(&split_top_level_ws(s), ctx))
                .collect();
        }
        "background-position" => {
            let mut xs = Vec::new();
            let mut ys = Vec::new();
            for s in &items {
                let Some(p) = position(&split_top_level_ws(s), ctx) else {
                    return false;
                };
                xs.push(p.x);
                ys.push(p.y);
            }
            bg.x = xs;
            bg.y = ys;
        }
        "background-position-x" | "background-position-y" => {
            let horizontal = key.ends_with('x');
            let mut out = Vec::new();
            for s in &items {
                let Some(e) = axis_position(&split_top_level_ws(s), horizontal, ctx) else {
                    return false;
                };
                out.push(e);
            }
            if horizontal {
                bg.x = out;
            } else {
                bg.y = out;
            }
        }
        "background-repeat" => {
            if !each(&|t| repeat_style(t).is_some()) {
                return false;
            }
            bg.repeats = items
                .iter()
                .filter_map(|s| repeat_style(&split_top_level_ws(s)))
                .collect();
        }
        "background-origin"
        | "-webkit-background-origin"
        | "background-clip"
        | "-webkit-background-clip" => {
            let clip = key.ends_with("clip");
            let mut out = Vec::new();
            for s in &items {
                match box_area(s.trim(), clip) {
                    Some(b) if clip || b != BoxArea::Text => out.push(b),
                    _ => return false,
                }
            }
            if clip {
                bg.clips = out;
            } else {
                bg.origins = out;
            }
        }
        "background-attachment" => {}
        _ => return false,
    }
    true
}

fn axis_position(tokens: &[&str], horizontal: bool, ctx: LengthContext) -> Option<Edge> {
    let (start, end) = if horizontal {
        ("left", "right")
    } else {
        ("top", "bottom")
    };
    let lp = |t: &str| parse_length_percentage(t, ctx);
    match tokens {
        [one] if one.eq_ignore_ascii_case("center") => Some(Edge::center()),
        [one] if one.eq_ignore_ascii_case(start) || one.eq_ignore_ascii_case(end) => Some(Edge {
            from_end: one.eq_ignore_ascii_case(end),
            offset: LengthPercentage::Percent(0.),
        }),
        [one] => Some(Edge {
            from_end: false,
            offset: lp(one)?,
        }),
        [k, v] if k.eq_ignore_ascii_case(start) || k.eq_ignore_ascii_case(end) => Some(Edge {
            from_end: k.eq_ignore_ascii_case(end),
            offset: lp(v)?,
        }),
        _ => None,
    }
}

// ---------------- 几何 ----------------

/// 一层渐变的绘制方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// 单个图块即可覆盖绘制区：直接在设备坐标上着色。
    Single,
    /// 图块尺寸与相位都落在对齐网格上：按坐标取模平铺，抖动仍用设备坐标。
    Wrap,
    /// 其余平铺（分数尺寸、space 间距）：先栅格化图块，再按像素中心双线性取样。
    Texture,
}

#[derive(Clone, Debug)]
pub(crate) struct LayerGeometry {
    /// 一个图块（原点即平铺相位），CSS px。
    pub(crate) tile: Rect,
    /// 相邻图块之间的间距（background-repeat: space）。
    pub(crate) space: [f64; 2],
    /// 绘制区：裁剪盒与 no-repeat 轴上图块范围的交集。
    pub(crate) dest: Rect,
    /// 裁剪盒与其圆角。
    pub(crate) clip: Rect,
    pub(crate) radii: Radii,
    pub(crate) mode: Mode,
}

fn inset(r: Rect, [t, right, b, l]: [f64; 4]) -> Rect {
    Rect {
        x: r.x + l,
        y: r.y + t,
        width: (r.width - l - right).max(0.),
        height: (r.height - t - b).max(0.),
    }
}

fn snap_rect(r: Rect, snap: &dyn Fn(f64) -> f64) -> Rect {
    let x = snap(r.x);
    let y = snap(r.y);
    Rect {
        x,
        y,
        width: snap(r.x + r.width) - x,
        height: snap(r.y + r.height) - y,
    }
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// 盒的输入：边框盒（未对齐）、边框宽、内边距、外圆角，以及边框中线截断量
/// （不透明边框遮盖的圆角在中线结束，见 gradient.rs）。
pub(crate) struct BoxInput {
    pub(crate) border_box: Rect,
    pub(crate) border: [f64; 4],
    pub(crate) padding: [f64; 4],
    pub(crate) radii: Radii,
    pub(crate) trim: [f64; 4],
    pub(crate) transformed: bool,
}

fn clip_box(input: &BoxInput, area: BoxArea, snap: &dyn Fn(f64) -> f64) -> (Rect, Radii) {
    let outer = snap_rect(input.border_box, snap);
    match area {
        BoxArea::Border | BoxArea::Text => (
            inset(outer, input.trim),
            super::super::inset_radii(input.radii, input.trim),
        ),
        BoxArea::Padding => (
            snap_rect(inset(input.border_box, input.border), snap),
            super::super::inset_radii(input.radii, input.border),
        ),
        BoxArea::Content => {
            let total: [f64; 4] = std::array::from_fn(|i| input.border[i] + input.padding[i]);
            (
                snap_rect(inset(input.border_box, total), snap),
                super::super::inset_radii(input.radii, total),
            )
        }
    }
}

/// 裁剪盒（背景色也用它），供 layout 绘制底色。
pub(crate) fn color_box(input: &BoxInput, area: BoxArea) -> (Rect, Radii) {
    let snap = |p: f64| {
        if input.transformed {
            p
        } else {
            (p + 0.5).floor()
        }
    };
    clip_box(input, area, &snap)
}

/// 第 `i` 层的几何；零尺寸或完全被裁掉时返回 `None`。
pub(crate) fn layer(bg: &Backgrounds, i: usize, input: &BoxInput) -> Option<LayerGeometry> {
    let snap = |p: f64| {
        if input.transformed {
            p
        } else {
            (p + 0.5).floor()
        }
    };
    let clip_area = *nth(&bg.clips, i);
    if clip_area == BoxArea::Text {
        return None;
    }
    let origin_box = match nth(&bg.origins, i) {
        BoxArea::Border | BoxArea::Text => input.border_box,
        BoxArea::Padding => inset(input.border_box, input.border),
        BoxArea::Content => inset(
            input.border_box,
            std::array::from_fn(|k| input.border[k] + input.padding[k]),
        ),
    };
    let area = snap_rect(origin_box, &snap);
    let (aw, ah) = (area.width, area.height);
    if !(aw > 0. && ah > 0.) {
        return None;
    }
    // 渐变没有固有尺寸与比例：auto、cover、contain 都取定位区尺寸。
    let mut tile = match nth(&bg.sizes, i) {
        BgSize::Cover | BgSize::Contain => [aw, ah],
        BgSize::Explicit(x, y) => {
            let res = |a: &SizeAxis, full: f64| match a {
                SizeAxis::Auto => full,
                SizeAxis::Length(l) => l.resolve(Some(full)),
            };
            [res(x, aw), res(y, ah)]
        }
    };
    let height_auto = matches!(
        nth(&bg.sizes, i),
        BgSize::Explicit(_, SizeAxis::Auto) | BgSize::Cover | BgSize::Contain
    );
    let width_auto = matches!(
        nth(&bg.sizes, i),
        BgSize::Explicit(SizeAxis::Auto, _) | BgSize::Cover | BgSize::Contain
    );
    let repeat = *nth(&bg.repeats, i);
    // round：调整图块使整数个恰好铺满；另一轴为 auto 且不是 round 时保持比例。
    if repeat[0] == Repeat::Round && tile[0] > 0. {
        let n = (aw / tile[0]).round().max(1.);
        let w = aw / n;
        if height_auto && repeat[1] != Repeat::Round {
            tile[1] *= w / tile[0];
        }
        tile[0] = w;
    }
    if repeat[1] == Repeat::Round && tile[1] > 0. {
        let n = (ah / tile[1]).round().max(1.);
        let h = ah / n;
        if width_auto && repeat[0] != Repeat::Round {
            tile[0] *= h / tile[1];
        }
        tile[1] = h;
    }
    if !(tile[0] > 0. && tile[1] > 0.) {
        return None;
    }
    let (clip, radii) = clip_box(input, clip_area, &snap);
    let mut dest = clip;
    let mut origin = [0.; 2];
    let mut space = [0.; 2];
    let edges = [nth(&bg.x, i), nth(&bg.y, i)];
    let starts = [area.x, area.y];
    let extents = [aw, ah];
    for axis in 0..2 {
        let positioned = starts[axis] + edges[axis].resolve(extents[axis] - tile[axis]);
        let mut mode = repeat[axis];
        if mode == Repeat::Space {
            let n = (extents[axis] / tile[axis]).floor();
            if n > 1. {
                // Blink 把间距四舍五入到 1/64 px（LayoutUnit）。
                let gap = (extents[axis] - n * tile[axis]) / (n - 1.);
                space[axis] = (gap * 64.).round() / 64.;
                origin[axis] = starts[axis];
                continue;
            }
            mode = Repeat::NoRepeat;
        }
        origin[axis] = positioned;
        if mode == Repeat::NoRepeat {
            let (lo, hi) = (positioned, positioned + tile[axis]);
            let (d0, d1) = if axis == 0 {
                (dest.x, dest.x + dest.width)
            } else {
                (dest.y, dest.y + dest.height)
            };
            let (n0, n1) = (d0.max(lo), d1.min(hi));
            if n1 <= n0 {
                return None;
            }
            if axis == 0 {
                dest.x = n0;
                dest.width = n1 - n0;
            } else {
                dest.y = n0;
                dest.height = n1 - n0;
            }
        }
    }
    let tile_rect = Rect {
        x: origin[0],
        y: origin[1],
        width: tile[0],
        height: tile[1],
    };
    let single = intersect(tile_rect, dest) == Some(dest);
    // 定位区未对齐的尺寸大于对齐后的尺寸时，Chromium 以独立图块平铺。
    let unsnapped_larger = origin_box.width > aw + 1e-9 || origin_box.height > ah + 1e-9;
    let aligned = tile.iter().all(|v| snap(*v) == *v)
        && origin.iter().all(|v| snap(*v) == *v)
        && space == [0.; 2]
        && !unsnapped_larger;
    let mode = if single {
        Mode::Single
    } else if aligned {
        Mode::Wrap
    } else {
        Mode::Texture
    };
    Some(LayerGeometry {
        tile: tile_rect,
        space,
        dest,
        clip,
        radii,
        mode,
    })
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

    fn input(w: f64, h: f64, border: f64) -> BoxInput {
        BoxInput {
            border_box: Rect {
                x: 0.,
                y: 0.,
                width: w,
                height: h,
            },
            border: [border; 4],
            padding: [0.; 4],
            radii: [[0.; 2]; 4],
            trim: [0.; 4],
            transformed: false,
        }
    }

    #[test]
    fn shorthand_reads_every_component() {
        let (bg, color) = parse_shorthand(
            "linear-gradient(red, blue) right 10px top / 20px 50% no-repeat content-box padding-box, radial-gradient(red, blue) repeat-x fixed green",
            ctx(),
        )
        .unwrap();
        assert_eq!(bg.images.len(), 2);
        assert!(bg.x[0].from_end);
        assert_eq!(bg.repeats[0], [Repeat::NoRepeat; 2]);
        assert_eq!(bg.origins[0], BoxArea::Content);
        assert_eq!(bg.clips[0], BoxArea::Padding);
        assert_eq!(bg.repeats[1], [Repeat::Repeat, Repeat::NoRepeat]);
        assert_eq!(color, CascadedColor::Absolute([0, 128, 0, 255]));
        assert!(parse_shorthand("red, linear-gradient(red, blue)", ctx()).is_none());
        assert!(parse_shorthand("url(a.png) center/cover", ctx()).is_some());
    }

    #[test]
    fn default_layer_wraps_into_the_border_area() {
        let (bg, _) = parse_shorthand("linear-gradient(red, blue)", ctx()).unwrap();
        let g = layer(&bg, 0, &input(40., 30., 5.)).unwrap();
        assert_eq!(g.mode, Mode::Wrap);
        assert_eq!((g.tile.x, g.tile.width), (5., 30.));
        let g = layer(&bg, 0, &input(40., 30., 0.)).unwrap();
        assert_eq!(g.mode, Mode::Single);
    }

    #[test]
    fn space_and_round_adjust_tiles() {
        let mut bg = Backgrounds::default();
        assert!(apply_longhand(
            &mut bg,
            "background-image",
            "linear-gradient(red, blue)",
            ctx()
        ));
        assert!(apply_longhand(
            &mut bg,
            "background-size",
            "30px 10px",
            ctx()
        ));
        assert!(apply_longhand(
            &mut bg,
            "background-repeat",
            "space round",
            ctx()
        ));
        let g = layer(&bg, 0, &input(100., 25., 0.)).unwrap();
        assert_eq!(g.space[0], 5.);
        assert!((g.tile.height - 25. / 3.).abs() < 1e-9);
        assert_eq!(g.mode, Mode::Texture);
    }

    #[test]
    fn no_repeat_limits_the_destination() {
        let mut bg = Backgrounds::default();
        apply_longhand(
            &mut bg,
            "background-image",
            "linear-gradient(red, blue)",
            ctx(),
        );
        apply_longhand(&mut bg, "background-size", "10px 10px", ctx());
        apply_longhand(&mut bg, "background-repeat", "no-repeat", ctx());
        apply_longhand(&mut bg, "background-position", "center", ctx());
        let g = layer(&bg, 0, &input(50., 30., 0.)).unwrap();
        assert_eq!((g.dest.x, g.dest.y, g.dest.width), (20., 10., 10.));
        assert_eq!(g.mode, Mode::Single);
    }
}
