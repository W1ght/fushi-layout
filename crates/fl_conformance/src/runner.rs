//! 批量对照运行器与 `ratchet` 结果汇总。
//!
//! 工作流：
//! 1. 扫描语料目录（`conformance/corpus/`）下的 `.html` 用例，解析 `<meta name="fl-features" content="...">`；
//!    `wpt/` 是 L3 规范自测语料（测试页 vs 参考页，由 `corpus/wpt/verify_reftests.mjs` 校验），
//!    不进 L1 ratchet，整目录扫描时跳过；
//! 2. 根据用例所在目录（`smoke/<文字>/`、`features/<文字>/`、`fuzz/<文字>/`、`dict/<格式>/`）与声明的特性映射到
//!    `ratchet.json` 格子键；文字用例只能落到本文字的格子，词典用例可落到本格式或已登记文字的格子，
//!    映射不到任何格子的用例判失败；
//! 3. 对每个 `用例 × variant` 调用 [`crate::diff::compare`] 比对参考端与被测端的 L1 JSON；
//!    自动发现 variant 时参考端一个转储都没有的用例判失败（参考端提取失败不能被静默跳过）；
//! 4. 汇总每个格子的 `pass / total`，输出 [`Ratchet`] 结果与失败清单。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use fl_tree::LayoutDump;
use serde::Serialize;

use crate::diff::{self, Mismatch};
use crate::ratchet::{Cell, Ratchet};

/// 语料目录中的一个测试用例及其映射到的守卫格子。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CorpusCase {
    /// 相对语料根目录的 POSIX 路径，如 `smoke/japanese/vertical.html`。
    pub case_id: String,
    /// `<meta name="fl-features" content="...">` 声明的特性名列表。
    pub features: Vec<String>,
    /// 映射后的 `ratchet.json` 格子键列表，如 `japanese/vertical`。
    pub cells: Vec<String>,
    /// 格子映射失败的原因（见 [`case_cells`]）；有值时用例不参与比对、直接计为失败。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mapping_error: Option<String>,
}

/// 用例级失败：格子映射失败、或参考端没有任何转储，无法产生任何 `(用例, variant)` 比对。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaseError {
    pub case_id: String,
    pub error: String,
}

/// 单个 `(用例, variant)` 的比对结果。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunOutcome {
    pub case_id: String,
    pub variant: String,
    pub passed: bool,
    pub quality: Option<diff::Quality>,
    pub mismatch_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_mismatch: Option<Mismatch>,
}

/// 整批对照的汇总报告，含可直接传给 `ratchet check / bump` 的 [`Ratchet`]。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BatchReport {
    pub total_runs: usize,
    pub passed_runs: usize,
    pub q1_geometry_runs: usize,
    pub q2_passed_runs: usize,
    pub failed_runs: usize,
    pub ratchet: Ratchet,
    pub failures: Vec<RunOutcome>,
    /// 用例级失败；非空时整批判失败。
    pub case_errors: Vec<CaseError>,
}

impl BatchReport {
    /// 整批是否通过：至少跑了一次比对、没有比对失败、也没有用例级失败。
    pub fn is_success(&self) -> bool {
        self.total_runs > 0 && self.failed_runs == 0 && self.case_errors.is_empty()
    }
}

/// 从 HTML 源码中提取 `<meta name="fl-features" content="...">` 声明的特性名。
///
/// 自动跳过 HTML 注释及 `<script>` / `<style>` 内部文本；支持属性乱序、单双引号或无引号写法，
/// 支持多个同名 `<meta>` 合并并保持去重后的声明顺序。
pub fn parse_declared_features(html: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let bytes = html.as_bytes();
    let mut i: usize = 0;

    while i < bytes.len() {
        let Some(rel_lt) = html[i..].find('<') else {
            break;
        };
        i += rel_lt;

        if html[i..].starts_with("<!--") {
            match html[i + 4..].find("-->") {
                Some(end) => i += 4 + end + 3,
                None => break,
            }
            continue;
        }

        let Some((tag_name, tag_body, next_i)) = scan_tag(html, i) else {
            break;
        };
        i = next_i;

        if tag_name.eq_ignore_ascii_case("script") || tag_name.eq_ignore_ascii_case("style") {
            let close_pat = format!("</{}", tag_name.to_ascii_lowercase());
            if let Some(end) = find_ascii_case_insensitive(&html[i..], &close_pat) {
                i += end;
                if let Some(gt) = html[i..].find('>') {
                    i += gt + 1;
                }
            }
            continue;
        }

        if !tag_name.eq_ignore_ascii_case("meta") {
            continue;
        }
        let attrs = parse_tag_attributes(tag_body);
        let is_fl_features = attrs.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("name") && v.trim().eq_ignore_ascii_case("fl-features")
        });
        if !is_fl_features {
            continue;
        }
        for (k, v) in &attrs {
            if !k.eq_ignore_ascii_case("content") {
                continue;
            }
            for item in v.split(',') {
                let feature = item.trim();
                if !feature.is_empty() && seen.insert(feature.to_owned()) {
                    out.push(feature.to_owned());
                }
            }
        }
    }

    out
}

