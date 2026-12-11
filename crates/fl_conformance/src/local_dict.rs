//! 本地真实词典抽样对照与脱敏汇总（Issue #21）。
//!
//! 真实词典（MDX/MDD、Yomitan、DSL、StarDict）受版权保护，不进入公共语料库。
//! 本模块对本机导出的词典条目 HTML 做确定性抽样，对抽中的每个条目**自己**调用参考端
//! （`conformance/reference/extract.mjs`，`--case-root` 指向条目目录，条目原地渲染、
//! 不需要也不应该复制进 `conformance/corpus/`）与被测端并比对（见 [`crate::pair_run`]）。
//!
//! 对外报告（JSON 与 Markdown）只含：通过数、差异类型计数、结构特征计数、失败条目的匿名编号、
//! 大小分桶与首个差异的结构摘要。**报告里不出现任何来自条目内容的字符串**：脱敏按白名单
//! 进行（差异类型名、纯数字 DOM 路径、数值字段、数组长度、几何偏差），新增字段默认被丢弃，
//! 所以 `diff::Mismatch` 以后加变体或加字段也不会泄漏。抽中了哪些条目只写进本机清单
//! （`*.local.json`，已在 .gitignore 忽略），供本机复现，不进报告。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use fl_tree::Rect;
use serde::Serialize;
use serde_json::Value;

use crate::diff::Mismatch;
use crate::pair_run::{PairOutcome, PairRunner, ToolError};

/// 单个被抽样条目的本机输入定位（不序列化到对外报告中）。
#[derive(Debug, Clone, Serialize)]
pub struct SampledEntry {
    /// 脱敏匿名编号，如 `entry-0001`。
    pub anon_id: String,
    /// 相对条目根目录的 POSIX 路径（只写进本机清单，严禁写入对外报告）。
    pub rel_path: String,
    #[serde(skip)]
    pub html_path: PathBuf,
}

/// 单条失败的类别（不含任何条目内容）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// L1 有不一致。
    Mismatch,
    /// 被测端报告无法排版（退出码 1）。
    EngineFailed,
    /// 按 BOM / `<meta charset>` 都解不出合法文本（编码声明错误或文件损坏）。
    Undecodable,
}

/// 单个失败条目的脱敏结构摘要（不含任何正文、词头、标签名、属性值或本机路径）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RedactedFailure {
    pub anon_id: String,
    /// 大小分桶（不给精确字节数，避免按长度反查词条）。
    pub size_bucket: &'static str,
    /// 检测到的 HTML/CSS 结构特征（如 `custom-properties`、`pseudo-elements`、`scripts`）。
    pub features: Vec<String>,
    pub kind: FailureKind,
    pub mismatch_count: usize,
    pub mismatches_by_kind: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_mismatch: Option<RedactedMismatch>,
}

/// 单处 L1 差异的脱敏视图：只保留白名单里的结构信息。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RedactedMismatch {
    /// 差异类型（`diff::Mismatch` 的变体名，snake_case）；不合规时为 `unknown`。
    pub kind: String,
    /// 元素路径，只在它是纯数字下标路径（如 `1/0/3`）时保留。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `meta` 差异的字段名，只在已知字段集内保留（不含两端的值）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_index: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// 两端是数组时的长度（文本数组只给长度，不给内容）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_len: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_len: Option<usize>,
    /// 两端是矩形（或等长矩形数组）时的最大分量偏差（CSS px）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_rect_delta: Option<f64>,
}

/// 可安全公开回报的本地词典兼容汇总报告。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LocalDictReport {
    pub dict_name: String,
    pub format: String,
    /// 参考端转储里的矩阵组合 id（全部条目都给不出参考答案时为 `-`）。
    pub variant: String,
    pub seed: u64,
    pub total_discovered: usize,
    pub sampled: usize,
    /// 参考端给出了可信答案、参与判定的条数（= passed + failed）。
    pub judged: usize,
    pub passed: usize,
    pub failed: usize,
    /// 参考端给不出可信答案（字体回退到锁定字体之外等），不计入通过率。
    pub reference_unavailable: usize,
    pub pass_rate_pct: f64,
    /// 所有抽样条目的特征出现次数统计。
    pub sampled_feature_counts: BTreeMap<String, usize>,
    /// 仅失败条目的特征出现次数统计，便于定位高发机制缺口。
    pub failing_feature_counts: BTreeMap<String, usize>,
    /// 全部失败条目按差异类型汇总的计数。
    pub mismatches_by_kind: BTreeMap<String, usize>,
    pub failures: Vec<RedactedFailure>,
}

