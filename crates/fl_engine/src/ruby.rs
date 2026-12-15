//! CSS Ruby（`<ruby>` / `<rt>` / `<rp>`）均分与探出（overhang）算法，以及竖排纵中横（`text-combine-upright: all`）整形辅助。
//!
//! 对齐 Blink `ruby_utils.cc` / `JustificationUtils` 与 CSS Ruby / Writing Modes 规范：
//! - `ruby-align: space-around`：在 CJK 扩展机会之间均分间距，并在首尾各留半个间距（拉丁整词无内部机会时首尾各半居中）；
//! - `ruby-overhang: auto`：当 `<rt>` 宽于基文时，首尾可探出相邻普通文本（`start` 对齐只探末端），上限见 [`compute_ruby_overhang`]；
//! - 纵中横：保留能放下的自然字宽，否则按顺序尝试窄字形，最后才等比压缩原始字形的横向尺寸。

use rustybuzz::ttf_parser::Tag;
use rustybuzz::Feature;

use crate::fonts::{FontMetrics, LoadedFont};
use crate::style::RubyAlign;
use crate::text::{is_cjk_expansion_char, shape_run, ShapeOptions, ShapedGlyph, ShapedRun};

/// 词间空格之后或中日韩文字的两侧可以分配额外间距。
pub(crate) fn ruby_expansion_gap(left: &str, right: &str) -> bool {
    left.chars()
        .next_back()
        .is_some_and(|ch| ch == ' ' || is_cjk_expansion_char(ch))
        || right.chars().next().is_some_and(is_cjk_expansion_char)
}

/// 对一条 Ruby 基文或注音的字素簇前进宽度按 `ruby-align: space-around` 展开到 `target_size`。
///
/// 返回 `(每个字素簇调整后的占位宽度, 首字符前的左/上内缩 inset)`。
pub fn distribute_ruby_space_around(
    cluster_texts: &[&str],
    natural_advances: &[f64],
    target_size: f64,
) -> (Vec<f64>, f64) {
    let n = natural_advances.len();
    if n == 0 {
        return (Vec::new(), 0.0);
    }
    let nat_total: f64 = natural_advances.iter().sum();
    let extra = (target_size - nat_total).max(0.0);
    if extra <= 1e-6 {
        return (natural_advances.to_vec(), 0.0);
    }

    // 统计相邻字素簇之间的内部扩展机会（任意一侧为 CJK 字符，或位于词间空格之后）。
    let mut gap_after = vec![false; n];
    let mut num_gaps: usize = 0;
    for i in 0..n.saturating_sub(1) {
        if ruby_expansion_gap(cluster_texts[i], cluster_texts[i + 1]) {
            gap_after[i] = true;
            num_gaps += 1;
        }
    }

    // 首尾各 0.5 份 + 每个内部间隔 1.0 份 = num_gaps + 1 份。
    // 对齐 Blink `LayoutUnit` 整除：首尾内缩向零截断到 1/64 px 网格。
    let total_units = (num_gaps as f64) + 1.0;
    let gap = extra / total_units;
    let inset = ((gap * 0.5) * 64.0).trunc() / 64.0;

    let mut out = natural_advances.to_vec();
    out[0] += inset;
    for i in 0..n.saturating_sub(1) {
        if gap_after[i] {
            out[i] += gap;
        }
    }
    out[n - 1] += inset;
    (out, inset)
}

/// `ComputedStyle::FontSize()`：`ComputedPixelSize()`，四舍五入到整数像素。
pub(crate) fn css_pixel_size(font_size: f64) -> f64 {
    (font_size.max(0.0) + 0.5).floor()
}

/// 计算 Ruby 首尾可能探出（overhang）的上限，对齐 Blink `GetOverhang`（`ruby-overhang: auto`）：
/// - `space-between` 不探出；
/// - `start` 只在末端探出 `min(space, half)`，`space` 为柱宽减基文宽；
/// - 其余对齐首尾各探出 `min(基文内缩, half)`。
///
/// `half = LayoutUnit(annotation.FontSize() / 2)`，`FontSize()` 是整数像素字号再做整数除法；
/// 例如 8.75px 的注音取 `9 / 2 = 4`，不是 4.375。相邻文本是否允许探出由调用方判定。
pub fn compute_ruby_overhang(
    align: RubyAlign,
    space: f64,
    base_inset: f64,
    rt_font_size: f64,
) -> (f64, f64) {
    let half_width = (css_pixel_size(rt_font_size) / 2.0).floor();
    let layout_unit = |v: f64| (v.max(0.0) * 64.0).trunc() / 64.0;
    match align {
        RubyAlign::SpaceBetween => (0.0, 0.0),
        RubyAlign::Start => (0.0, layout_unit(space.min(half_width))),
        RubyAlign::Center | RubyAlign::SpaceAround => {
            let limit = layout_unit(base_inset.min(half_width));
            (limit, limit)
        }
    }
}

