//! 本地真实词典抽样对照与脱敏汇总（Issue #21）。
//!
//! 真实词典（MDX/MDD、Yomitan、DSL、StarDict）受版权保护，不进入公共语料库。
//! 本模块对本机导出的词典条目 HTML 做确定性抽样并比对参考端与被测端的 L1 转储，
//! 严格剥离全部词头文件名、正文文本与字素簇字符串，仅输出通过数、失败类型计数与
//! 结构指纹摘要，可直接用于向 `dictionaries.toml` 的 `[[targets]]` 回报兼容情况。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use fl_tree::{LayoutDump, Rect};
use serde::Serialize;

use crate::diff::{self, Mismatch};

/// 单个被抽样条目的本机输入定位（不序列化到对外报告中）。
#[derive(Debug, Clone)]
pub struct SampledEntry {
    /// 脱敏匿名编号，如 `entry-0001`。
    pub anon_id: String,
    /// 相对条目根目录的 POSIX 路径（仅本机读取文件用，严禁写入对外报告）。
    pub rel_path: String,
    pub html_path: PathBuf,
}

/// 单个失败条目的脱敏结构摘要（不含任何正文、词头或本机路径）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RedactedFailure {
    pub anon_id: String,
    pub html_bytes: usize,
    /// 检测到的 HTML/CSS 结构特征（如 `custom-properties`、`pseudo-elements`、`scripts`）。
    pub features: Vec<String>,
    /// 若缺少参考/被测转储或 JSON 无效，记录脱敏错误类别。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub io_error_kind: Option<&'static str>,
    pub mismatch_count: usize,
    pub mismatches_by_kind: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_mismatch: Option<RedactedMismatch>,
}

/// 单处 L1 差异的脱敏视图（剥离全部文本与字符串，仅保留结构路径、类型与数值偏差）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RedactedMismatch {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_rect_delta: Option<f64>,
}

/// 可安全公开回报的本地词典兼容汇总报告。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LocalDictReport {
    pub dict_name: String,
    pub format: String,
    pub variant: String,
    pub seed: u64,
    pub total_discovered: usize,
    pub sampled: usize,
    pub passed: usize,
    pub failed: usize,
    pub pass_rate_pct: f64,
    /// 所有抽样条目的特征出现次数统计。
    pub sampled_feature_counts: BTreeMap<String, usize>,
    /// 仅失败条目的特征出现次数统计，便于定位高发机制缺口。
    pub failing_feature_counts: BTreeMap<String, usize>,
    /// 全部失败条目按差异类型汇总的计数。
    pub mismatches_by_kind: BTreeMap<String, usize>,
    pub failures: Vec<RedactedFailure>,
}

/// 递归发现目录下全部 `.html` 条目，按确定性种子抽样最多 `sample_size` 条。
pub fn sample_entries(
    entries_dir: &Path,
    sample_size: usize,
    seed: u64,
) -> Result<(usize, Vec<SampledEntry>), String> {
    if sample_size == 0 {
        return Err("抽样数 sample_size 必须大于 0".to_owned());
    }
    let mut files: Vec<PathBuf> = Vec::new();
    collect_html_files(entries_dir, &mut files)?;
    files.sort();
    let total = files.len();
    if total == 0 {
        return Err(format!(
            "条目目录 {} 下没有找到任何 .html 文件",
            entries_dir.display()
        ));
    }

    let k = sample_size.min(total);
    let mut indices: Vec<usize> = (0..total).collect();
    let mut state = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    for i in 0..k {
        state = splitmix64_next(state);
        let j = i + ((state as usize) % (total - i));
        indices.swap(i, j);
    }
    let mut chosen: Vec<usize> = indices[..k].to_vec();
    chosen.sort_unstable();

    let mut out: Vec<SampledEntry> = Vec::with_capacity(k);
    for (seq, idx) in chosen.into_iter().enumerate() {
        let html_path = files[idx].clone();
        let rel = html_path
            .strip_prefix(entries_dir)
            .map_err(|e| format!("无法计算相对路径：{e}"))?;
        out.push(SampledEntry {
            anon_id: format!("entry-{:04}", seq + 1),
            rel_path: path_to_posix(rel),
            html_path,
        });
    }
    Ok((total, out))
}

