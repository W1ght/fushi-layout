//! 对照矩阵展开（`conformance/matrix.toml`）。
//!
//! 规则见 `docs/conformance.md`：`[[core]]` 组合必跑，其余维度采用确定性两两覆盖
//! （pairwise covering array）生成，保证全部 7 个维度之间任意一对取值组合至少出现一次，
//! 同时避免全排列爆炸（4320 → ~30 余个组合）。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct MatrixConfig {
    pub dimensions: Dimensions,
    #[serde(default)]
    pub core: Vec<Variant>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Dimensions {
    pub viewport: Vec<String>,
    pub device_pixel_ratio: Vec<f64>,
    pub font_size_px: Vec<u32>,
    pub line_height: Vec<String>,
    pub writing_mode: Vec<String>,
    pub theme: Vec<String>,
    pub ui_scale: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Variant {
    pub viewport: String,
    pub device_pixel_ratio: f64,
    pub font_size_px: u32,
    pub line_height: String,
    pub writing_mode: String,
    pub theme: String,
    pub ui_scale: f64,
}

/// 展开后的单个矩阵组合，供批量运行器与参考端提取器直接使用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpandedVariant {
    /// 完整 7 维度组合 id，如 `w360-h640-dpr2-f16-lhnormal-hor-light-s1`。
    pub id: String,
    /// 只含 4 个文档维度（视口、DPR、字号、行高）的 id，如 `w360-h640-dpr2-f16-lhnormal`。
    /// 参考端提取器现已注入全部 7 个维度、按 [`Self::id`] 落盘，批量对照用完整 id；
    /// 这个 id 只供 `--active-dims` 按 4 维去重的旧用法。
    pub extract_id: String,
    /// 是否来自 `[[core]]`。
    pub core: bool,
    pub viewport: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub device_pixel_ratio: f64,
    pub font_size_px: u32,
    pub line_height: String,
    pub writing_mode: String,
    pub theme: String,
    pub ui_scale: f64,
}

impl MatrixConfig {
    pub fn from_toml(text: &str) -> Result<MatrixConfig, String> {
        toml::from_str(text).map_err(|e| format!("matrix.toml 无法解析：{e}"))
    }
}

/// 展开矩阵配置。
///
/// - `core_only = true`：仅输出去重后的 `[[core]]` 组合；
/// - `core_only = false`：`[[core]]` 全量 + 确定性 pairwise 覆盖全部 7 维度的所有二元对。
pub fn expand(config: &MatrixConfig, core_only: bool) -> Result<Vec<ExpandedVariant>, String> {
    let sizes = validate_dimensions(&config.dimensions)?;
    let mut rows: Vec<([usize; 7], bool)> = Vec::new();
    let mut seen_rows: BTreeSet<[usize; 7]> = BTreeSet::new();

    for (idx, c) in config.core.iter().enumerate() {
        let row = variant_to_indices(c, &config.dimensions)
            .map_err(|e| format!("matrix.toml core[{idx}] 无效：{e}"))?;
        if seen_rows.insert(row) {
            rows.push((row, true));
        }
    }

    if !core_only {
        let mut uncovered = all_pairs(&sizes);
        for (row, _) in &rows {
            mark_covered(row, &mut uncovered);
        }

        // 维度填充顺序：取值域从大到小，相同按索引升序，保证完全确定性且组合数紧凑。
        let mut fill_order: [usize; 7] = [0, 1, 2, 3, 4, 5, 6];
        fill_order.sort_by(|&a, &b| sizes[b].cmp(&sizes[a]).then_with(|| a.cmp(&b)));

        while !uncovered.is_empty() {
            let seed = pick_seed_pair(&uncovered);
            let row = build_row(seed, &sizes, &fill_order, &uncovered);
            mark_covered(&row, &mut uncovered);
            if seen_rows.insert(row) {
                rows.push((row, false));
            }
        }
    }

    rows.into_iter()
        .map(|(row, is_core)| indices_to_expanded(&row, is_core, &config.dimensions))
        .collect()
}

/// 按 4 个文档维度（`extract_id`）去重，保持原有顺序与 `core` 标记（`--active-dims` 用）。
pub fn dedup_active_extract(variants: &[ExpandedVariant]) -> Vec<ExpandedVariant> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut out: Vec<ExpandedVariant> = Vec::new();
    for v in variants {
        if seen.insert(v.extract_id.as_str()) {
            out.push(v.clone());
        }
    }
    out
}