/// 计算水平排版下 `<rt>` 盒子的顶部 `y` 坐标与高度（空 `<rt>` 返回基线 `y` 与高度 `0`）。
pub fn horizontal_rt_vertical_span(
    base_text_top_y: f64,
    base_metrics: FontMetrics,
    rt_metrics: FontMetrics,
    rt_is_empty: bool,
    under: bool,
) -> (f64, f64) {
    if under {
        // 末像素下标加一得到字面边界。两者之间的距离由 typo 度量确定，
        // 不把 rt 字体自带的额外行距计入基线距离。
        let base_em_bottom = base_text_top_y
            + base_metrics.ascent
            + (base_metrics.typo_descent + 1.0).min(base_metrics.descent)
            + (rt_metrics.typo_ascent + 1.0).min(rt_metrics.ascent)
            - rt_metrics.ascent;
        if rt_is_empty {
            (base_em_bottom + rt_metrics.ascent, 0.0)
        } else {
            (base_em_bottom, rt_metrics.line_height_normal)
        }
    } else {
        let base_em_top = base_text_top_y + base_metrics.ascent
            - (base_metrics.typo_ascent + 1.0).min(base_metrics.ascent);
        let rt_top = base_em_top
            - (rt_metrics.typo_descent + 1.0).min(rt_metrics.descent)
            - rt_metrics.ascent;
        if rt_is_empty {
            (rt_top + rt_metrics.ascent, 0.0)
        } else {
            (rt_top, rt_metrics.line_height_normal)
        }
    }
}

/// 计算 `vertical-rl` 排版下 `<rt>` 盒子的左边缘 `x` 坐标与宽度（over 位于右侧，under 位于左侧）。
pub fn vertical_rl_rt_horizontal_span(
    base_col_x: f64,
    base_font_box_width: f64,
    base_font_size: f64,
    rt_font_size: f64,
    rt_metrics: FontMetrics,
    rt_is_empty: bool,
    under: bool,
) -> (f64, f64) {
    // Blink `kCentralBaseline` 下 em-box 上下半高均按 `(font_size / 2).ceil()` 对称取整，
    // 再扣去 `<rt>` 行框外侧半行距 `rt_width / 2 - rt_em_half`，使 over/under 两侧关于中央基线完全对称。
    let central_x = base_col_x + base_font_box_width / 2.0;
    let rt_width = rt_metrics.line_height_normal;
    let base_em_half = (base_font_size / 2.0).ceil();
    let rt_em_half = (rt_font_size / 2.0).ceil();
    let rt_leading = rt_width / 2.0 - rt_em_half;
    let rt_x = if under {
        central_x - base_em_half + rt_leading - rt_width
    } else {
        central_x + base_em_half - rt_leading
    };
    if rt_is_empty {
        // 空注音没有字形盒，起点取整数中央基线。保留列本身的亚像素位置，
        // 只对字体盒的半宽向下取整，奇数宽度时与几何中心相差半像素。
        (rt_x + (rt_width / 2.0).floor(), 0.0)
    } else {
        (rt_x, rt_width)
    }
}

/// 竖排纵中横（`text-combine-upright: all`）水平整形结果。
pub struct CombinedRun {
    pub total_width: f64,
    pub cluster_widths: Vec<f64>,
    pub glyphs: Vec<ShapedGlyph>,
}

/// 对没有装饰线的 `text-combine-upright: all` 片段执行水平整形；横向两端可各探出 0.05em（CSS Writing Modes §10.1.1）。
pub fn shape_text_combine(
    text: &str,
    cluster_ranges: &[(usize, usize)],
    font: &LoadedFont,
    font_size: f64,
    font_weight: u16,
    lang: Option<&str>,
) -> CombinedRun {
    shape_combined_glyphs(
        text,
        cluster_ranges,
        font,
        font_size,
        font_weight,
        lang,
        font_size * 1.1,
    )
    .0
}