/// 提取 HTML/CSS 的纯结构特征指纹（绝不读取或保留任何词条正文）。
pub fn fingerprint_html(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut features: BTreeSet<&'static str> = BTreeSet::new();

    if lower.contains("var(--") || has_css_custom_prop_decl(&lower) {
        features.insert("custom-properties");
    }
    if lower.contains("::before") || lower.contains("::after") || lower.contains("::marker") {
        features.insert("pseudo-elements");
    }
    if lower.contains("display: flex")
        || lower.contains("display:flex")
        || lower.contains("inline-flex")
    {
        features.insert("flex");
    }
    if lower.contains("display: grid") || lower.contains("display:grid") {
        features.insert("grid");
    }
    if lower.contains("<table")
        || lower.contains("display: table")
        || lower.contains("display:table")
    {
        features.insert("table");
    }
    if lower.contains("position: absolute")
        || lower.contains("position:absolute")
        || lower.contains("position: relative")
        || lower.contains("position:relative")
        || lower.contains("float:")
    {
        features.insert("positioning");
    }
    if lower.contains("border-radius")
        || lower.contains("box-shadow")
        || lower.contains("background-image")
        || lower.contains("linear-gradient")
    {
        features.insert("box-decoration");
    }
    if lower.contains("transform:") || lower.contains("transition:") || lower.contains("@keyframes")
    {
        features.insert("transforms-transitions");
    }
    if lower.contains("@font-face") {
        features.insert("web-fonts");
    }
    if lower.contains("@media") {
        features.insert("media-queries");
    }
    if lower.contains("<img") || lower.contains("<svg") {
        features.insert("images");
    }
    if lower.contains("entry://") {
        features.insert("entry-links");
    }
    if lower.contains("sound://") {
        features.insert("sound-links");
    }
    if lower.contains("<script") {
        features.insert("scripts");
        if lower.contains("<script ") && lower.contains("src=") {
            features.insert("script-src");
        }
        if lower.contains("jquery") {
            features.insert("jquery");
        }
    }
    if lower.contains("<ruby") {
        features.insert("ruby");
    }
    if lower.contains("writing-mode") {
        features.insert("vertical");
    }
    if lower.contains("data-sc-") {
        features.insert("structured-content");
    }
    if lower.contains("white-space: pre") || lower.contains("white-space:pre") {
        features.insert("plain-text");
    }

    features.into_iter().map(str::to_owned).collect()
}

/// 批量比对抽样词条的参考转储与被测转储，产出严格脱敏报告。
#[allow(clippy::too_many_arguments)]
pub fn evaluate_sample(
    dict_name: &str,
    format: &str,
    variant: &str,
    seed: u64,
    total_discovered: usize,
    entries: &[SampledEntry],
    ref_dir: &Path,
    actual_dir: &Path,
    tolerance: f64,
) -> Result<LocalDictReport, String> {
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err(format!("容差必须是有限非负数：{tolerance}"));
    }

    let mut passed: usize = 0;
    let mut sampled_feature_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut failing_feature_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_mismatches_by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures: Vec<RedactedFailure> = Vec::new();

    for entry in entries {
        let html = fs::read_to_string(&entry.html_path)
            .map_err(|e| format!("读不到抽样条目 {}：{e}", entry.anon_id))?;
        let features = fingerprint_html(&html);
        for f in &features {
            *sampled_feature_counts.entry(f.clone()).or_insert(0) += 1;
        }

        let stem = entry
            .rel_path
            .strip_suffix(".html")
            .unwrap_or(&entry.rel_path);
        let ref_path = ref_dir.join(stem).join(format!("{variant}.json"));
        let actual_path = actual_dir.join(stem).join(format!("{variant}.json"));

        let ref_dump = match load_dump(&ref_path, "reference") {
            Ok(d) => d,
            Err(kind) => {
                for f in &features {
                    *failing_feature_counts.entry(f.clone()).or_insert(0) += 1;
                }
                failures.push(RedactedFailure {
                    anon_id: entry.anon_id.clone(),
                    html_bytes: html.len(),
                    features,
                    io_error_kind: Some(kind),
                    mismatch_count: 0,
                    mismatches_by_kind: BTreeMap::new(),
                    first_mismatch: None,
                });
                continue;
            }
        };
        let actual_dump = match load_dump(&actual_path, "actual") {
            Ok(d) => d,
            Err(kind) => {
                for f in &features {
                    *failing_feature_counts.entry(f.clone()).or_insert(0) += 1;
                }
                failures.push(RedactedFailure {
                    anon_id: entry.anon_id.clone(),
                    html_bytes: html.len(),
                    features,
                    io_error_kind: Some(kind),
                    mismatch_count: 0,
                    mismatches_by_kind: BTreeMap::new(),
                    first_mismatch: None,
                });
                continue;
            }
        };

        let mismatches = diff::compare(&ref_dump, &actual_dump, tolerance);
        if mismatches.is_empty() {
            passed += 1;
            continue;
        }

        for f in &features {
            *failing_feature_counts.entry(f.clone()).or_insert(0) += 1;
        }
        let mut per_entry_kinds: BTreeMap<String, usize> = BTreeMap::new();
        for m in &mismatches {
            let k = mismatch_kind_name(m).to_owned();
            *per_entry_kinds.entry(k.clone()).or_insert(0) += 1;
            *total_mismatches_by_kind.entry(k).or_insert(0) += 1;
        }
        let first_mismatch = mismatches.first().map(redact_mismatch);

        failures.push(RedactedFailure {
            anon_id: entry.anon_id.clone(),
            html_bytes: html.len(),
            features,
            io_error_kind: None,
            mismatch_count: mismatches.len(),
            mismatches_by_kind: per_entry_kinds,
            first_mismatch,
        });
    }

    let sampled = entries.len();
    let failed = sampled - passed;
    let pass_rate_pct = if sampled == 0 {
        0.0
    } else {
        ((passed as f64) * 10000.0 / (sampled as f64)).round() / 100.0
    };

    Ok(LocalDictReport {
        dict_name: dict_name.to_owned(),
        format: format.to_owned(),
        variant: variant.to_owned(),
        seed,
        total_discovered,
        sampled,
        passed,
        failed,
        pass_rate_pct,
        sampled_feature_counts,
        failing_feature_counts,
        mismatches_by_kind: total_mismatches_by_kind,
        failures,
    })
}

