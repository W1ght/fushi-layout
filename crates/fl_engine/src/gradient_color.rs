//! 渐变色标的颜色：Blink 侧求值与交给 Skia 着色器之前的准备。
//!
//! 颜色模型、空间转换与插值（`Color::InterpolateColors` 等）全部用 [`color_space`]（`blink::Color`
//! 的单精度移植），色标颜色的语法与 `currentColor` 的延迟求值用 [`color_parse`]（经
//! [`CascadedColor`]）。这里只有渐变特有的两步，都在 Blink `platform/graphics/gradient.cc`：
//! - `Gradient::ResolveSkInterpolation`：不写 `in` 时由色标颜色决定插值空间；
//! - `Gradient::FillSkiaStops`：色标换到插值空间、用相邻色标补齐 `none` 分量，再以
//!   `ToGradientStopSkColor4f` 转成扩展 sRGB 的 f32，交给 `gradient_ramp.rs`（Skia 着色器）。
//!
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/third_party/blink/renderer/platform/graphics/gradient.cc
//!
//! [`color_space`]: super::super::color_space
//! [`color_parse`]: super::super::color_parse
//! [`CascadedColor`]: super::super::CascadedColor
pub(crate) use super::super::color_space::{Color, HueMethod, Space};
use super::syntax::Interpolation;

/// 色标颜色：与其他颜色属性同一套解析与求值（`currentColor` 与含它的颜色函数推迟到
/// 使用值阶段，按元素 `color` 的全精度值求值，即 Blink `ResolveStopColor`）。
pub(crate) type StopColor = super::super::CascadedColor;

/// Blink `CSSGradientValue` 的颜色提示与负偏移截断在未写 `in` 时用的插值空间
/// （`ReplaceColorHintsWithColorStops` / `ClampNegativeOffsets`：`kNone` 换成 `kSRGBLegacy`）。
pub(crate) fn css_interpolation(specified: Option<Interpolation>) -> Interpolation {
    specified.unwrap_or((Space::SrgbLegacy, HueMethod::Shorter))
}

/// Blink `Gradient::ResolveSkInterpolation` 的空间：写了 `in` 就用它；否则取第一个
/// `GetColorInterpolationSpace()` 不是 srgb-legacy 的色标的值（即 oklab），全是旧式颜色
/// （`IsLegacy()`：旧式颜色空间且没有 `none`）时用 srgb。
pub(crate) fn shader_interpolation<'a>(
    specified: Option<Interpolation>,
    colors: impl IntoIterator<Item = &'a Color>,
) -> Interpolation {
    if let Some(s) = specified {
        return s;
    }
    let space = colors
        .into_iter()
        .map(Color::interpolation_space)
        .find(|&s| s != Space::SrgbLegacy)
        .unwrap_or(Space::Srgb);
    (space, HueMethod::Shorter)
}

/// Blink `ResolveStopColorWithMissingParams`：`color`（已在插值空间）的 `none` 分量取
/// 相邻色标换到同一空间后的值。
fn with_neighbor(color: &Color, neighbor: &Color, space: Space) -> [f32; 4] {
    let mut n = *neighbor;
    n.convert_for_interpolation(space);
    let pick = |i: usize| Some(if color.none[i] { n.p[i] } else { color.p[i] });
    let alpha = Some(if color.alpha_none {
        n.alpha
    } else {
        color.alpha
    });
    Color::from_space(space, [pick(0), pick(1), pick(2)], alpha).to_gradient_stop()
}

/// Blink `Gradient::FillSkiaStops` 的颜色部分：返回交给着色器的位置与未预乘扩展 sRGB 颜色。
/// 有 `none` 分量的色标按左右邻居各展开一次（首尾只有一侧）。补 0 / 1 处的首尾色标由
/// 着色器构造（Skia 的隐式色标）完成，见 `gradient_ramp.rs`。
pub(crate) fn fill_skia_stops(stops: &[(f32, Color)], space: Space) -> (Vec<f32>, Vec<[f32; 4]>) {
    let mut pos = Vec::with_capacity(stops.len());
    let mut colors = Vec::with_capacity(stops.len());
    let n = stops.len();
    for (i, &(offset, original)) in stops.iter().enumerate() {
        let mut color = original;
        color.convert_for_interpolation(space);
        if !color.has_none() {
            pos.push(offset);
            colors.push(color.to_gradient_stop());
            continue;
        }
        if n == 1 {
            // 只有一个色标：与全为 `none` 的哑邻居合并，`none` 分量按 0。
            let dummy = Color::from_space(color.space, [None; 3], None);
            pos.push(offset);
            colors.push(with_neighbor(&color, &dummy, space));
            break;
        }
        if i != 0 {
            pos.push(offset);
            colors.push(with_neighbor(&color, &stops[i - 1].1, space));
        }
        if i != n - 1 {
            pos.push(offset);
            colors.push(with_neighbor(&color, &stops[i + 1].1, space));
        }
    }
    (pos, colors)
}