/// 根据用例路径与声明特性计算其归属的 `ratchet.json` 格子键。
///
/// - `smoke/<文字>/...`、`features/<文字>/...`、`fuzz/<文字>/...`（fuzz 缩减归档）→ `<文字>/<特性>`
/// - `dict/<格式>/...` → `dict-<格式>/<特性>`
/// - 特性也可写成完整格子键 `<前缀>/<特性>`：
///   - 文字用例只能用本文字前缀，不能给其他文字 / 词典格式的格子计数；
///   - 词典用例可用本格式前缀 `dict-<格式>`，也可用 `scripts`（`scripts.toml` 登记的文字 id）
///     中的文字前缀——词典条目本身是多语言内容，给文字格子计数是正当的；不能给其他词典格式计数。
///
/// 以下情况返回错误（用例判失败）：用例不在上述目录下、特性指向不允许的前缀、
/// 映射结果为空（缺 `fl-features` 声明）。
pub fn case_cells(
    case_id: &str,
    features: &[String],
    scripts: &BTreeSet<String>,
) -> Result<Vec<String>, String> {
    let parts: Vec<&str> = case_id.split('/').collect();
    let (prefix, is_dict): (String, bool) = match parts.as_slice() {
        ["smoke" | "features" | "fuzz", script, _, ..] if !script.is_empty() => ((*script).to_owned(), false),
        ["dict", format, _, ..] if !format.is_empty() => (format!("dict-{format}"), true),
        _ => {
            return Err(format!(
                "用例 {case_id} 不在 smoke/<文字>/、features/<文字>/、fuzz/<文字>/ 或 dict/<格式>/ 下，无法映射到 ratchet 格子"
            ))
        }
    };

    let mut out: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for feature in features {
        let key = match feature.split_once('/') {
            Some((p, f))
                if !f.is_empty()
                    && !f.contains('/')
                    && (p == prefix || (is_dict && scripts.contains(p))) =>
            {
                feature.clone()
            }
            Some(_) => {
                return Err(format!(
                    "用例 {case_id} 的 fl-features 项 {feature} 不属于本用例的格子前缀 {prefix}/"
                ))
            }
            None => format!("{prefix}/{feature}"),
        };
        if seen.insert(key.clone()) {
            out.push(key);
        }
    }
    if out.is_empty() {
        return Err(format!(
            "用例 {case_id} 没有映射到任何 ratchet 格子（缺 <meta name=\"fl-features\"> 声明）"
        ));
    }
    Ok(out)
}

/// 读取语料目录上一级 `scripts.toml` 登记的文字 id（词典用例可给这些文字的格子计数）。
fn registered_scripts(corpus_dir: &Path) -> Result<BTreeSet<String>, String> {
    let path = corpus_dir
        .parent()
        .map(|d| d.join("scripts.toml"))
        .ok_or_else(|| format!("语料目录 {} 没有上级目录", corpus_dir.display()))?;
    // 文件不存在时视为没有登记任何文字：只会让映射更严（词典用例不能给文字格子计数），不会放宽。
    if !path.exists() {
        return Ok(BTreeSet::new());
    }
    let src = fs::read_to_string(&path).map_err(|e| format!("读不到 {}：{e}", path.display()))?;
    let file: crate::coverage::ScriptsFile =
        toml::from_str(&src).map_err(|e| format!("{} 无法解析：{e}", path.display()))?;
    Ok(file.scripts.into_keys().collect())
}

/// 只走 L3 校验、不映射 ratchet 格子的语料子目录（整目录扫描时跳过）。
const L3_ONLY_DIRS: [&str; 1] = ["wpt"];

/// 递归扫描语料目录，返回按 `case_id` 排序的全部 `.html` 用例（跳过 [`L3_ONLY_DIRS`]）。
pub fn discover_cases(corpus_dir: &Path) -> Result<Vec<CorpusCase>, String> {
    discover_cases_in(corpus_dir, &[])
}