/// 将脱敏报告格式化为可直接贴进 GitHub issue / PR 的 Markdown 摘要。
pub fn render_markdown(report: &LocalDictReport) -> String {
    let mut md = String::new();
    md.push_str(&format!("### 本地词典兼容回报：{}\n\n", report.dict_name));
    md.push_str(&format!(
        "- 格式：`{}`\n- 组合：`{}`\n- 抽样：`{}` / `{}`（seed `{}`）\n- 通过率：**{}/{}（{:.2}%）**\n",
        report.format,
        report.variant,
        report.sampled,
        report.total_discovered,
        report.seed,
        report.passed,
        report.sampled,
        report.pass_rate_pct
    ));
    if !report.mismatches_by_kind.is_empty() {
        md.push_str("\n#### 失败差异类型分布\n\n| 类型 | 次数 |\n|---|---|\n");
        for (k, v) in &report.mismatches_by_kind {
            md.push_str(&format!("| `{k}` | {v} |\n"));
        }
    }
    if !report.failing_feature_counts.is_empty() {
        md.push_str("\n#### 失败条目涉及的结构特征\n\n| 特征 | 失败条目数 | 抽样总条目数 |\n|---|---|---|\n");
        for (feat, fail_cnt) in &report.failing_feature_counts {
            let total_cnt = report
                .sampled_feature_counts
                .get(feat)
                .copied()
                .unwrap_or(0);
            md.push_str(&format!("| `{feat}` | {fail_cnt} | {total_cnt} |\n"));
        }
    }
    if !report.failures.is_empty() {
        md.push_str("\n#### 失败条目脱敏摘要（不含词头与正文）\n\n| 编号 | 字节 | 差异数 | 首个差异 | 结构特征 |\n|---|---|---|---|---|\n");
        for f in &report.failures {
            let first = if let Some(io) = f.io_error_kind {
                format!("`{io}`")
            } else if let Some(m) = &f.first_mismatch {
                match (&m.path, m.max_rect_delta) {
                    (Some(p), Some(d)) => format!("`{}` @ `{p}` (Δ{d:.3}px)", m.kind),
                    (Some(p), None) => format!("`{}` @ `{p}`", m.kind),
                    _ => format!("`{}`", m.kind),
                }
            } else {
                "-".to_owned()
            };
            md.push_str(&format!(
                "| `{}` | {} | {} | {} | {} |\n",
                f.anon_id,
                f.html_bytes,
                f.mismatch_count,
                first,
                if f.features.is_empty() {
                    "-".to_owned()
                } else {
                    f.features.join(", ")
                }
            ));
        }
    }
    md
}

fn load_dump(path: &Path, role: &str) -> Result<LayoutDump, &'static str> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => {
            return Err(if role == "reference" {
                "missing_reference"
            } else {
                "missing_actual"
            });
        }
    };
    LayoutDump::from_json(&text).map_err(|_| {
        if role == "reference" {
            "invalid_reference_json"
        } else {
            "invalid_actual_json"
        }
    })
}

