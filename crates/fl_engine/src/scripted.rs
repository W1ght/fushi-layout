//! 只用于仓库的离线词典对照。JS 外链按内存资源表解析，宿主动作不会在此执行。
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use fl_engine::dom::{DomTree, NodeKind, StyleSource};
use fl_engine::script_layout::EngineLayout;
use fl_engine::RenderOptions;
use fl_script::{ScriptConfig, ScriptSession};

const JQUERY: &str =
    include_str!("../../../conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

/// 路径逐级检查，避免词典或字体目录中的链接把资源指到工作区外。
fn check_components(path: &Path, allow_missing: bool) -> Result<(), String> {
    let root = repo();
    let mut file = root.clone();
    for part in path
        .strip_prefix(&root)
        .map_err(|e| e.to_string())?
        .components()
    {
        let Component::Normal(name) = part else {
            return Err("资源路径含非普通组件".into());
        };
        file.push(name);
        let meta = match file.symlink_metadata() {
            Ok(m) => m,
            Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        if meta.is_symlink() {
            return Err("资源路径含符号链接".into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("资源路径含重解析点".into());
            }
        }
    }
    Ok(())
}

fn valid_component(part: Component<'_>) -> bool {
    let Component::Normal(name) = part else {
        return false;
    };
    let Some(name) = name.to_str() else {
        return false;
    };
    if name.ends_with('.')
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let port = stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.as_bytes()[3].is_ascii_digit();
    !(port || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL"))
}

/// 先做词法校验，拒绝 UNC、路径回跳和设备名等输入，再逐级确认无符号链接。
pub(crate) fn validate_path(path: &Path) -> Result<(), String> {
    let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
    let corpus = repo().join("conformance/corpus/dict");
    let rel = absolute
        .strip_prefix(&corpus)
        .map_err(|_| "仅支持仓库内词典语料")?;
    if path.components().any(|c| c == Component::ParentDir)
        || rel.extension().and_then(|x| x.to_str()) != Some("html")
        || !rel.components().all(valid_component)
    {
        return Err("词典语料路径非法".into());
    }
    check_components(&absolute, false)?;
    let canon = absolute.canonicalize().map_err(|e| e.to_string())?;
    if !canon.starts_with(corpus.canonicalize().map_err(|e| e.to_string())?) || !canon.is_file() {
        return Err("词典语料路径越界或不是普通文件".into());
    }
    Ok(())
}

#[path = "css_comments.rs"]
mod css_comments;

/// 快照允许为锁定字体注册别名和码位分段。先与样式解析器按同一规则移除注释，
/// 再检查所有候选，不能只验证第一个 src，也不接受脚本给出的任意相对路径。
fn check_inline_css(css: &str, path: &Path) -> Result<(), String> {
    let clean = css_comments::strip_css_comments(css);
    let lower = clean.to_ascii_lowercase();
    let mut has_font = false;
    for rule in lower.split('@').skip(1) {
        if rule
            .strip_prefix("font-face")
            .is_some_and(|rest| rest.trim_start().starts_with('{'))
        {
            has_font = true;
        } else if !rule.starts_with("media ") && !rule.starts_with("layer ") {
            // `@layer` 只声明 / 包裹级联层，不引入外部资源；层内的 @font-face 仍按上面逐条检查。
            return Err("对照快照的内联样式只允许 @media、@layer 与锁定的 @font-face".into());
        }
    }
    if !has_font {
        return Ok(());
    }
    if clean.contains("/*") || clean.contains('\\') {
        return Err("内联字体规则不支持嵌套注释或转义路径".into());
    }
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../conformance/fonts/fonts.json"))
            .map_err(|e| e.to_string())?;
    let fonts = manifest["files"].as_array().ok_or("无字体清单")?;
    let base = path.parent().ok_or("缺少词典目录")?;
    let root = repo().join("conformance/fonts");
    check_components(&root, false)?;
    if base
        .join("../../../fonts")
        .canonicalize()
        .map_err(|e| e.to_string())?
        != root.canonicalize().map_err(|e| e.to_string())?
    {
        return Err("词典脚本字体目录不匹配".into());
    }
    for (start, _) in lower.match_indices("url(") {
        let (raw, _) = clean[start + 4..]
            .split_once(')')
            .ok_or("字体 URL 未闭合")?;
        let raw = raw.trim();
        let url = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(raw);
        let name = url
            .strip_prefix("../../../fonts/files/")
            .ok_or("仅支持锁定的字体目录")?;
        if !fonts.iter().any(|f| f["file"].as_str() == Some(name)) {
            return Err("内联规则引用了未锁定的字体".into());
        }
        check_components(&root.join("files").join(name), true)?;
    }
    Ok(())
}

/// 按排版器的 HTML 解析方式重新检查快照，脚本不能通过新增样式表或字体执行本地文件读取。
fn check_resources(html: &str, path: &Path) -> Result<(), String> {
    let dom = DomTree::parse(html);
    for source in dom.stylesheet_sources() {
        match source {
            StyleSource::Link(href) => {
                let css = repo().join("conformance/fonts/fonts.css");
                check_components(&css, false)?;
                if href != "../../../fonts/fonts.css"
                    || path
                        .parent()
                        .ok_or("缺少词典目录")?
                        .join(&href)
                        .canonicalize()
                        .map_err(|e| e.to_string())?
                        != css.canonicalize().map_err(|e| e.to_string())?
                    || std::fs::read_to_string(css).map_err(|e| e.to_string())?
                        != include_str!("../../../conformance/fonts/fonts.css")
                {
                    return Err("词典脚本只能使用锁定的外部字体表".into());
                }
                let manifest: serde_json::Value =
                    serde_json::from_str(include_str!("../../../conformance/fonts/fonts.json"))
                        .map_err(|e| e.to_string())?;
                for font in manifest["files"].as_array().ok_or("无字体清单")? {
                    let name = font["file"].as_str().ok_or("缺少字体文件名")?;
                    // 未下载时没有可读取的文件；字体齐备性由提取器的确定性守卫检查。
                    check_components(&repo().join("conformance/fonts/files").join(name), true)?;
                }
            }
            StyleSource::Inline(css) => check_inline_css(&css, path)?,
        }
    }
    for node in dom.nodes {
        if let NodeKind::Element { tag, attrs } = node.kind {
            if tag == "img"
                && attrs
                    .get("src")
                    .is_some_and(|s| !s.starts_with("data:image/"))
            {
                return Err("词典脚本快照仅允许内嵌图片".into());
            }
        }
    }
    Ok(())
}

fn load(html: &str, path: &Path, opts: &RenderOptions) -> Result<ScriptSession, String> {
    validate_path(path)?;
    if std::fs::read_to_string(path).map_err(|e| e.to_string())? != html {
        return Err("输入与词典语料内容不一致".into());
    }
    // 脚本读几何 / 计算样式时按渲染同一套矩阵参数同步排版（见 script_layout.rs）。
    let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let cfg = ScriptConfig {
        script_sources: Some([("vendor/jquery-3.7.1.min.js".to_owned(), JQUERY.to_owned())].into()),
        layout_provider: Some(Arc::new(EngineLayout::new(base, opts.clone()))),
        ..ScriptConfig::default()
    };
    let mut session = ScriptSession::new(html, cfg)?;
    let report = session.run_document_scripts()?;
    if !report.errors.is_empty() {
        return Err(format!(
            "词典脚本加载失败（{} 条错误）",
            report.errors.len()
        ));
    }
    Ok(session)
}

pub(crate) fn step_count(html: &str, path: &Path, opts: &RenderOptions) -> Result<usize, String> {
    load(html, path, opts)?.step_count()
}

pub(crate) fn snapshot(html: &str, path: &Path, opts: &RenderOptions) -> Result<String, String> {
    snapshot_step(html, path, 0, opts)
}

pub(crate) fn snapshot_step(
    html: &str,
    path: &Path,
    step: usize,
    opts: &RenderOptions,
) -> Result<String, String> {
    let mut session = load(html, path, opts)?;
    session.run_steps(step)?;
    let out = session.serialize_html()?;
    check_resources(&out, path)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fl_engine::style::MatrixInjection;

    /// 测试用渲染参数：与命令行默认值（360x640、dpr 2、16px、normal、层注入）一致。
    fn opts() -> RenderOptions {
        RenderOptions {
            case_id: "scripted-test".into(),
            viewport_width: 360.0,
            viewport_height: 640.0,
            device_pixel_ratio: 2.0,
            font_size_px: 16.0,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
        }
    }

    #[test]
    fn scripts_require_corpus_and_matching_input() {
        assert!(
            validate_path(&repo().join("conformance/corpus/smoke/japanese/vertical.html")).is_err()
        );
        let file = repo().join("conformance/corpus/dict/mdx/styled-entry.html");
        assert!(snapshot("<script></script>", &file, &opts()).is_err());
        assert!(check_resources("<style>@font-face { src:url(x) }</style>", &file).is_err());
        assert!(check_resources("<link rel='stylesheet' href='other.css'>", &file).is_err());
        assert!(check_resources("<img src='other.png'>", &file).is_err());
    }

    #[test]
    fn inline_font_sources_must_all_be_locked() {
        let path = repo().join("conformance/corpus/dict/mdx/styled-entry.html");
        let locked = "../../../fonts/files/NotoSerif.ttf";
        let rule = |value: &str| {
            format!("@media screen {{@font-face{{font-family:test;src:URL('{locked}') format('truetype'),{value}}}}}")
        };
        check_inline_css(&rule(&format!("url({locked})")), &path).unwrap();
        for bad in [
            "url(../../../fonts/files/no.ttf)",
            "url(../../../fonts/files/../no.ttf)",
            "u/**/rl(../../no.ttf)",
            "url('https://example.invalid/file.ttf')",
            "url(file:///no.ttf)",
            "url('x')",
        ] {
            assert!(check_inline_css(&rule(bad), &path).is_err(), "{bad}");
        }
    }

    #[test]
    fn all_dictionary_pages_produce_load_snapshots() {
        let root = repo().join("conformance/corpus/dict");
        let mut count = 0;
        for dir in std::fs::read_dir(root)
            .unwrap()
            .map(Result::unwrap)
            .filter(|e| e.file_type().unwrap().is_dir())
        {
            for entry in std::fs::read_dir(dir.path()).unwrap() {
                let file = entry.unwrap().path();
                if file.extension().is_some_and(|s| s == "html") {
                    validate_path(&file).unwrap();
                    let original = std::fs::read_to_string(&file).unwrap();
                    snapshot(&original, &file, &opts())
                        .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
                    count += 1;
                }
            }
        }
        assert!(count > 0);
    }

    #[test]
    fn script_snapshot_reflects_load_mutations() {
        for (file, expected) in [
            ("styled-entry.html", "show-tr"),
            ("jquery-entry.html", "jq-ready"),
        ] {
            let file = repo().join("conformance/corpus/dict/mdx").join(file);
            let original = std::fs::read_to_string(&file).unwrap();
            let snapshot = snapshot(&original, &file, &opts()).unwrap();
            let dom = DomTree::parse(&snapshot);
            assert!(dom.nodes.iter().any(|n| matches!(&n.kind, NodeKind::Element{attrs,..} if
                attrs.get("class").is_some_and(|s| s.split_ascii_whitespace().any(|c| c==expected)))));
        }
    }

    #[test]
    fn jquery_step_snapshots() {
        let path = repo().join("conformance/corpus/dict/mdx/jquery-entry.html");
        let html = std::fs::read_to_string(&path).unwrap();
        assert_eq!(step_count(&html, &path, &opts()).unwrap(), 3);
        for (step, expected) in [(1, None), (2, Some("expanded")), (3, Some("collapsed"))] {
            let result = snapshot_step(&html, &path, step, &opts()).unwrap();
            let dom = DomTree::parse(&result);
            let by_id = |id: &str| {
                dom.nodes
                    .iter()
                    .find_map(|n| match &n.kind {
                        NodeKind::Element { attrs, .. }
                            if attrs.get("id").is_some_and(|x| x == id) =>
                        {
                            Some(attrs)
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            assert!(!by_id("toggle-tr")
                .get("class")
                .is_some_and(|s| s.contains("is-open")));
            assert_eq!(
                by_id("usage-note")
                    .get("data-anim-state")
                    .map(String::as_str),
                expected,
                "步骤 {step}"
            );
        }
        assert!(snapshot_step(&html, &path, 4, &opts()).is_err());
    }
}