/// 同 [`discover_cases`]，但只收 `scopes`（语料根目录下的子目录或 `.html` 文件）里的用例；
/// `case_id` 仍相对 `corpus_dir` 计算。`scopes` 为空表示整个语料目录。
/// 用于让比对范围与参考端提取范围一致。
pub fn discover_cases_in(corpus_dir: &Path, scopes: &[PathBuf]) -> Result<Vec<CorpusCase>, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    if scopes.is_empty() {
        collect_html_files(corpus_dir, &mut files)?;
        let l3_only: Vec<PathBuf> = L3_ONLY_DIRS.iter().map(|d| corpus_dir.join(d)).collect();
        files.retain(|f| !l3_only.iter().any(|d| f.starts_with(d)));
    } else {
        let root = fs::canonicalize(corpus_dir)
            .map_err(|e| format!("读不到语料目录 {}：{e}", corpus_dir.display()))?;
        for scope in scopes {
            let abs = fs::canonicalize(scope)
                .map_err(|e| format!("找不到比对范围 {}：{e}", scope.display()))?;
            let rel = abs.strip_prefix(&root).map_err(|_| {
                format!(
                    "比对范围 {} 不在语料目录 {} 下",
                    scope.display(),
                    corpus_dir.display()
                )
            })?;
            let inside = corpus_dir.join(rel);
            if inside.is_dir() {
                collect_html_files(&inside, &mut files)?;
            } else if inside.extension().is_some_and(|ext| ext == "html") {
                files.push(inside);
            } else {
                return Err(format!(
                    "比对范围 {} 不是目录或 .html 用例",
                    scope.display()
                ));
            }
        }
    }
    files.sort();
    files.dedup();
    let scripts = registered_scripts(corpus_dir)?;

    let mut cases: Vec<CorpusCase> = Vec::with_capacity(files.len());
    for file in files {
        let rel = file
            .strip_prefix(corpus_dir)
            .map_err(|e| format!("无法计算相对路径 {}：{e}", file.display()))?;
        let case_id = path_to_posix(rel);
        let html =
            fs::read_to_string(&file).map_err(|e| format!("读不到用例 {}：{e}", file.display()))?;
        let features = parse_declared_features(&html);
        let (cells, mapping_error) = match case_cells(&case_id, &features, &scripts) {
            Ok(cells) => (cells, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        cases.push(CorpusCase {
            case_id,
            features,
            cells,
            mapping_error,
        });
    }
    Ok(cases)
}

/// 批量比对 `cases × variants`（若 `explicit_variants` 为空，则自动按参考目录已有 `.json` 发现）。
pub fn run_batch(
    cases: &[CorpusCase],
    explicit_variants: &[String],
    ref_dir: &Path,
    actual_dir: &Path,
    tolerance: f64,
    baseline: Option<&Ratchet>,
) -> Result<BatchReport, String> {
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err(format!("容差必须是有限非负数：{tolerance}"));
    }

    let mut cells: BTreeMap<String, Cell> = BTreeMap::new();
    if let Some(base) = baseline {
        for key in base.cells.keys() {
            cells.insert(key.clone(), Cell { pass: 0, total: 0 });
        }
    }

    let mut total_runs: usize = 0;
    let mut q1_geometry_runs = 0;
    let mut q2_passed_runs = 0;
    let mut passed_runs: usize = 0;
    let mut failures: Vec<RunOutcome> = Vec::new();
    let mut case_errors: Vec<CaseError> = Vec::new();

    for case in cases {
        if let Some(e) = &case.mapping_error {
            case_errors.push(CaseError {
                case_id: case.case_id.clone(),
                error: e.clone(),
            });
            continue;
        }
        let case_stem = case.case_id.strip_suffix(".html").unwrap_or(&case.case_id);
        let variants: Vec<String> = if explicit_variants.is_empty() {
            discover_case_variants(ref_dir, case_stem)?
        } else {
            explicit_variants.to_vec()
        };
        if variants.is_empty() {
            case_errors.push(CaseError {
                case_id: case.case_id.clone(),
                error: format!(
                    "参考目录 {} 下没有任何参考转储（参考端提取失败？），无法比对",
                    ref_dir.join(case_stem).display()
                ),
            });
            continue;
        }

        for variant in variants {
            total_runs += 1;
            let ref_path = ref_dir.join(case_stem).join(format!("{variant}.json"));
            let actual_path = actual_dir.join(case_stem).join(format!("{variant}.json"));
            let outcome =
                compare_single(&case.case_id, &variant, &ref_path, &actual_path, tolerance);
            if let Some(quality) = outcome.quality {
                q1_geometry_runs += usize::from(quality.q1_geometry);
                q2_passed_runs += usize::from(quality.q2);
            }
            let passed = outcome.passed;
            if passed {
                passed_runs += 1;
            } else {
                failures.push(outcome);
            }
            for cell_key in &case.cells {
                let entry = cells
                    .entry(cell_key.clone())
                    .or_insert(Cell { pass: 0, total: 0 });
                entry.total += 1;
                if passed {
                    entry.pass += 1;
                }
            }
        }
    }

    Ok(BatchReport {
        total_runs,
        passed_runs,
        q1_geometry_runs,
        q2_passed_runs,
        failed_runs: total_runs - passed_runs,
        ratchet: Ratchet { cells },
        failures,
        case_errors,
    })
}