fn mismatch_kind_name(m: &Mismatch) -> &'static str {
    match m {
        Mismatch::Meta { .. } => "meta",
        Mismatch::Path { .. } => "path",
        Mismatch::Tag { .. } => "tag",
        Mismatch::MissingChild { .. } => "missing_child",
        Mismatch::ExtraChild { .. } => "extra_child",
        Mismatch::BoxRect { .. } => "box_rect",
        Mismatch::TextNodes { .. } => "text_nodes",
        Mismatch::Clusters { .. } => "clusters",
        Mismatch::ClusterOffset { .. } => "cluster_offset",
        Mismatch::ClusterRect { .. } => "cluster_rect",
    }
}

/// 将单处 `Mismatch` 脱敏：剥离 `case_id`、`Cluster.text`、`Clusters` 文本数组，仅留结构元数据与几何差。
fn redact_mismatch(m: &Mismatch) -> RedactedMismatch {
    match m {
        Mismatch::Meta { field, .. } => RedactedMismatch {
            kind: "meta",
            path: None,
            detail: Some(format!("field={field}")),
            max_rect_delta: None,
        },
        // 路径字符串可能含条目里的类名 / id，不输出。
        Mismatch::Path { .. } => RedactedMismatch {
            kind: "path",
            path: None,
            detail: None,
            max_rect_delta: None,
        },
        // 不输出 text（条目正文）。
        Mismatch::ClusterOffset {
            path,
            node_index,
            index,
            reference,
            actual,
            ..
        } => RedactedMismatch {
            kind: "cluster_offset",
            path: Some(path.clone()),
            detail: Some(format!(
                "node={node_index} index={index} ref_offset={reference} actual_offset={actual}"
            )),
            max_rect_delta: None,
        },
        Mismatch::Tag {
            path,
            reference,
            actual,
        } => RedactedMismatch {
            kind: "tag",
            path: Some(path.clone()),
            detail: Some(format!("{reference} != {actual}")),
            max_rect_delta: None,
        },
        Mismatch::MissingChild { path, index } => RedactedMismatch {
            kind: "missing_child",
            path: Some(path.clone()),
            detail: Some(format!("index={index}")),
            max_rect_delta: None,
        },
        Mismatch::ExtraChild { path, index } => RedactedMismatch {
            kind: "extra_child",
            path: Some(path.clone()),
            detail: Some(format!("index={index}")),
            max_rect_delta: None,
        },
        Mismatch::BoxRect {
            path,
            reference,
            actual,
        } => RedactedMismatch {
            kind: "box_rect",
            path: Some(path.clone()),
            detail: None,
            max_rect_delta: Some(rect_delta(reference, actual)),
        },
        Mismatch::TextNodes {
            path,
            reference,
            actual,
        } => RedactedMismatch {
            kind: "text_nodes",
            path: Some(path.clone()),
            detail: Some(format!(
                "ref_count={} actual_count={}",
                reference.len(),
                actual.len()
            )),
            max_rect_delta: None,
        },
        Mismatch::Clusters {
            path,
            node_index,
            reference,
            actual,
        } => RedactedMismatch {
            kind: "clusters",
            path: Some(path.clone()),
            detail: Some(format!(
                "node={node_index} ref_clusters={} actual_clusters={}",
                reference.len(),
                actual.len()
            )),
            max_rect_delta: None,
        },
        Mismatch::ClusterRect {
            path,
            node_index,
            offset,
            reference,
            actual,
            ..
        } => {
            let max_d = if reference.len() == actual.len() && !reference.is_empty() {
                reference
                    .iter()
                    .zip(actual)
                    .map(|(r, a)| rect_delta(r, a))
                    .fold(0.0_f64, f64::max)
            } else {
                0.0
            };
            RedactedMismatch {
                kind: "cluster_rect",
                path: Some(path.clone()),
                detail: Some(format!(
                    "node={node_index} offset={offset} ref_rects={} actual_rects={}",
                    reference.len(),
                    actual.len()
                )),
                max_rect_delta: if reference.len() == actual.len() && !reference.is_empty() {
                    Some(max_d)
                } else {
                    None
                },
            }
        }
    }
}

fn rect_delta(a: &Rect, b: &Rect) -> f64 {
    (a.x - b.x)
        .abs()
        .max((a.y - b.y).abs())
        .max((a.width - b.width).abs())
        .max((a.height - b.height).abs())
}

fn has_css_custom_prop_decl(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut i: usize = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == b'-' && bytes[i + 1] == b'-' && bytes[i + 2].is_ascii_alphabetic() {
            let mut j = i + 3;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b'_')
            {
                j += 1;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

fn splitmix64_next(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn collect_html_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("读不到目录 {}：{e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("遍历目录 {} 失败：{e}", dir.display()))?;
        paths.push(entry.path());
    }
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_html_files(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "html") {
            out.push(path);
        }
    }
    Ok(())
}

fn path_to_posix(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<String>>()
        .join("/")
}