/// 报告里的元信息（使用者自己填写的词典名与格式）。
#[derive(Debug, Clone, PartialEq)]
pub struct ReportInfo {
    pub dict_name: String,
    pub format: String,
    pub seed: u64,
}

/// 条目目录不能放在 `conformance/corpus/` 下：受版权条目不进仓库，工具也不需要它们在那里。
pub fn check_entries_dir_outside_corpus(entries_dir: &Path) -> Result<(), String> {
    let abs = std::path::absolute(entries_dir).map_err(|e| format!("无法解析条目目录：{e}"))?;
    let names: Vec<String> = abs
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    if names
        .windows(2)
        .any(|w| w[0] == "conformance" && w[1] == "corpus")
    {
        return Err(
            "条目目录位于 conformance/corpus/ 之下：受版权保护的词典条目不得放进语料库。\
             请放在仓库外，或放在已被 .gitignore 忽略的 conformance/local-dict/ 下。"
                .to_owned(),
        );
    }
    Ok(())
}

/// 递归发现目录下全部 `.html` / `.htm` 条目，按确定性种子抽样最多 `sample_size` 条。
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
        return Err("条目目录下没有找到任何 .html 文件".to_owned());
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
            .map_err(|_| "无法计算条目的相对路径".to_owned())?;
        out.push(SampledEntry {
            anon_id: format!("entry-{:04}", seq + 1),
            rel_path: path_to_posix(rel),
            html_path,
        });
    }
    Ok((total, out))
}

/// 按 BOM 与 `<meta charset>` 解码条目（HTML 编码嗅探的子集）；没有声明时按 UTF-8。
/// 解不出合法文本返回 `None`，调用方把该条记为单条失败，继续跑其余条目。
pub fn decode_entry(bytes: &[u8]) -> Option<String> {
    if let Some((encoding, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling_and_without_replacement(&bytes[bom_len..])
            .map(|s| s.into_owned());
    }
    let encoding = sniff_meta_charset(bytes).unwrap_or(encoding_rs::UTF_8);
    // UTF-16 只能靠 BOM 识别；meta 里声明 utf-16 按 HTML 规范视为 UTF-8。
    let encoding = if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE {
        encoding_rs::UTF_8
    } else {
        encoding
    };
    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(|s| s.into_owned())
}

/// 在前 1024 字节里找 `charset=<标签>`（覆盖 `<meta charset>` 与 `http-equiv` 两种写法）。
fn sniff_meta_charset(bytes: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let head = &bytes[..bytes.len().min(1024)];
    let lower: Vec<u8> = head.iter().map(u8::to_ascii_lowercase).collect();
    let needle = b"charset=";
    let pos = lower.windows(needle.len()).position(|w| w == needle)?;
    let rest = &lower[pos + needle.len()..];
    let rest = rest
        .strip_prefix(b"\"")
        .or_else(|| rest.strip_prefix(b"'"))
        .unwrap_or(rest);
    let end = rest
        .iter()
        .position(|b| {
            matches!(
                b,
                b'"' | b'\'' | b';' | b'>' | b' ' | b'/' | b'\t' | b'\n' | b'\r'
            )
        })
        .unwrap_or(rest.len());
    encoding_rs::Encoding::for_label(&rest[..end])
}

/// 文件大小分桶。
pub fn size_bucket(bytes: usize) -> &'static str {
    match bytes {
        0..=1023 => "<1KiB",
        1024..=4095 => "1-4KiB",
        4096..=16383 => "4-16KiB",
        16384..=65535 => "16-64KiB",
        _ => ">=64KiB",
    }
}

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