#[cfg(test)]
mod tests {
    use super::super::super::color_space::{hsl_to_srgb, srgb_to_hsl};
    use super::*;

    /// Blink 的颜色分量是 f32（`blink::Color::param0_` 等），换算误差随分量大小缩放（色相以度计，
    /// 200° 附近一个单精度末位约 1.5e-5），所以按相对误差比较。
    fn near(x: f32, y: f32) -> bool {
        (x - y).abs() <= 1e-6 * y.abs().max(1.)
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(&x, y)| near(x, y))
    }

    fn exact(css: &str) -> Color {
        match StopColor::parse(css) {
            Some(StopColor::Exact(c)) => c,
            Some(StopColor::Absolute(rgba)) => Color::from_rgba8(rgba),
            other => panic!("{css}: {other:?}"),
        }
    }

    #[test]
    fn modern_functions_parse_and_round_trip() {
        let c = exact("oklch(70% 0.1 200 / 50%)");
        assert_eq!(c.space, Space::Oklch);
        assert!((c.p[0] - 0.7).abs() < 1e-6 && (c.alpha - 0.5).abs() < 1e-6);
        let mut back = c;
        back.convert(Space::Srgb);
        back.convert(Space::Oklch);
        assert!(close(back.p, c.p), "{:?} {:?}", back.p, c.p);
        assert!(StopColor::parse("lab(50 none 20)").is_some());
        assert!(StopColor::parse("color(display-p3 1 0 0)").is_some());
        assert!(exact("hsl(120, 50%, 25%)").is_legacy());
        assert!(!exact("lab(50 10 20)").is_legacy());
        assert!(StopColor::parse("hsl(120, 50, 25%)").is_none());
    }

    #[test]
    fn hsl_matches_css_sample_code() {
        // Blink 的 hsl 饱和度与亮度以 [0, 1] 存储。
        assert!(close(hsl_to_srgb(120., 1., 0.25), [0., 0.5, 0.]));
        assert!(close(srgb_to_hsl(0., 0.5, 0.), [120., 1., 0.25]));
    }

    #[test]
    fn achromatic_hue_takes_the_other_endpoint() {
        let white = Color::from_rgba8([255; 4]);
        let blue = Color::from_rgba8([0, 0, 255, 255]);
        let mid = Color::interpolate(Space::Oklch, Some(HueMethod::Shorter), white, blue, 0.5);
        let mut b = blue;
        b.convert(Space::Oklch);
        assert!(near(mid.p[2], b.p[2]), "{} {}", mid.p[2], b.p[2]);
    }

    #[test]
    fn default_space_follows_blink_is_legacy() {
        let space = |colors: &[Color]| shader_interpolation(None, colors).0;
        let red = Color::from_rgba8([255, 0, 0, 255]);
        assert_eq!(space(&[red, exact("hsl(120 50% 25%)")]), Space::Srgb);
        assert_eq!(space(&[red, exact("oklch(0.5 0.1 20)")]), Space::Oklab);
        // `none` 分量使旧式颜色不再算作 legacy（`Color::IsLegacy`）。
        assert_eq!(space(&[red, exact("rgb(none 0 0)")]), Space::Oklab);
        assert_eq!(
            shader_interpolation(Some((Space::Lch, HueMethod::Longer)), &[red]),
            (Space::Lch, HueMethod::Longer)
        );
        assert_eq!(css_interpolation(None).0, Space::SrgbLegacy);
    }

    #[test]
    fn none_components_come_from_each_neighbor() {
        let stops = [
            (0., exact("oklch(0.6 0.1 30)")),
            (0.5, exact("oklch(0.6 0.1 none)")),
            (1., exact("oklch(0.6 0.1 90)")),
        ];
        let (pos, colors) = fill_skia_stops(&stops, Space::Oklch);
        assert_eq!(pos, vec![0., 0.5, 0.5, 1.]);
        assert_eq!(colors[1], colors[0]);
        assert_eq!(colors[2], colors[3]);
    }
}
