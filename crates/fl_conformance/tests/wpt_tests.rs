//! WPT reftest 子集守卫测试。
//!
//! 确保 `conformance/corpus/wpt/` 下的清单、许可、引用、锁定字体、Ahem 标记及特性映射
//! 与仓库规范保持严格一致，且不包含孤立 HTML 文件或系统通用字体回退。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use fl_conformance::coverage::ScriptsFile;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WptManifest {
    upstream: UpstreamInfo,
    /// WPT 专用标签词表：标签 → 说明。不计入 T0 格子。
    topics: BTreeMap<String, String>,
    cases: Vec<WptCase>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpstreamInfo {
    repo: String,
    commit: String,
    date: String,
    license: String,
    suites: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WptCase {
    id: String,
    suite: String,
    test: String,
    reference: String,
    match_type: String,
    upstream_test: String,
    upstream_test_sha256: String,
    upstream_reference: String,
    upstream_reference_sha256: String,
    ahem: bool,
    /// scripts.toml 已登记的「文字/特性」键，计入 T0 格子。
    features: Vec<String>,
    /// WPT 专用标签，取自 `[topics]`，不计入 T0 格子。
    #[serde(default)]
    wpt_topics: Vec<String>,
    adaptation: String,
    /// 参考端（CI 的 Linux Chromium）本身渲染不出测试页 == 参考页的 variant；
    /// verify_reftests.mjs 断言它们仍失败。见 docs/conformance.md「参考端已知失败」。
    #[serde(default)]
    reference_known_failure: Vec<String>,
    /// 已知失败的机制与 wpt.fyi 结果，登记了 variant 就必须写。
    #[serde(default)]
    reference_known_failure_reason: String,
}

#[derive(Debug, Deserialize)]
struct FontsManifest {
    files: Vec<FontManifestEntry>,
}

#[derive(Debug, Deserialize)]
struct FontManifestEntry {
    family: String,
    file: String,
    sha256: String,
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 解析逗号分隔的 meta 列表；meta 缺省视为空列表。
fn meta_list(html: &str, meta_name: &str) -> Vec<String> {
    extract_meta_content(html, meta_name)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// 校验 `[topics]` 词表：格式 `<套件>/<机制>`、不与 T0 格子重名、说明非空、全部被用到。
fn check_topic_vocabulary(
    manifest: &WptManifest,
    valid_features: &BTreeSet<String>,
    suites: &[&str],
) {
    for (topic, desc) in &manifest.topics {
        let (suite, rest) = topic
            .split_once('/')
            .unwrap_or_else(|| panic!("[topics] {topic} 必须形如 <套件>/<机制>"));
        assert!(
            suites.contains(&suite) && !rest.is_empty(),
            "[topics] {topic} 的前缀必须是已收录的 WPT 套件"
        );
        assert!(
            !valid_features.contains(topic),
            "[topics] {topic} 与 scripts.toml 登记的格子重名，应改用 features"
        );
        assert!(!desc.trim().is_empty(), "[topics] {topic} 缺少说明");
        assert!(
            manifest.cases.iter().any(|c| c.wpt_topics.contains(topic)),
            "[topics] {topic} 没有任何用例使用"
        );
    }
}

/// 校验单个用例的标注：features 必须是已登记格子，wpt_topics 必须在词表里，
/// 两者至少一个非空，且与测试页的 fl-features / fl-wpt-topics meta 完全一致。
fn check_case_labels(
    case: &WptCase,
    test_html: &str,
    valid_features: &BTreeSet<String>,
    topics: &BTreeMap<String, String>,
) {
    assert!(
        !case.features.is_empty() || !case.wpt_topics.is_empty(),
        "{} 的 features 与 wpt_topics 不能同时为空",
        case.id
    );
    for feat in &case.features {
        assert!(
            valid_features.contains(feat),
            "{} 引用了未在 scripts.toml 登记的特性：{feat}",
            case.id
        );
    }
    for topic in &case.wpt_topics {
        assert!(
            topics.contains_key(topic),
            "{} 引用了 wpt.toml [topics] 未声明的标签：{topic}",
            case.id
        );
    }
    for (list, label) in [
        (&case.features, "features"),
        (&case.wpt_topics, "wpt_topics"),
    ] {
        let unique: BTreeSet<&String> = list.iter().collect();
        assert_eq!(unique.len(), list.len(), "{} 的 {label} 有重复项", case.id);
    }
    assert_eq!(
        meta_list(test_html, "fl-features"),
        case.features,
        "{} 的 <meta name=\"fl-features\"> 与 wpt.toml 不一致",
        case.id
    );
    assert_eq!(
        meta_list(test_html, "fl-wpt-topics"),
        case.wpt_topics,
        "{} 的 <meta name=\"fl-wpt-topics\"> 与 wpt.toml 不一致",
        case.id
    );
}

/// 判断是否形如 `w360-h640-dpr2-f16-lhnormal-hor-light-s1` 的完整 7 维矩阵 variant 名
/// （与 extract.mjs 的输出目录一致，见 docs/matrix-injection.md）。
fn is_variant_name(v: &str) -> bool {
    let parts: Vec<&str> = v.split('-').collect();
    let num = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    parts.len() == 8
        && parts[0].strip_prefix('w').is_some_and(num)
        && parts[1].strip_prefix('h').is_some_and(num)
        && parts[2].strip_prefix("dpr").is_some_and(num)
        && parts[3].strip_prefix('f').is_some_and(num)
        && parts[4].strip_prefix("lh").is_some_and(|s| !s.is_empty())
        && matches!(parts[5], "hor" | "vrl" | "vlr")
        && !parts[6].is_empty()
        && parts[7].strip_prefix('s').is_some_and(num)
}

/// 校验「参考端已知失败」登记：variant 名合法、不重复，且必须附带原因。
fn check_known_reference_failure(case: &WptCase) {
    let variants = &case.reference_known_failure;
    if variants.is_empty() {
        assert!(
            case.reference_known_failure_reason.trim().is_empty(),
            "{} 写了 reference_known_failure_reason 却没有登记 variant",
            case.id
        );
        return;
    }
    assert!(
        !case.reference_known_failure_reason.trim().is_empty(),
        "{} 登记了 reference_known_failure 却没有 reference_known_failure_reason",
        case.id
    );
    let unique: BTreeSet<&String> = variants.iter().collect();
    assert_eq!(
        unique.len(),
        variants.len(),
        "{} 的 reference_known_failure 有重复项",
        case.id
    );
    for v in variants {
        assert!(
            is_variant_name(v),
            "{} 的 reference_known_failure 含非法 variant 名：{v}",
            case.id
        );
    }
}

#[test]
fn variant_name_format() {
    assert!(is_variant_name("w360-h640-dpr2-f16-lhnormal-hor-light-s1"));
    assert!(is_variant_name("w800-h600-dpr1.5-f16-lh1.5-vrl-dark-s1.25"));
    // 只含 4 个文档维度的旧 id 不再合法（参考端始终输出完整 7 维）。
    assert!(!is_variant_name("w360-h640-dpr2-f16-lhnormal"));
    assert!(!is_variant_name("w360-h640-dpr2-f16-lhnormal-ttb-light-s1"));
    assert!(!is_variant_name("w360-h640-dpr2-f16"));
    assert!(!is_variant_name("360x640@2"));
}

/// 离线校验上游哈希：格式为小写 64 位十六进制；同一上游文件在多个用例里哈希一致。
fn check_upstream_hashes(cases: &[WptCase]) {
    let mut by_path: BTreeMap<&str, &str> = BTreeMap::new();
    for case in cases {
        for (path, hash) in [
            (&case.upstream_test, &case.upstream_test_sha256),
            (&case.upstream_reference, &case.upstream_reference_sha256),
        ] {
            assert!(
                path.starts_with("css/") && path.ends_with(".html"),
                "{} 的上游路径 {path} 必须是 css/ 下的 .html",
                case.id
            );
            assert!(
                is_sha256_hex(hash),
                "{} 的 {path} 上游 sha256 必须是 64 位小写十六进制",
                case.id
            );
            let prev = by_path.insert(path, hash);
            assert!(
                prev.is_none_or(|p| p == hash.as_str()),
                "上游文件 {path} 在不同用例里登记了不同的 sha256"
            );
        }
    }
}

fn conformance_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

fn collect_html_files(root: &Path, base: &Path, out: &mut BTreeSet<String>) {
    let entries = fs::read_dir(root).expect("wpt 目录可读");
    for entry in entries {
        let entry = entry.expect("目录项可读");
        let path = entry.path();
        if path.is_dir() {
            collect_html_files(&path, base, out);
        } else if path.extension().is_some_and(|ext| ext == "html") {
            let rel = path
                .strip_prefix(base)
                .expect("相对路径有效")
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel);
        }
    }
}

fn normalize_posix(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !parts.is_empty() && !matches!(parts.last(), Some(Component::ParentDir)) {
                    parts.pop();
                } else {
                    parts.push(comp);
                }
            }
            _ => parts.push(comp),
        }
    }
    parts.into_iter().collect()
}