/// 对抽中的条目逐条跑参考端与被测端并比对，产出脱敏报告。
///
/// 单条的问题（解码失败、参考端给不出答案、被测端报告无法排版、L1 不一致）记进报告后继续；
/// 只有工具错误（命令崩溃、契约被违反）才中止，返回的 [`ToolError::summary`] 不含条目路径。
pub fn evaluate_sample(
    info: &ReportInfo,
    total_discovered: usize,
    entries: &[SampledEntry],
    entries_dir: &Path,
    runner: &PairRunner,
) -> Result<LocalDictReport, ToolError> {
    let mut passed: usize = 0;
    let mut reference_unavailable: usize = 0;
    let mut variant: Option<String> = None;
    let mut sampled_feature_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut failing_feature_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_mismatches_by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures: Vec<RedactedFailure> = Vec::new();

    for entry in entries {
        let bytes = fs::read(&entry.html_path).map_err(|e| ToolError {
            summary: format!("读不到抽样条目 {}（{:?}）", entry.anon_id, e.kind()),
            detail: String::new(),
        })?;
        let size = size_bucket(bytes.len());
        let mut fail = |kind: FailureKind,
                        features: Vec<String>,
                        mismatches: &[Mismatch],
                        failures: &mut Vec<RedactedFailure>| {
            for f in &features {
                *failing_feature_counts.entry(f.clone()).or_insert(0) += 1;
            }
            let redacted: Vec<RedactedMismatch> = mismatches.iter().map(redact_mismatch).collect();
            let mut per_entry: BTreeMap<String, usize> = BTreeMap::new();
            for r in &redacted {
                *per_entry.entry(r.kind.clone()).or_insert(0) += 1;
                *total_mismatches_by_kind.entry(r.kind.clone()).or_insert(0) += 1;
            }
            failures.push(RedactedFailure {
                anon_id: entry.anon_id.clone(),
                size_bucket: size,
                features,
                kind,
                mismatch_count: redacted.len(),
                mismatches_by_kind: per_entry,
                first_mismatch: redacted.into_iter().next(),
            });
        };

        let Some(html) = decode_entry(&bytes) else {
            fail(FailureKind::Undecodable, Vec::new(), &[], &mut failures);
            continue;
        };
        let features = fingerprint_html(&html);
        for f in &features {
            *sampled_feature_counts.entry(f.clone()).or_insert(0) += 1;
        }

        let reference = match runner.run_reference(&entry.html_path, entries_dir)? {
            crate::pair_run::SideResult::Dump(d) => d,
            crate::pair_run::SideResult::Unavailable => {
                reference_unavailable += 1;
                continue;
            }
        };
        if variant.is_none() {
            variant = Some(reference.meta.variant.clone());
        }
        let outcome = match runner.run_engine(
            &entry.html_path,
            entries_dir,
            &reference.meta.case_id,
            &reference.meta.variant,
        )? {
            crate::pair_run::SideResult::Dump(actual) => {
                PairOutcome::Compared(crate::diff::compare(&reference, &actual, runner.tolerance))
            }
            crate::pair_run::SideResult::Unavailable => PairOutcome::EngineFailed,
        };
        match outcome {
            PairOutcome::Compared(m) if m.is_empty() => passed += 1,
            PairOutcome::Compared(m) => fail(FailureKind::Mismatch, features, &m, &mut failures),
            PairOutcome::EngineFailed => {
                fail(FailureKind::EngineFailed, features, &[], &mut failures)
            }
            PairOutcome::ReferenceUnavailable => reference_unavailable += 1,
        }
    }

    let sampled = entries.len();
    let judged = sampled - reference_unavailable;
    let failed = judged - passed;
    let pass_rate_pct = if judged == 0 {
        0.0
    } else {
        ((passed as f64) * 10000.0 / (judged as f64)).round() / 100.0
    };

    Ok(LocalDictReport {
        dict_name: info.dict_name.clone(),
        format: info.format.clone(),
        variant: variant
            .filter(|v| is_safe_token(v))
            .unwrap_or_else(|| "-".to_owned()),
        seed: info.seed,
        total_discovered,
        sampled,
        judged,
        passed,
        failed,
        reference_unavailable,
        pass_rate_pct,
        sampled_feature_counts,
        failing_feature_counts,
        mismatches_by_kind: total_mismatches_by_kind,
        failures,
    })
}

/// 本机清单：匿名编号 → 条目相对路径。只供本机复现，**不要公开**（文件名通常就是词头）。
pub fn sample_manifest_json(entries: &[SampledEntry]) -> String {
    serde_json::to_string_pretty(entries).expect("SampledEntry 序列化不会失败")
}

