//! CSS Ruby（`<ruby>` / `<rt>` / `<rp>`）均分与探出（overhang）算法，以及竖排纵中横（`text-combine-upright: all`）整形辅助。
//!
//! 对齐 Blink `ruby_utils.cc` / `JustificationUtils` 与 CSS Ruby / Writing Modes 规范：
//! - `ruby-align: space-around`：在 CJK 扩展机会之间均分间距，并在首尾各留半个间距（拉丁整词无内部机会时首尾各半居中）；
//! - `ruby-overhang: auto`：当 `<rt>` 宽于基文时，允许首尾探出相邻普通文本最多 `min(base_inset, rt_font_size / 2)`；
//! - 纵中横：2/3/4 字符优先尝试 OpenType `hwid` / `twid` / `qwid`，仍超 `1.1em` 时按比例压缩至 `1em`。

use rustybuzz::ttf_parser::Tag;
use rustybuzz::Feature;

use crate::fonts::{FontMetrics, LoadedFont};
use crate::text::{is_cjk_expansion_char, shape_run, ShapeOptions, ShapedGlyph};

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

    // 统计相邻字素簇之间的内部扩展机会（任意一侧为 CJK 字符或空白）。
    let mut gap_after = vec![false; n];
    let mut num_gaps: usize = 0;
    for i in 0..n.saturating_sub(1) {
        let left_cjk = cluster_texts[i]
            .chars()
            .next_back()
            .is_some_and(|c| c == ' ' || is_cjk_expansion_char(c));
        let right_cjk = cluster_texts[i + 1]
            .chars()
            .next()
            .is_some_and(|c| c == ' ' || is_cjk_expansion_char(c));
        if left_cjk || right_cjk {
            gap_after[i] = true;
            num_gaps += 1;
        }
    }

    // 首尾各 0.5 份 + 每个内部间隔 1.0 份 = num_gaps + 1 份。
    let total_units = (num_gaps as f64) + 1.0;
    let gap = extra / total_units;
    let inset = gap / 2.0;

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

/// 计算 Ruby 首尾允许探出（overhang）量，对齐 Blink `ComputeRubyOverhang`。
pub fn compute_ruby_overhang(
    base_inset: f64,
    rt_font_size: f64,
    can_overhang_start: bool,
    can_overhang_end: bool,
) -> (f64, f64) {
    let limit = base_inset.max(0.0).min(rt_font_size / 2.0);
    let start = if can_overhang_start { limit } else { 0.0 };
    let end = if can_overhang_end { limit } else { 0.0 };
    (start, end)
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
        let base_em_bottom = base_text_top_y + base_metrics.ascent + base_metrics.typo_descent;
        if rt_is_empty {
            (base_em_bottom + rt_metrics.ascent, 0.0)
        } else {
            (base_em_bottom, rt_metrics.line_height_normal)
        }
    } else {
        let base_em_top = base_text_top_y + (base_metrics.ascent - base_metrics.typo_ascent);
        let rt_top = base_em_top - rt_metrics.line_height_normal;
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
    // Blink `FontMetrics` 中央基线（`kCentralBaseline`）：em-box 上半向下取整、下半向上取整。
    let central_x = base_col_x + base_font_box_width / 2.0;
    let rt_width = rt_metrics.line_height_normal;
    if under {
        let base_em_under = (base_font_size / 2.0).ceil();
        let base_under_edge = central_x - base_em_under;
        let rt_em_over = (rt_font_size / 2.0).floor();
        let rt_over_leading = rt_width / 2.0 - rt_em_over;
        let rt_x = base_under_edge + rt_over_leading - rt_width;
        if rt_is_empty {
            (rt_x + rt_width / 2.0, 0.0)
        } else {
            (rt_x, rt_width)
        }
    } else {
        let base_em_over = (base_font_size / 2.0).floor();
        let base_over_edge = central_x + base_em_over;
        let rt_em_under = (rt_font_size / 2.0).ceil();
        let rt_under_leading = rt_width / 2.0 - rt_em_under;
        let rt_x = base_over_edge - rt_under_leading;
        if rt_is_empty {
            (rt_x + rt_width / 2.0, 0.0)
        } else {
            (rt_x, rt_width)
        }
    }
}

/// 竖排纵中横（`text-combine-upright: all`）水平整形结果。
pub struct CombinedRun {
    pub total_width: f64,
    pub cluster_widths: Vec<f64>,
    pub glyphs: Vec<ShapedGlyph>,
}

/// 对 `text-combine-upright: all` 片段执行水平整形（2/3/4 字符优先尝试 `hwid`/`twid`/`qwid`）。
pub fn shape_text_combine(
    text: &str,
    cluster_ranges: &[(usize, usize)],
    font: &LoadedFont,
    font_size: f64,
    font_weight: u16,
    lang: Option<&str>,
) -> CombinedRun {
    let count = cluster_ranges.len();
    let width_tag = match count {
        2 => Some(Tag::from_bytes(b"hwid")),
        3 => Some(Tag::from_bytes(b"twid")),
        4 => Some(Tag::from_bytes(b"qwid")),
        _ => None,
    };
    let extra_feats: Vec<Feature> = width_tag
        .into_iter()
        .map(|tag| Feature::new(tag, 1, ..))
        .collect();

    let shaped = shape_run(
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
            extra_features: &extra_feats,
        },
    );

    let mut cluster_widths = vec![0.0_f64; count];
    for g in &shaped.glyphs {
        if let Some(pos) = cluster_ranges
            .iter()
            .position(|&(s, e)| s < e && g.cluster_byte >= s && g.cluster_byte < e)
        {
            cluster_widths[pos] += g.x_advance;
        }
    }

    let mut total_width = shaped.total_advance;
    let mut glyphs = shaped.glyphs;
    // 若仍超过 1.1em，按 CSS Writing Modes 缩放至 1em。
    if total_width > font_size * 1.1 && total_width > 0.0 {
        let ratio = font_size / total_width;
        for w in &mut cluster_widths {
            *w *= ratio;
        }
        for g in &mut glyphs {
            g.x_advance *= ratio;
            g.x_offset *= ratio;
        }
        total_width = font_size;
    }

    CombinedRun {
        total_width,
        cluster_widths,
        glyphs,
    }
}