fn compare_single(
    case_id: &str,
    variant: &str,
    ref_path: &Path,
    actual_path: &Path,
    tolerance: f64,
) -> RunOutcome {
    let ref_dump = match read_dump(ref_path, "参考转储") {
        Ok(d) => d,
        Err(msg) => {
            return RunOutcome {
                case_id: case_id.to_owned(),
                variant: variant.to_owned(),
                passed: false,
                quality: None,
                mismatch_count: 0,
                error: Some(msg),
                first_mismatch: None,
            };
        }
    };
    let actual_dump = match read_dump(actual_path, "被测转储") {
        Ok(d) => d,
        Err(msg) => {
            return RunOutcome {
                case_id: case_id.to_owned(),
                variant: variant.to_owned(),
                passed: false,
                quality: None,
                mismatch_count: 0,
                error: Some(msg),
                first_mismatch: None,
            };
        }
    };
    let mismatches = diff::compare(&ref_dump, &actual_dump, tolerance);
    let quality = Some(diff::quality(
        &ref_dump,
        &actual_dump,
        tolerance,
        &mismatches,
    ));
    let passed = mismatches.is_empty();
    let mismatch_count = mismatches.len();
    let first_mismatch = mismatches.into_iter().next();
    RunOutcome {
        case_id: case_id.to_owned(),
        variant: variant.to_owned(),
        passed,
        quality,
        mismatch_count,
        error: None,
        first_mismatch,
    }
}

fn read_dump(path: &Path, label: &str) -> Result<LayoutDump, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("读不到{label} {}：{e}", path.display()))?;
    LayoutDump::from_json(&text).map_err(|e| format!("{label} {} 无效：{e}", path.display()))
}

fn discover_case_variants(ref_dir: &Path, case_stem: &str) -> Result<Vec<String>, String> {
    let dir = ref_dir.join(case_stem);
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return Ok(Vec::new()),
    };
    let mut variants: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取目录 {} 失败：{e}", dir.display()))?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                variants.push(stem.to_owned());
            }
        }
    }
    variants.sort();
    Ok(variants)
}

fn collect_html_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("读不到语料目录 {}：{e}", dir.display()))?;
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

/// 扫描起始于 `start`（`<` 处）的标签，返回 `(标签名, 属性区切片, 标签结束后索引)`。
fn scan_tag(html: &str, start: usize) -> Option<(&str, &str, usize)> {
    let bytes = html.as_bytes();
    let mut i = start + 1;
    if i >= bytes.len() {
        return None;
    }
    // 跳过 `<!DOCTYPE ...>` 或闭合标签 `</...>` 的扫描（仍前进到 `>`）。
    let name_start = i;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/'
    {
        i += 1;
    }
    let tag_name = &html[name_start..i];
    let body_start = i;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => {
                let body = html[body_start..i].trim_end_matches('/').trim();
                return Some((tag_name, body, i + 1));
            }
            None => {}
        }
        i += 1;
    }
    None
}

fn parse_tag_attributes(body: &str) -> Vec<(&str, &str)> {
    let mut attrs: Vec<(&str, &str)> = Vec::new();
    let bytes = body.as_bytes();
    let mut i: usize = 0;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let key = &body[key_start..i];
        if key.is_empty() {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            attrs.push((key, ""));
            continue;
        }
        i += 1; // 跳过 '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            attrs.push((key, ""));
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let slice = &body[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            slice
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &body[val_start..i]
        };
        attrs.push((key, val));
    }

    attrs
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    for i in 0..=(h.len() - n.len()) {
        if h[i..i + n.len()]
            .iter()
            .zip(n)
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            return Some(i);
        }
    }
    None
}
