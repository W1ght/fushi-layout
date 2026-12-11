//! 词典格式覆盖守卫。
//!
//! 唯一登记源是 `conformance/dictionaries.toml`。守卫保证：
//! 1. `conformance/dict_formats.txt`（从 Fushi 同步的可导入格式清单）里每个格式都已登记；
//! 2. 每个格式在 `conformance/corpus/dict/<格式>/` 下至少有一个 `.html` 冒烟用例；
//! 3. 每个格式的每项能力在 `conformance/ratchet.json` 里都有 `dict-<格式>/<能力>` 守卫格子；
//! 4. 兼容目标清单（`[[targets]]`）里的词典只引用已登记的格式和能力。
//!
//! Fushi 新增导入格式、或格式新增能力而没接上语料 / 守卫，CI 就红。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::ratchet::Ratchet;

#[derive(Debug, Deserialize)]
pub struct DictionariesFile {
    pub formats: BTreeMap<String, Format>,
    /// 具名的兼容目标（真实词典）。内容受版权保护，不进语料；由贡献者在本机用自己的
    /// 词典跑本地对照，只回报通过数。
    #[serde(default)]
    pub targets: Vec<Target>,
}

#[derive(Debug, Deserialize)]
pub struct Format {
    pub name: String,
    /// 释义内容到达排版引擎时的形态，如 `html`、`structured-content`。
    pub content: String,
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub owners: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Target {
    pub name: String,
    pub format: String,
    /// 这本词典依赖的能力；全部格子 100% 才算这本词典兼容。
    pub needs: Vec<String>,
}

/// 守卫格子的键。
pub fn cell_key(format: &str, capability: &str) -> String {
    format!("dict-{format}/{capability}")
}

/// 解析 `dictionaries.toml` 源文本。
pub fn parse(src: &str) -> Result<DictionariesFile, String> {
    toml::from_str(src).map_err(|e| format!("dictionaries.toml 无法解析：{e}"))
}

/// 登记源里每个格式每项能力对应的守卫格子键（见 [`cell_key`]）。
///
/// 文字覆盖守卫（[`crate::coverage`]）据此认可 `ratchet.json` 里的 `dict-*` 格子不是孤儿。
pub fn registered_cells(dicts: &DictionariesFile) -> BTreeSet<String> {
    dicts
        .formats
        .iter()
        .flat_map(|(format, f)| f.capabilities.iter().map(move |c| cell_key(format, c)))
        .collect()
}

/// 读取 `<conformance_dir>` 下的词典登记源并检查；返回全部问题，空表示通过。
pub fn check_dir(conformance_dir: &Path) -> Result<Vec<String>, String> {
    let read = |name: &str| -> Result<String, String> {
        fs::read_to_string(conformance_dir.join(name)).map_err(|e| format!("读不到 {name}：{e}"))
    };
    let dicts = parse(&read("dictionaries.toml")?)?;
    let fushi_formats: Vec<String> = read("dict_formats.txt")?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect();
    let ratchet = Ratchet::from_json(&read("ratchet.json")?)?;
    let corpus_dir = conformance_dir.join("corpus").join("dict");
    let has_corpus = |format: &str| -> bool {
        fs::read_dir(corpus_dir.join(format))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|e| e.path().extension().is_some_and(|x| x == "html"))
            })
            .unwrap_or(false)
    };
    Ok(check(&dicts, &fushi_formats, &ratchet, has_corpus))
}

/// 纯检查逻辑（便于单测）。
pub fn check(
    dicts: &DictionariesFile,
    fushi_formats: &[String],
    ratchet: &Ratchet,
    has_corpus: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();

    for f in fushi_formats {
        if !dicts.formats.contains_key(f) {
            errors.push(format!(
                "Fushi 可导入的词典格式 {f} 没有在 dictionaries.toml 登记"
            ));
        }
    }
    for (id, f) in &dicts.formats {
        if f.name.trim().is_empty() || f.content.trim().is_empty() {
            errors.push(format!("词典格式 {id} 缺 name 或 content"));
        }
        if f.capabilities.is_empty() {
            errors.push(format!("词典格式 {id} 没有列任何能力"));
        }
        if !has_corpus(id) {
            errors.push(format!(
                "词典格式 {id} 在 corpus/dict/{id}/ 下没有 .html 冒烟用例"
            ));
        }
        for c in &f.capabilities {
            let key = cell_key(id, c);
            if !ratchet.cells.contains_key(&key) {
                errors.push(format!("词典能力 {key} 在 ratchet.json 里没有守卫格子"));
            }
        }
    }
    for t in &dicts.targets {
        match dicts.formats.get(&t.format) {
            None => errors.push(format!(
                "兼容目标「{}」引用了未登记的格式 {}",
                t.name, t.format
            )),
            Some(f) => {
                for n in &t.needs {
                    if !f.capabilities.contains(n) {
                        errors.push(format!(
                            "兼容目标「{}」需要的能力 {n} 不在格式 {} 的能力表里",
                            t.name, t.format
                        ));
                    }
                }
            }
        }
    }
    errors
}
