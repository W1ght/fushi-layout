//! 通过率只升不降守卫。
//!
//! `conformance/ratchet.json` 记录每个「文字/特性」格子当前的通过数。CI 用本次结果比对：
//! 任何格子的通过数下降、或格子消失，都判红。通过数上升后用 `ratchet bump` 把基线抬上去，
//! 和改动同一个 PR 提交。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    pub pass: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Ratchet {
    /// 键为 `<文字>/<特性>`，如 `japanese/vertical-ruby`。
    pub cells: BTreeMap<String, Cell>,
}

impl Ratchet {
    pub fn from_json(text: &str) -> Result<Ratchet, String> {
        serde_json::from_str(text).map_err(|e| format!("ratchet JSON 无法解析：{e}"))
    }

    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("Ratchet 序列化不会失败");
        s.push('\n');
        s
    }
}

/// 返回所有退步与非法格子；空表示守卫通过。
pub fn check(baseline: &Ratchet, results: &Ratchet) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    for (key, base) in &baseline.cells {
        if base.pass > base.total {
            errors.push(format!(
                "{key}：基线非法，通过数 {} 大于总数 {}",
                base.pass, base.total
            ));
        }
        match results.cells.get(key) {
            None => errors.push(format!(
                "{key}：本次结果里没有这个格子（基线 {}/{}）",
                base.pass, base.total
            )),
            Some(now) => {
                if now.pass < base.pass {
                    errors.push(format!(
                        "{key}：通过数从 {}/{} 降到 {}/{}",
                        base.pass, base.total, now.pass, now.total
                    ));
                }
                if now.pass > now.total {
                    errors.push(format!("{key}：通过数 {} 大于总数 {}", now.pass, now.total));
                }
            }
        }
    }
    for (key, now) in &results.cells {
        if !baseline.cells.contains_key(key) && now.pass > now.total {
            errors.push(format!(
                "{key}：新增格子通过数 {} 大于总数 {}",
                now.pass, now.total
            ));
        }
    }
    errors
}

/// 把基线抬到本次结果（只升不降；新格子直接收进来）。
pub fn bump(baseline: &Ratchet, results: &Ratchet) -> Ratchet {
    let mut next = baseline.clone();
    for (key, now) in &results.cells {
        let entry = next.cells.entry(key.clone()).or_insert(*now);
        if now.pass >= entry.pass {
            *entry = *now;
        }
    }
    next
}