/// 校验 `[dimensions]` 合法性并返回 7 个维度的取值个数。
fn validate_dimensions(d: &Dimensions) -> Result<[usize; 7], String> {
    let check_non_empty = |name: &str, len: usize| -> Result<(), String> {
        if len == 0 {
            Err(format!("matrix.toml [dimensions] {name} 不能为空"))
        } else {
            Ok(())
        }
    };
    check_non_empty("viewport", d.viewport.len())?;
    check_non_empty("device_pixel_ratio", d.device_pixel_ratio.len())?;
    check_non_empty("font_size_px", d.font_size_px.len())?;
    check_non_empty("line_height", d.line_height.len())?;
    check_non_empty("writing_mode", d.writing_mode.len())?;
    check_non_empty("theme", d.theme.len())?;
    check_non_empty("ui_scale", d.ui_scale.len())?;

    // 取值重复会展开出 id 相同的重复组合（参考端输出互相覆盖、格子重复计数）。
    check_unique("viewport", &d.viewport)?;
    check_unique("device_pixel_ratio", &d.device_pixel_ratio)?;
    check_unique("font_size_px", &d.font_size_px)?;
    check_unique("line_height", &d.line_height)?;
    check_unique("writing_mode", &d.writing_mode)?;
    check_unique("theme", &d.theme)?;
    check_unique("ui_scale", &d.ui_scale)?;

    for vp in &d.viewport {
        parse_viewport(vp)?;
    }
    for &dpr in &d.device_pixel_ratio {
        if !dpr.is_finite() || dpr <= 0.0 {
            return Err(format!("device_pixel_ratio 必须是有限正数：{dpr}"));
        }
    }
    for &fs in &d.font_size_px {
        if fs == 0 {
            return Err("font_size_px 必须大于 0".to_owned());
        }
    }
    for &s in &d.ui_scale {
        if !s.is_finite() || s <= 0.0 {
            return Err(format!("ui_scale 必须是有限正数：{s}"));
        }
    }

    Ok([
        d.viewport.len(),
        d.device_pixel_ratio.len(),
        d.font_size_px.len(),
        d.line_height.len(),
        d.writing_mode.len(),
        d.theme.len(),
        d.ui_scale.len(),
    ])
}

/// 维度取值不得重复（浮点按数值相等判断，`2` 与 `2.0` 视为重复）。
fn check_unique<T: PartialEq + std::fmt::Display>(name: &str, values: &[T]) -> Result<(), String> {
    for (i, v) in values.iter().enumerate() {
        if values[..i].contains(v) {
            return Err(format!("matrix.toml [dimensions] {name} 存在重复取值：{v}"));
        }
    }
    Ok(())
}

fn parse_viewport(vp: &str) -> Result<(u32, u32), String> {
    let Some((w_str, h_str)) = vp.split_once('x') else {
        return Err(format!("viewport 格式非法：{vp}"));
    };
    let parse_pos = |s: &str| -> Result<u32, String> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("viewport 格式非法：{vp}"));
        }
        let n: u32 = s.parse().map_err(|_| format!("viewport 格式非法：{vp}"))?;
        if n == 0 {
            return Err(format!("viewport 宽高必须大于 0：{vp}"));
        }
        Ok(n)
    };
    Ok((parse_pos(w_str)?, parse_pos(h_str)?))
}

fn variant_to_indices(v: &Variant, d: &Dimensions) -> Result<[usize; 7], String> {
    let idx_str = |name: &str, list: &[String], val: &str| -> Result<usize, String> {
        list.iter()
            .position(|x| x == val)
            .ok_or_else(|| format!("{name}={val} 不在 [dimensions] 中"))
    };
    let idx_f64 = |name: &str, list: &[f64], val: f64| -> Result<usize, String> {
        list.iter()
            .position(|&x| x == val)
            .ok_or_else(|| format!("{name}={val} 不在 [dimensions] 中"))
    };
    let idx_u32 = |name: &str, list: &[u32], val: u32| -> Result<usize, String> {
        list.iter()
            .position(|&x| x == val)
            .ok_or_else(|| format!("{name}={val} 不在 [dimensions] 中"))
    };
    Ok([
        idx_str("viewport", &d.viewport, &v.viewport)?,
        idx_f64(
            "device_pixel_ratio",
            &d.device_pixel_ratio,
            v.device_pixel_ratio,
        )?,
        idx_u32("font_size_px", &d.font_size_px, v.font_size_px)?,
        idx_str("line_height", &d.line_height, &v.line_height)?,
        idx_str("writing_mode", &d.writing_mode, &v.writing_mode)?,
        idx_str("theme", &d.theme, &v.theme)?,
        idx_f64("ui_scale", &d.ui_scale, v.ui_scale)?,
    ])
}

type PairKey = (usize, usize, usize, usize);

fn canonical_pair(d1: usize, v1: usize, d2: usize, v2: usize) -> PairKey {
    if d1 < d2 {
        (d1, v1, d2, v2)
    } else {
        (d2, v2, d1, v1)
    }
}