/// 同 [`fit_text_combine`]，但字形坐标、前进量与簇宽已按横向缩放率压缩；同时返回该比例，
/// 栅格化时仍需按它缩放轮廓。`limit` 是组合盒可用宽度（有上、下划线时 Blink 只给 1em）。
pub(crate) fn shape_combined_glyphs(
    text: &str,
    cluster_ranges: &[(usize, usize)],
    font: &LoadedFont,
    font_size: f64,
    font_weight: u16,
    lang: Option<&str>,
    limit: f64,
) -> (CombinedRun, f64) {
    let (mut run, scale) = fit_text_combine(
        text,
        cluster_ranges,
        font,
        font_size,
        font_weight,
        lang,
        limit,
    );
    if scale < 1.0 {
        // 压缩后总宽恰为上限，避免乘法舍入误差影响居中。
        run.total_width = limit;
    }
    for w in &mut run.cluster_widths {
        *w *= scale;
    }
    for glyph in &mut run.glyphs {
        glyph.x_advance *= scale;
        glyph.x_offset *= scale;
    }
    (run, scale)
}

/// 返回局部坐标中的整形结果和横向缩放率。布局端须先求每个簇的局部矩形，再变换到行内。
pub(crate) fn fit_text_combine(
    text: &str,
    cluster_ranges: &[(usize, usize)],
    font: &LoadedFont,
    font_size: f64,
    font_weight: u16,
    lang: Option<&str>,
    limit: f64,
) -> (CombinedRun, f64) {
    let shape = |features: &[Feature]| {
        shape_run(
            text,
            font,
            ShapeOptions {
                font_size,
                font_weight,
                rtl: false,
                vertical: false,
                lang,
                letter_spacing: 0.0,
                word_spacing: 0.0,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: features,
                // 这里没有元素样式；text-combine-upright 的宽度变体由调用方的特性列表给出。
                font: crate::font_features::FontContext::normal(),
            },
        )
    };

    let (shaped, scale) = select_combine_width(shape, limit);
    let mut cluster_widths = vec![0.0_f64; cluster_ranges.len()];
    for g in &shaped.glyphs {
        if let Some(pos) = cluster_ranges
            .iter()
            .position(|&(s, e)| s < e && g.cluster_byte >= s && g.cluster_byte < e)
        {
            cluster_widths[pos] += g.x_advance;
        }
    }

    (
        CombinedRun {
            total_width: shaped.total_advance,
            cluster_widths,
            glyphs: shaped.glyphs,
        },
        scale,
    )
}