/// 将脱敏报告格式化为可直接贴进 GitHub issue / PR 的 Markdown 摘要。
pub fn render_markdown(report: &LocalDictReport) -> String {
    let mut md = String::new();
    md.push_str(&format!("### 本地词典兼容回报：{}\n\n", report.dict_name));
    md.push_str(&format!(
        "- 格式：`{}`\n- 组合：`{}`\n- 抽样：`{}` / `{}`（seed `{}`）\n- 参考端不可用（不计入）：`{}`\n- 通过率：**{}/{}（{:.2}%）**\n",
        report.format,
        report.variant,
        report.sampled,
        report.total_discovered,
        report.seed,
        report.reference_unavailable,
        report.passed,
        report.judged,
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
        md.push_str("\n#### 失败条目脱敏摘要（不含词头与正文）\n\n| 编号 | 大小 | 类别 | 差异数 | 首个差异 | 结构特征 |\n|---|---|---|---|---|---|\n");
        for f in &report.failures {
            let first = match &f.first_mismatch {
                Some(m) => match (&m.path, m.max_rect_delta) {
                    (Some(p), Some(d)) => format!("`{}` @ `{p}` (Δ{d:.3}px)", m.kind),
                    (Some(p), None) => format!("`{}` @ `{p}`", m.kind),
                    _ => format!("`{}`", m.kind),
                },
                None => "-".to_owned(),
            };
            let kind = serde_json::to_value(f.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            md.push_str(&format!(
                "| `{}` | {} | `{kind}` | {} | {} | {} |\n",
                f.anon_id,
                f.size_bucket,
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

/// 脱敏一处差异。经由序列化后的 JSON 按白名单取字段，不对 `Mismatch` 做穷举匹配：
/// 以后新增变体或字段（例如带 `text` 的变体）默认被丢弃，既不会编译失败也不会泄漏。
pub fn redact_mismatch(m: &Mismatch) -> RedactedMismatch {
    serde_json::to_value(m).map_or_else(
        |_| RedactedMismatch {
            kind: "unknown".to_owned(),
            ..RedactedMismatch::default()
        },
        |v| redact_mismatch_value(&v),
    )
}

/// [`redact_mismatch`] 的 JSON 版本（`diff` 输出的任意一条差异）。
pub fn redact_mismatch_value(v: &Value) -> RedactedMismatch {
    const META_FIELDS: [&str; 4] = ["case_id", "variant", "viewport", "device_pixel_ratio"];
    let kind = v
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
        .unwrap_or("unknown")
        .to_owned();
    let uint = |key: &str| v.get(key).and_then(Value::as_u64);
    let path = v
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| p.chars().all(|c| c.is_ascii_digit() || c == '/'))
        .map(str::to_owned);
    let field = v
        .get("field")
        .and_then(Value::as_str)
        .and_then(|f| META_FIELDS.iter().copied().find(|k| *k == f));
    let (reference, actual) = (v.get("reference"), v.get("actual"));
    let len = |x: Option<&Value>| x.and_then(Value::as_array).map(Vec::len);
    RedactedMismatch {
        kind,
        path,
        field,
        index: uint("index"),
        node_index: uint("node_index"),
        offset: uint("offset"),
        reference_len: len(reference),
        actual_len: len(actual),
        max_rect_delta: rect_values_delta(reference, actual),
    }
}

fn rect_values_delta(reference: Option<&Value>, actual: Option<&Value>) -> Option<f64> {
    let as_rect = |v: &Value| serde_json::from_value::<Rect>(v.clone()).ok();
    match (reference?, actual?) {
        (Value::Array(r), Value::Array(a)) if r.len() == a.len() && !r.is_empty() => {
            let mut max = 0.0_f64;
            for (x, y) in r.iter().zip(a) {
                max = max.max(rect_delta(&as_rect(x)?, &as_rect(y)?));
            }
            Some(max)
        }
        (r @ Value::Object(_), a @ Value::Object(_)) => {
            Some(rect_delta(&as_rect(r)?, &as_rect(a)?))
        }
        _ => None,
    }
}

/// 矩阵组合 id 之类的标识只允许 `[A-Za-z0-9._-]`。
fn is_safe_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn collect_html_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    // 错误信息不带路径：子目录名同样可能是词头。
    let entries =
        fs::read_dir(dir).map_err(|e| format!("读不到条目目录或其子目录（{:?}）", e.kind()))?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("遍历条目目录失败（{:?}）", e.kind()))?;
        paths.push(entry.path());
    }
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_html_files(&path, out)?;
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
        {
            out.push(path);
        }
    }
    Ok(())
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
fn path_to_posix(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<String>>()
        .join("/")
}
