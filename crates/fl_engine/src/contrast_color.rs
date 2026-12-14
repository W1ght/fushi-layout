//! `contrast-color()`（CSS Color 5 §7）。
//!
//! Chrome 158 已默认开放：`runtime_enabled_features.json5` 里不再有对应开关，
//! `ConsumeColor` 无条件识别 `contrast-color(`（css_parsing_utils.cc `ConsumeContrastColorFunction`）。
//! 求值照 `StyleColor::UnresolvedContrastColor::Resolve`（style_color.cc）：
//!
//! 1. 参数颜色按 `toSkColor4f().toSkColor()` 量化为 8 位（Skia `Sk4f_toL32`），alpha 不参与；
//! 2. `color_utils::GetContrastRatio(SK_ColorWHITE, c)` 与 `(SK_ColorBLACK, c)`：
//!    `SkColor4f::FromColor` 按 `u8 * (1/255.0f)` 还原，`Linearize` 用 `pow(float, 2.4f)`（glibc `powf`），
//!    相对亮度 `0.2126f·R + 0.7152f·G + 0.0722f·B` 从左到右单精度求和；对比度 `(L1+0.05f)/(L2+0.05f)`，
//!    大的在分子；
//! 3. 黑色的对比度严格大于白色时取黑，否则（含相等）取白，结果不透明。
//!
//! 含 `currentColor` 的参数（例如 `contrast-color(currentColor)`）与其它颜色函数一样推迟到
//! 使用值阶段求值，见 [`super::color_parse`]。

/// `ui/gfx/color_utils.cc` 的 `Linearize`（假定 sRGB）。
fn linearize(component: f32) -> f32 {
    if component <= 0.04045 {
        component / 12.92
    } else {
        super::glibc_mathf::powf((component + 0.055) / 1.055, 2.4)
    }
}

/// `GetRelativeLuminance(SkColor)`。
fn relative_luminance([r, g, b, _]: [u8; 4]) -> f32 {
    let f = |c: u8| f32::from(c) * (1.0f32 / 255.0);
    (0.2126f32 * linearize(f(r)) + 0.7152f32 * linearize(f(g))) + 0.0722f32 * linearize(f(b))
}

/// `GetContrastRatio(float, float)`。
fn contrast_ratio(a: f32, b: f32) -> f32 {
    let a = a + 0.05;
    let b = b + 0.05;
    if a > b {
        a / b
    } else {
        b / a
    }
}

/// `contrast-color(<color>)` 的结果：参数已量化为直通 RGBA8。
pub(crate) fn resolve(param: [u8; 4]) -> [u8; 4] {
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    let lum = relative_luminance(param);
    let white = contrast_ratio(relative_luminance(WHITE), lum);
    let black = contrast_ratio(relative_luminance(BLACK), lum);
    if black > white {
        BLACK
    } else {
        WHITE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_higher_contrast_and_white_on_ties() {
        assert_eq!(resolve([255, 255, 255, 255]), [0, 0, 0, 255]);
        assert_eq!(resolve([0, 0, 0, 255]), [255, 255, 255, 255]);
        assert_eq!(resolve([255, 255, 0, 255]), [0, 0, 0, 255]);
        assert_eq!(resolve([0, 0, 255, 255]), [255, 255, 255, 255]);
        // alpha 不参与：半透明黄色仍取黑。
        assert_eq!(resolve([255, 255, 0, 10]), [0, 0, 0, 255]);
    }

    #[test]
    fn grey_threshold_is_between_117_and_119() {
        // 灰阶的分界：(L+0.05)² = 1.05·0.05 时相等，L ≈ 0.1791，约为 sRGB 118。
        let picks: Vec<bool> = (100..=140u8)
            .map(|v| resolve([v, v, v, 255]) == [0, 0, 0, 255])
            .collect();
        let first_black = picks.iter().position(|&b| b).unwrap() + 100;
        assert!((117..=119).contains(&first_black), "{first_black}");
        assert!(picks[first_black - 100..].iter().all(|&b| b));
    }
}
