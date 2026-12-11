//! 语言覆盖守卫。
//!
//! 唯一登记源是 `conformance/scripts.toml`。守卫保证：
//! 1. `conformance/ui_locales.txt`（从 Fushi 同步的界面语言清单）里每个语言都映射到一个文字；
//! 2. 界面语言用到的文字必须是 T0；
//! 3. 每个 T0 文字在 `conformance/corpus/smoke/<文字>/` 下至少有一个 `.html` 冒烟用例；
//! 4. 每个 T0 文字的每个特性在 `conformance/ratchet.json` 里都有守卫格子。
//!
//! 新增界面语言、新增文字或特性而没接上语料 / 守卫，CI 就红。
//!
//! 词典格式的同类守卫见 [`crate::dictionaries`]；[`check_dir`] 两者一起跑。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::ratchet::Ratchet;

#[derive(Debug, Deserialize)]
pub struct ScriptsFile {
    /// 界面语言 → 文字 id。
    pub locales: BTreeMap<String, String>,
    pub scripts: BTreeMap<String, Script>,
}

#[derive(Debug, Deserialize)]
pub struct Script {
    pub name: String,
    /// 0 = Fushi 界面语言用到的文字，切换前必须 100%；1 = 其余主要文字。
    pub tier: u8,
    pub features: Vec<String>,
    /// GitHub 账号；空表示还没人认领，欢迎认领。
    #[serde(default)]
    pub owners: Vec<String>,
}

/// 读取 `<conformance_dir>` 下的全部登记源（文字 + 词典格式）并检查；返回全部问题，空表示通过。
pub fn check_dir(conformance_dir: &Path) -> Result<Vec<String>, String> {
    let mut errors = check_scripts_dir(conformance_dir)?;
    errors.extend(crate::dictionaries::check_dir(conformance_dir)?);
    Ok(errors)
}

/// 只检查文字登记源（`scripts.toml` / `ui_locales.txt`）。
pub fn check_scripts_dir(conformance_dir: &Path) -> Result<Vec<String>, String> {
    let read = |name: &str| -> Result<String, String> {
        fs::read_to_string(conformance_dir.join(name)).map_err(|e| format!("读不到 {name}：{e}"))
    };
    let scripts: ScriptsFile = toml::from_str(&read("scripts.toml")?)
        .map_err(|e| format!("scripts.toml 无法解析：{e}"))?;
    let ui_locales: Vec<String> = read("ui_locales.txt")?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect();
    let ratchet = Ratchet::from_json(&read("ratchet.json")?)?;
    let smoke_dir = conformance_dir.join("corpus").join("smoke");
    let has_smoke = |script: &str| -> bool {
        fs::read_dir(smoke_dir.join(script))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|e| e.path().extension().is_some_and(|x| x == "html"))
            })
            .unwrap_or(false)
    };
    Ok(check(&scripts, &ui_locales, &ratchet, has_smoke))
}

/// 纯检查逻辑（便于单测）。
pub fn check(
    scripts: &ScriptsFile,
    ui_locales: &[String],
    ratchet: &Ratchet,
    has_smoke: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();

    for locale in ui_locales {
        match scripts.locales.get(locale) {
            None => errors.push(format!(
                "界面语言 {locale} 没有在 scripts.toml [locales] 里映射到文字"
            )),
            Some(script_id) => match scripts.scripts.get(script_id) {
                None => errors.push(format!("界面语言 {locale} 映射到不存在的文字 {script_id}")),
                Some(s) if s.tier != 0 => errors.push(format!(
                    "界面语言 {locale} 用到的文字 {script_id} 必须是 tier 0（现在是 {}）",
                    s.tier
                )),
                Some(_) => {}
            },
        }
    }
    for (locale, script_id) in &scripts.locales {
        if !scripts.scripts.contains_key(script_id) {
            errors.push(format!("[locales] {locale} 映射到不存在的文字 {script_id}"));
        }
    }

    for (id, s) in &scripts.scripts {
        if s.name.trim().is_empty() {
            errors.push(format!("文字 {id} 缺 name"));
        }
        if s.features.is_empty() {
            errors.push(format!("文字 {id} 没有列任何特性"));
        }
        if s.tier != 0 {
            continue;
        }
        if !has_smoke(id) {
            errors.push(format!(
                "T0 文字 {id} 在 corpus/smoke/{id}/ 下没有 .html 冒烟用例"
            ));
        }
        for feature in &s.features {
            let key = format!("{id}/{feature}");
            if !ratchet.cells.contains_key(&key) {
                errors.push(format!("T0 特性 {key} 在 ratchet.json 里没有守卫格子"));
            }
        }
    }
    errors
}