fn strip_css_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_quoted_strings(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in input.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
                out.push(' ');
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn extract_meta_content(html: &str, meta_name: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut pos: usize = 0;
    while let Some(rel_start) = lower[pos..].find("<meta") {
        let start = pos + rel_start;
        let Some(rel_end) = html[start..].find('>') else {
            break;
        };
        let tag = &html[start..=start + rel_end];
        let tag_lower = &lower[start..=start + rel_end];
        let is_target = tag_lower.contains(&format!("name=\"{meta_name}\""))
            || tag_lower.contains(&format!("name='{meta_name}'"))
            || tag_lower.contains(&format!("name={meta_name} "));
        if is_target {
            for pat in ["content=\"", "content='"] {
                if let Some(idx) = tag_lower.find(pat) {
                    let quote = &pat[pat.len() - 1..];
                    let val_start = idx + pat.len();
                    if let Some(val_end) = tag[val_start..].find(quote) {
                        return Some(tag[val_start..val_start + val_end].to_owned());
                    }
                }
            }
        }
        pos = start + rel_end + 1;
    }
    None
}

fn extract_link_hrefs(html: &str, rel_target: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos: usize = 0;
    while let Some(rel_start) = lower[pos..].find("<link") {
        let start = pos + rel_start;
        let Some(rel_end) = html[start..].find('>') else {
            break;
        };
        let tag = &html[start..=start + rel_end];
        let tag_lower = &lower[start..=start + rel_end];
        let matches_rel = tag_lower.contains(&format!("rel=\"{rel_target}\""))
            || tag_lower.contains(&format!("rel='{rel_target}'"))
            || tag_lower.contains(&format!("rel={rel_target} "));
        if matches_rel {
            for pat in ["href=\"", "href='"] {
                if let Some(idx) = tag_lower.find(pat) {
                    let quote = &pat[pat.len() - 1..];
                    let val_start = idx + pat.len();
                    if let Some(val_end) = tag[val_start..].find(quote) {
                        out.push(tag[val_start..val_start + val_end].to_owned());
                    }
                }
            }
        }
        pos = start + rel_end + 1;
    }
    out
}

fn extract_css_snippets(html: &str) -> Vec<String> {
    let mut snippets: Vec<String> = Vec::new();
    let lower = html.to_ascii_lowercase();

    // 1. 提取所有 <style>...</style> 块
    let mut pos: usize = 0;
    while let Some(rel_start) = lower[pos..].find("<style") {
        let start = pos + rel_start;
        let Some(rel_open_end) = html[start..].find('>') else {
            break;
        };
        let body_start = start + rel_open_end + 1;
        if let Some(rel_close) = lower[body_start..].find("</style") {
            snippets.push(html[body_start..body_start + rel_close].to_owned());
            pos = body_start + rel_close + 7;
        } else {
            snippets.push(html[body_start..].to_owned());
            break;
        }
    }

    // 2. 提取所有内联 style="..." / style='...' 属性
    let mut apos: usize = 0;
    while let Some(rel_lt) = html[apos..].find('<') {
        let start = apos + rel_lt;
        let Some(rel_gt) = html[start..].find('>') else {
            break;
        };
        let tag = &html[start..=start + rel_gt];
        let tag_lower = &lower[start..=start + rel_gt];
        for pat in ["style=\"", "style='"] {
            let mut search_from: usize = 0;
            while let Some(rel_idx) = tag_lower[search_from..].find(pat) {
                let idx = search_from + rel_idx;
                let prev_ok = idx == 0 || !tag_lower.as_bytes()[idx - 1].is_ascii_alphanumeric();
                let val_start = idx + pat.len();
                let quote = &pat[pat.len() - 1..];
                if let Some(val_end) = tag[val_start..].find(quote) {
                    if prev_ok {
                        snippets.push(tag[val_start..val_start + val_end].to_owned());
                    }
                    search_from = val_start + val_end + 1;
                } else {
                    break;
                }
            }
        }
        apos = start + rel_gt + 1;
    }

    snippets
}

fn check_no_generic_font_fallback(html: &str, file_label: &str) {
    const GENERICS: &[&str] = &[
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
    ];
    for css in extract_css_snippets(html) {
        let no_comments = strip_css_comments(&css);
        let cleaned = strip_quoted_strings(&no_comments).to_ascii_lowercase();
        let mut pos: usize = 0;
        while let Some(rel_idx) = cleaned[pos..].find("font") {
            let idx = pos + rel_idx;
            let is_start = idx == 0 || !cleaned.as_bytes()[idx - 1].is_ascii_alphanumeric();
            let after = &cleaned[idx..];
            let decl_rest = after
                .strip_prefix("font-family:")
                .or_else(|| after.strip_prefix("font:"));
            if is_start {
                if let Some(rest) = decl_rest {
                    let end = rest.find([';', '}']).unwrap_or(rest.len());
                    let value = &rest[..end];
                    for token in
                        value.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                    {
                        assert!(
                            !GENERICS.contains(&token),
                            "{file_label} 存在系统通用字体族回退：{token}"
                        );
                    }
                }
            }
            pos = idx + 4;
        }
    }
}

fn check_no_external_resource_urls(html: &str, file_label: &str) {
    let lower = html.to_ascii_lowercase();
    // 排除 <link rel="help"> 与 <link rel="author"> 中的规范/作者元数据链接
    let mut sanitized = String::with_capacity(html.len());
    let mut pos: usize = 0;
    while let Some(rel_start) = lower[pos..].find("<link") {
        let start = pos + rel_start;
        sanitized.push_str(&lower[pos..start]);
        if let Some(rel_end) = lower[start..].find('>') {
            let tag = &lower[start..=start + rel_end];
            if !(tag.contains("rel=\"help\"")
                || tag.contains("rel='help'")
                || tag.contains("rel=help ")
                || tag.contains("rel=help>")
                || tag.contains("rel=\"author\"")
                || tag.contains("rel='author'")
                || tag.contains("rel=author ")
                || tag.contains("rel=author>"))
            {
                sanitized.push_str(tag);
            }
            pos = start + rel_end + 1;
        } else {
            sanitized.push_str(&lower[start..]);
            pos = lower.len();
            break;
        }
    }
    sanitized.push_str(&lower[pos..]);
    // 顶部来源注释允许出现说明 URL，先剥离 HTML 注释
    let mut without_comments = String::with_capacity(sanitized.len());
    let mut cpos: usize = 0;
    while let Some(cs) = sanitized[cpos..].find("<!--") {
        let abs_cs = cpos + cs;
        without_comments.push_str(&sanitized[cpos..abs_cs]);
        if let Some(ce) = sanitized[abs_cs + 4..].find("-->") {
            cpos = abs_cs + 4 + ce + 3;
        } else {
            cpos = sanitized.len();
            break;
        }
    }
    without_comments.push_str(&sanitized[cpos..]);
    // 上游 CSS 注释里的说明链接（如 bugzilla 链接）同样不是资源引用
    let without_comments = strip_css_comments(&without_comments);

    assert!(
        !without_comments.contains("http://") && !without_comments.contains("https://"),
        "{file_label} 包含外网 http(s) 资源引用"
    );
    assert!(
        !without_comments.contains("\"/fonts/")
            && !without_comments.contains("'/fonts/")
            && !without_comments.contains("(/fonts/"),
        "{file_label} 仍包含根路径 /fonts/ 引用"
    );
}

#[test]
fn wpt_manifest_and_corpus_are_complete_and_locked() {
    let conf_dir = conformance_dir();
    let wpt_dir = conf_dir.join("corpus").join("wpt");

    // 1. LICENSE 与固定提交信息校验
    let license_path = wpt_dir.join("LICENSE");
    let license = fs::read_to_string(&license_path).expect("wpt/LICENSE 可读");
    assert!(
        license.contains("3-Clause BSD License") && !license.trim().is_empty(),
        "wpt/LICENSE 必须是有效的 BSD-3-Clause 声明"
    );

    let manifest_text = fs::read_to_string(wpt_dir.join("wpt.toml")).expect("wpt/wpt.toml 可读");
    let manifest: WptManifest = toml::from_str(&manifest_text).expect("wpt/wpt.toml 格式合法");

    assert_eq!(
        manifest.upstream.repo,
        "https://github.com/web-platform-tests/wpt"
    );
    assert_eq!(
        manifest.upstream.commit.len(),
        40,
        "commit 必须是 40 位十六进制"
    );
    assert!(
        manifest
            .upstream
            .commit
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "commit 必须是小写十六进制"
    );
    assert_eq!(manifest.upstream.license, "BSD-3-Clause");
    assert!(!manifest.upstream.date.trim().is_empty());

    let expected_suites: [&str; 5] = [
        "css-writing-modes",
        "css-ruby",
        "css-text",
        "css-text-decor",
        "css-fonts",
    ];
    for suite in expected_suites {
        assert!(
            manifest.upstream.suites.iter().any(|s| s == suite),
            "wpt.toml [upstream].suites 缺少 {suite}"
        );
        let count = manifest.cases.iter().filter(|c| c.suite == suite).count();
        assert!(count >= 4, "套件 {suite} 至少应有 4 对用例（当前 {count}）");
    }

    // 2. 合法特性登记源与锁定 Ahem 字体检查
    let scripts_text =
        fs::read_to_string(conf_dir.join("scripts.toml")).expect("scripts.toml 可读");
    let scripts: ScriptsFile = toml::from_str(&scripts_text).expect("scripts.toml 可解析");
    let mut valid_features: BTreeSet<String> = BTreeSet::new();
    for (script_id, script) in &scripts.scripts {
        for feat in &script.features {
            valid_features.insert(format!("{script_id}/{feat}"));
        }
    }

    let fonts_json_text =
        fs::read_to_string(conf_dir.join("fonts/fonts.json")).expect("fonts.json 可读");
    let fonts_manifest: FontsManifest =
        serde_json::from_str(&fonts_json_text).expect("fonts.json 可解析");
    assert!(
        fonts_manifest
            .files
            .iter()
            .any(|f| { f.file == "Ahem.ttf" && f.family == "FL Ahem" && f.sha256.len() == 64 }),
        "fonts.json 必须锁定 FL Ahem (Ahem.ttf)"
    );
    let fonts_css = fs::read_to_string(conf_dir.join("fonts/fonts.css")).expect("fonts.css 可读");
    assert!(
        fonts_css.contains("--fl-font-ahem") && fonts_css.contains("files/Ahem.ttf"),
        "fonts.css 必须声明 --fl-font-ahem 与 files/Ahem.ttf"
    );

    check_topic_vocabulary(&manifest, &valid_features, &expected_suites);
    check_upstream_hashes(&manifest.cases);

    // 3. 逐用例校验且确保无孤立 HTML 文件
    let expected_fonts_css = fs::canonicalize(conf_dir.join("fonts/fonts.css"))
        .expect("conformance/fonts/fonts.css 存在");
    let mut indexed_htmls: BTreeSet<String> = BTreeSet::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();

    for case in &manifest.cases {
        assert!(
            seen_ids.insert(case.id.clone()),
            "存在重复 WPT case id：{}",
            case.id
        );
        assert!(
            expected_suites.contains(&case.suite.as_str()),
            "{} 使用了未知套件 {}",
            case.id,
            case.suite
        );
        assert_eq!(
            case.match_type, "match",
            "{} match_type 必须为 match",
            case.id
        );
        assert!(
            !case.upstream_test.trim().is_empty()
                && !case.upstream_reference.trim().is_empty()
                && !case.adaptation.trim().is_empty(),
            "{} 缺少上游路径或改编说明",
            case.id
        );

        let test_path = wpt_dir.join(&case.test);
        let ref_path = wpt_dir.join(&case.reference);
        assert!(test_path.is_file(), "缺少测试文件：{}", case.test);
        assert!(ref_path.is_file(), "缺少参考文件：{}", case.reference);
        indexed_htmls.insert(case.test.clone());
        indexed_htmls.insert(case.reference.clone());

        let test_html = fs::read_to_string(&test_path).expect("测试 HTML 可读");
        let ref_html = fs::read_to_string(&ref_path).expect("参考 HTML 可读");

        // 校验 <link rel="match"> 解析目标一致
        let match_hrefs = extract_link_hrefs(&test_html, "match");
        assert_eq!(
            match_hrefs.len(),
            1,
            "{} 必须有且仅有一个 <link rel=\"match\">",
            case.test
        );
        let resolved_ref = normalize_posix(&test_path.parent().unwrap().join(&match_hrefs[0]));
        assert_eq!(
            fs::canonicalize(&resolved_ref).expect("match 指向文件存在"),
            fs::canonicalize(&ref_path).expect("reference 存在"),
            "{} 的 rel=match 链接未指向 {}",
            case.test,
            case.reference
        );

        // 校验两端都引入了锁定 fonts.css
        for (rel, html, p) in [
            (&case.test, &test_html, &test_path),
            (&case.reference, &ref_html, &ref_path),
        ] {
            let stylesheets = extract_link_hrefs(html, "stylesheet");
            let has_locked_css = stylesheets.iter().any(|href| {
                let target = normalize_posix(&p.parent().unwrap().join(href));
                fs::canonicalize(target).is_ok_and(|c| c == expected_fonts_css)
            });
            assert!(has_locked_css, "{rel} 必须引用 conformance/fonts/fonts.css");
            check_no_generic_font_fallback(html, rel);
            check_no_external_resource_urls(html, rel);
        }

        // 校验 Ahem 标注一致性
        let has_fl_ahem_meta =
            extract_meta_content(&test_html, "fl-ahem").is_some_and(|v| v.trim() == "true");
        let uses_ahem_css = test_html.contains("--fl-font-ahem")
            || test_html.contains("files/Ahem.ttf")
            || ref_html.contains("--fl-font-ahem")
            || ref_html.contains("files/Ahem.ttf");
        assert_eq!(
            case.ahem, has_fl_ahem_meta,
            "{} 的 wpt.toml ahem={} 与 <meta name=\"fl-ahem\"> 不一致",
            case.id, case.ahem
        );
        assert_eq!(
            case.ahem, uses_ahem_css,
            "{} 的 wpt.toml ahem={} 与正文是否使用 Ahem 不一致",
            case.id, case.ahem
        );

        check_case_labels(case, &test_html, &valid_features, &manifest.topics);
        check_known_reference_failure(case);
    }

    let mut disk_htmls: BTreeSet<String> = BTreeSet::new();
    collect_html_files(&wpt_dir, &wpt_dir, &mut disk_htmls);
    assert_eq!(
        disk_htmls, indexed_htmls,
        "conformance/corpus/wpt 下存在未被 wpt.toml 登记的孤立 HTML 或缺失文件"
    );
}