fn all_pairs(sizes: &[usize; 7]) -> BTreeSet<PairKey> {
    let mut set: BTreeSet<PairKey> = BTreeSet::new();
    for d1 in 0..7 {
        for d2 in (d1 + 1)..7 {
            for v1 in 0..sizes[d1] {
                for v2 in 0..sizes[d2] {
                    set.insert((d1, v1, d2, v2));
                }
            }
        }
    }
    set
}

fn mark_covered(row: &[usize; 7], uncovered: &mut BTreeSet<PairKey>) {
    for d1 in 0..7 {
        for d2 in (d1 + 1)..7 {
            uncovered.remove(&(d1, row[d1], d2, row[d2]));
        }
    }
}

/// 挑选在未覆盖集合中关联度最高的一对取值作为新行种子。
fn pick_seed_pair(uncovered: &BTreeSet<PairKey>) -> PairKey {
    let mut degree = [[0usize; 64]; 7];
    let mut use_fast = true;
    for &(d1, v1, d2, v2) in uncovered {
        if v1 >= 64 || v2 >= 64 {
            use_fast = false;
            break;
        }
        degree[d1][v1] += 1;
        degree[d2][v2] += 1;
    }
    if !use_fast {
        return *uncovered.iter().next().expect("uncovered 非空");
    }
    let mut best: Option<(usize, PairKey)> = None;
    for &pair in uncovered {
        let (d1, v1, d2, v2) = pair;
        let score = degree[d1][v1] + degree[d2][v2];
        match best {
            None => best = Some((score, pair)),
            Some((best_score, _)) if score > best_score => best = Some((score, pair)),
            _ => {}
        }
    }
    best.expect("uncovered 非空").1
}

/// 从种子对出发，贪心补全其余 5 个维度以最大化单行新覆盖的二元对数量。
fn build_row(
    seed: PairKey,
    sizes: &[usize; 7],
    fill_order: &[usize; 7],
    uncovered: &BTreeSet<PairKey>,
) -> [usize; 7] {
    let (sd1, sv1, sd2, sv2) = seed;
    let mut row: [Option<usize>; 7] = [None; 7];
    row[sd1] = Some(sv1);
    row[sd2] = Some(sv2);

    for &dim in fill_order {
        if row[dim].is_some() {
            continue;
        }
        let mut best_val: usize = 0;
        let mut best_score: (usize, usize) = (0, 0);
        for val in 0..sizes[dim] {
            let mut newly_covered: usize = 0;
            for (other_dim, other_val) in row.iter().enumerate() {
                if let Some(ov) = other_val {
                    if uncovered.contains(&canonical_pair(dim, val, other_dim, *ov)) {
                        newly_covered += 1;
                    }
                }
            }
            let mut future_potential: usize = 0;
            for other_dim in 0..7 {
                if other_dim != dim && row[other_dim].is_none() {
                    for ov in 0..sizes[other_dim] {
                        if uncovered.contains(&canonical_pair(dim, val, other_dim, ov)) {
                            future_potential += 1;
                        }
                    }
                }
            }
            let score = (newly_covered, future_potential);
            if val == 0 || score > best_score {
                best_score = score;
                best_val = val;
            }
        }
        row[dim] = Some(best_val);
    }

    [
        row[0].expect("dim 0 已填"),
        row[1].expect("dim 1 已填"),
        row[2].expect("dim 2 已填"),
        row[3].expect("dim 3 已填"),
        row[4].expect("dim 4 已填"),
        row[5].expect("dim 5 已填"),
        row[6].expect("dim 6 已填"),
    ]
}

fn writing_mode_slug(wm: &str) -> &str {
    match wm {
        "horizontal-tb" => "hor",
        "vertical-rl" => "vrl",
        "vertical-lr" => "vlr",
        other => other,
    }
}

fn indices_to_expanded(
    row: &[usize; 7],
    core: bool,
    d: &Dimensions,
) -> Result<ExpandedVariant, String> {
    let viewport = d.viewport[row[0]].clone();
    let (viewport_width, viewport_height) = parse_viewport(&viewport)?;
    let device_pixel_ratio = d.device_pixel_ratio[row[1]];
    let font_size_px = d.font_size_px[row[2]];
    let line_height = d.line_height[row[3]].clone();
    let writing_mode = d.writing_mode[row[4]].clone();
    let theme = d.theme[row[5]].clone();
    let ui_scale = d.ui_scale[row[6]];

    let extract_id = format!(
        "w{viewport_width}-h{viewport_height}-dpr{device_pixel_ratio}-f{font_size_px}-lh{line_height}"
    );
    let wm_slug = writing_mode_slug(&writing_mode);
    let id = format!("{extract_id}-{wm_slug}-{theme}-s{ui_scale}");

    Ok(ExpandedVariant {
        id,
        extract_id,
        core,
        viewport,
        viewport_width,
        viewport_height,
        device_pixel_ratio,
        font_size_px,
        line_height,
        writing_mode,
        theme,
        ui_scale,
    })
}