fn select_combine_width(
    mut shape: impl FnMut(&[Feature]) -> ShapedRun,
    limit: f64,
) -> (ShapedRun, f64) {
    let natural = shape(&[]);
    if limit <= 0.0 || natural.total_advance <= limit {
        return (natural, 1.0);
    }
    // Blink 按整段实测宽度选择首个能放下的变体。全部超宽时保留自然字宽之间的比例。
    for tag in [b"hwid", b"twid", b"qwid"] {
        let candidate = shape(&[Feature::new(Tag::from_bytes(tag), 1, ..)]);
        if candidate.total_advance <= limit {
            return (candidate, 1.0);
        }
    }
    let scale = limit / natural.total_advance;
    (natural, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_chooses_the_widest_fitting_variant_before_scaling() {
        let select = |widths: &[f64], limit: f64| {
            let mut attempts = 0;
            let (run, scale) = select_combine_width(
                |features| {
                    let expected = [None, Some(b"hwid"), Some(b"twid"), Some(b"qwid")];
                    assert_eq!(
                        features.first().map(|f| f.tag),
                        expected[attempts].map(Tag::from_bytes)
                    );
                    let total_advance = widths[attempts];
                    attempts += 1;
                    ShapedRun {
                        font_family: String::new(),
                        total_advance,
                        glyphs: vec![],
                    }
                },
                limit,
            );
            (run.total_advance, scale)
        };
        assert_eq!(select(&[0.0], 0.0), (0.0, 1.0));
        assert_eq!(select(&[11.0], 11.0), (11.0, 1.0));
        assert_eq!(select(&[14.0, 10.0], 11.0), (10.0, 1.0));
        assert_eq!(select(&[22.0, 16.0, 9.0], 11.0), (9.0, 1.0));
        assert_eq!(select(&[22.0, 18.0, 16.0, 14.0], 11.0), (22.0, 0.5));
    }

    #[test]
    fn space_around_truncates_inset_and_overhang_to_layout_unit() {
        // 奇数 1/64 px 余量（35/64 px）：对称首尾 inset 各向零截断为 17/64 px，
        // 单字符基文总宽为 16 + 34/64 = 16.53125（对齐 Blink LayoutUnit 整数除以 2）。
        let col_size = 16.0 + 35.0 / 64.0;
        let (advs, inset) = distribute_ruby_space_around(&["典"], &[16.0], col_size);
        assert_eq!(inset, 17.0 / 64.0);
        assert_eq!(advs, vec![16.0 + 34.0 / 64.0]);

        // 偶数 1/64 px 余量（412/64 px）：对称 inset 各为 206/64 px，单字符总宽精确等于列宽。
        let even_col = 16.0 + 412.0 / 64.0;
        let (even_advs, even_inset) = distribute_ruby_space_around(&["声"], &[16.0], even_col);
        assert_eq!(even_inset, 206.0 / 64.0);
        assert_eq!(even_advs, vec![even_col]);

        // 探出量上限亦向零截断至 1/64 px 网格。
        let around = RubyAlign::SpaceAround;
        let tiny = 17.0 / 64.0;
        assert_eq!(compute_ruby_overhang(around, 1.0, tiny, 8.0), (tiny, tiny));
        // 上限按整数像素字号整除：7px → 3，8.75px → round(8.75) = 9 → 4，9.5px → 10 → 5。
        assert_eq!(compute_ruby_overhang(around, 10.0, 5.0, 7.0), (3.0, 3.0));
        let center = RubyAlign::Center;
        assert_eq!(compute_ruby_overhang(center, 20.0, 8.75, 8.75), (4.0, 4.0));
        assert_eq!(compute_ruby_overhang(around, 20.0, 8.75, 9.5), (5.0, 5.0));
        // start 对齐不看基文内缩，只在末端探出 min(space, half)；space-between 不探出。
        let start = RubyAlign::Start;
        assert_eq!(compute_ruby_overhang(start, 48.0, 0.0, 16.0), (0.0, 8.0));
        assert_eq!(compute_ruby_overhang(start, 3.5, 0.0, 16.0), (0.0, 3.5));
        let between = RubyAlign::SpaceBetween;
        assert_eq!(compute_ruby_overhang(between, 48.0, 0.0, 16.0), (0.0, 0.0));
    }

    #[test]
    fn space_around_expands_once_after_word_space() {
        // "m4 goi1" 只有空格之后一处扩展机会：'4' 保持自然宽，' ' 得到完整间距，首尾各得半份。
        let texts = ["m", "4", " ", "g", "o", "i", "1"];
        let nat = [6.5, 4.0, 1.5, 4.0, 4.0, 2.0, 4.0];
        let (advs, inset) = distribute_ruby_space_around(&texts, &nat, 28.0);
        assert_eq!(inset, 0.5);
        assert_eq!(advs, vec![7.0, 4.0, 2.5, 4.0, 4.0, 2.0, 4.5]);
    }

    fn stub_metrics(line_height_normal: f64) -> FontMetrics {
        FontMetrics {
            ascent: line_height_normal * 0.8,
            descent: line_height_normal * 0.2,
            line_height_normal,
            typo_ascent: line_height_normal * 0.8,
            typo_descent: line_height_normal * 0.2,
            line_gap: 0.0,
        }
    }

    #[test]
    fn vertical_rl_rt_span_is_symmetric_for_odd_and_fractional_font_sizes() {
        // 对应 Chromium 实测：(base_fs, base_w, rt_fs, rt_w, expected_gap_from_central)
        let cases = [
            (12.0, 17.0, 6.0, 9.0, 4.5),
            (13.0, 19.0, 6.5, 10.0, 6.0),
            (14.0, 20.0, 7.0, 10.0, 6.0),
            (14.0, 20.0, 6.2, 9.0, 6.5),
            (15.0, 21.0, 7.5, 11.0, 6.5),
            (16.0, 24.0, 8.0, 11.0, 6.5),
            (17.0, 25.0, 8.5, 12.0, 8.0),
            (18.0, 26.0, 9.0, 13.0, 7.5),
            (19.0, 27.0, 9.5, 14.0, 8.0),
            (20.0, 29.0, 10.0, 15.0, 7.5),
        ];
        for (base_fs, base_w, rt_fs, rt_w, expected_gap) in cases {
            let base_x = 1800.0;
            let central = base_x + base_w / 2.0;
            let m = stub_metrics(rt_w);
            let (over_x, over_w) =
                vertical_rl_rt_horizontal_span(base_x, base_w, base_fs, rt_fs, m, false, false);
            let (under_x, under_w) =
                vertical_rl_rt_horizontal_span(base_x, base_w, base_fs, rt_fs, m, false, true);
            for (under, origin) in [(false, over_x), (true, under_x)] {
                let empty =
                    vertical_rl_rt_horizontal_span(base_x, base_w, base_fs, rt_fs, m, true, under);
                assert_eq!(empty, (origin + (rt_w / 2.0).floor(), 0.0));
            }
            assert_eq!(over_w, rt_w);
            assert_eq!(under_w, rt_w);
            assert_eq!(over_x - central, expected_gap, "over base_fs={base_fs}");
            assert_eq!(
                central - (under_x + under_w),
                expected_gap,
                "under base_fs={base_fs}"
            );
        }
    }
}
