//! `animation` 简写与 `animation-*` 长写的级联（CSS Animations 1 §3）。
//!
//! 输入是已按级联优先级升序排好的声明（后者覆盖前者），输出是元素上的 CSS 动画列表：
//! 条数由 `animation-name` 的项数决定，其余长写的列表循环补齐或截断（§3 末段）。
//! `-webkit-` 前缀是同一属性的别名。

use super::super::split_top_level;
use super::super::split_top_level_ws;
use super::easing::Easing;
use super::timing::{Direction, FillMode};

/// 元素上一条 CSS 动画的参数。
#[derive(Debug, Clone, PartialEq)]
pub struct CssAnimation {
    pub name: String,
    /// 在 `animation-name` 列表里的位置（含被跳过的 `none` 项），脚本侧以此对上同一条动画。
    pub index: usize,
    pub duration: f64,
    pub easing: Easing,
    pub delay: f64,
    pub iterations: f64,
    pub direction: Direction,
    pub fill: FillMode,
    pub paused: bool,
}

#[derive(Debug, Clone, Default)]
struct Lists {
    names: Vec<Option<String>>,
    durations: Vec<f64>,
    easings: Vec<Easing>,
    delays: Vec<f64>,
    iterations: Vec<f64>,
    directions: Vec<Direction>,
    fills: Vec<FillMode>,
    paused: Vec<bool>,
}

impl Lists {
    fn initial() -> Self {
        Self {
            names: vec![None],
            durations: vec![0.0],
            easings: vec![Easing::ease()],
            delays: vec![0.0],
            iterations: vec![1.0],
            directions: vec![Direction::Normal],
            fills: vec![FillMode::None],
            paused: vec![false],
        }
    }
}

/// 去掉 `-webkit-` 前缀；不是动画属性返回 `None`。
fn canonical(key: &str) -> Option<&str> {
    let key = key.strip_prefix("-webkit-").unwrap_or(key);
    key.starts_with("animation").then_some(key)
}

/// 按级联顺序应用 `animation*` 声明，得到元素的 CSS 动画列表（名字为 `none` 的项跳过）。
pub fn cascade<'a>(decls: impl IntoIterator<Item = (&'a str, String)>) -> Vec<CssAnimation> {
    let mut lists = Lists::initial();
    let mut any = false;
    for (key, value) in decls {
        let Some(key) = canonical(key) else {
            continue;
        };
        any = true;
        let v = value.trim();
        let lower = v.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "initial" | "unset" | "inherit" | "revert" | "revert-layer"
        ) {
            reset(&mut lists, key);
            continue;
        }
        apply(&mut lists, key, v);
    }
    if !any {
        return Vec::new();
    }
    let n = lists.names.len();
    let pick = |i: usize, len: usize| i % len.max(1);
    let mut out = Vec::new();
    for i in 0..n {
        let Some(name) = lists.names[i].clone() else {
            continue;
        };
        out.push(CssAnimation {
            name,
            index: i,
            duration: lists.durations[pick(i, lists.durations.len())],
            easing: lists.easings[pick(i, lists.easings.len())].clone(),
            delay: lists.delays[pick(i, lists.delays.len())],
            iterations: lists.iterations[pick(i, lists.iterations.len())],
            direction: lists.directions[pick(i, lists.directions.len())],
            fill: lists.fills[pick(i, lists.fills.len())],
            paused: lists.paused[pick(i, lists.paused.len())],
        });
    }
    out
}

fn reset(lists: &mut Lists, key: &str) {
    let init = Lists::initial();
    match key {
        "animation" => *lists = init,
        "animation-name" => lists.names = init.names,
        "animation-duration" => lists.durations = init.durations,
        "animation-timing-function" => lists.easings = init.easings,
        "animation-delay" => lists.delays = init.delays,
        "animation-iteration-count" => lists.iterations = init.iterations,
        "animation-direction" => lists.directions = init.directions,
        "animation-fill-mode" => lists.fills = init.fills,
        "animation-play-state" => lists.paused = init.paused,
        _ => {}
    }
}

/// 解析一个长写的整条列表；任一项非法则整条声明无效（保留原值）。
fn list<T>(v: &str, f: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    split_top_level(v, b',')
        .into_iter()
        .map(|item| f(item.trim()))
        .collect()
}

fn apply(lists: &mut Lists, key: &str, v: &str) {
    match key {
        "animation" => {
            if let Some(items) = list(v, parse_shorthand_item) {
                *lists = Lists::default();
                for it in items {
                    lists.names.push(it.name);
                    lists.durations.push(it.duration);
                    lists.easings.push(it.easing);
                    lists.delays.push(it.delay);
                    lists.iterations.push(it.iterations);
                    lists.directions.push(it.direction);
                    lists.fills.push(it.fill);
                    lists.paused.push(it.paused);
                }
            }
        }
        "animation-name" => {
            if let Some(names) = list(v, parse_name_item) {
                lists.names = names;
            }
        }
        "animation-duration" => {
            if let Some(d) = list(v, |s| {
                if s.eq_ignore_ascii_case("auto") {
                    Some(0.0)
                } else {
                    parse_time(s).filter(|t| *t >= 0.0)
                }
            }) {
                lists.durations = d;
            }
        }
        "animation-timing-function" => {
            if let Some(e) = list(v, Easing::parse) {
                lists.easings = e;
            }
        }
        "animation-delay" => {
            if let Some(d) = list(v, parse_time) {
                lists.delays = d;
            }
        }
        "animation-iteration-count" => {
            if let Some(n) = list(v, parse_iterations) {
                lists.iterations = n;
            }
        }
        "animation-direction" => {
            if let Some(d) = list(v, Direction::parse) {
                lists.directions = d;
            }
        }
        "animation-fill-mode" => {
            if let Some(f) = list(v, |s| {
                (!s.eq_ignore_ascii_case("auto"))
                    .then(|| FillMode::parse(s))
                    .flatten()
            }) {
                lists.fills = f;
            }
        }
        "animation-play-state" => {
            if let Some(p) = list(v, |s| match s.to_ascii_lowercase().as_str() {
                "running" => Some(false),
                "paused" => Some(true),
                _ => None,
            }) {
                lists.paused = p;
            }
        }
        _ => {}
    }
}

/// `<time>`：`s` / `ms`，返回毫秒。
pub fn parse_time(s: &str) -> Option<f64> {
    let lower = s.trim().to_ascii_lowercase();
    if let Some(n) = lower.strip_suffix("ms") {
        return super::easing::parse_number(n);
    }
    if let Some(n) = lower.strip_suffix('s') {
        return super::easing::parse_number(n).map(|v| v * 1000.0);
    }
    None
}

fn parse_iterations(s: &str) -> Option<f64> {
    if s.eq_ignore_ascii_case("infinite") {
        return Some(f64::INFINITY);
    }
    super::easing::parse_number(s).filter(|v| *v >= 0.0)
}

fn parse_name_item(s: &str) -> Option<Option<String>> {
    if s.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    super::keyframes::parse_name(s).map(Some)
}

struct ShorthandItem {
    name: Option<String>,
    duration: f64,
    easing: Easing,
    delay: f64,
    iterations: f64,
    direction: Direction,
    fill: FillMode,
    paused: bool,
}

/// 简写的一项：关键字先分给名字以外的属性（各属性只取一次），剩下的一个标识符是名字（§3.10）。
fn parse_shorthand_item(item: &str) -> Option<ShorthandItem> {
    let mut duration = None;
    let mut delay = None;
    let mut easing = None;
    let mut iterations = None;
    let mut direction = None;
    let mut fill = None;
    let mut paused = None;
    let mut name: Option<Option<String>> = None;
    for tok in split_top_level_ws(item) {
        if let Some(t) = parse_time(tok) {
            if duration.is_none() {
                if t < 0.0 {
                    return None;
                }
                duration = Some(t);
            } else if delay.is_none() {
                delay = Some(t);
            } else {
                return None;
            }
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if easing.is_none() {
            if let Some(e) = Easing::parse(tok) {
                easing = Some(e);
                continue;
            }
        }
        if iterations.is_none() {
            if let Some(n) = parse_iterations(tok) {
                iterations = Some(n);
                continue;
            }
        }
        if direction.is_none() {
            if let Some(d) = Direction::parse(&lower) {
                direction = Some(d);
                continue;
            }
        }
        if fill.is_none() && lower != "auto" {
            if let Some(f) = FillMode::parse(&lower) {
                fill = Some(f);
                continue;
            }
        }
        if paused.is_none() && matches!(lower.as_str(), "running" | "paused") {
            paused = Some(lower == "paused");
            continue;
        }
        if name.is_some() {
            return None;
        }
        name = Some(parse_name_item(tok)?);
    }
    Some(ShorthandItem {
        name: name.flatten(),
        duration: duration.unwrap_or(0.0),
        easing: easing.unwrap_or_else(Easing::ease),
        delay: delay.unwrap_or(0.0),
        iterations: iterations.unwrap_or(1.0),
        direction: direction.unwrap_or_default(),
        fill: fill.unwrap_or_default(),
        paused: paused.unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorthand_and_longhands() {
        let list = cascade([
            (
                "animation",
                "spin 2s linear infinite, fade 500ms 1s both".to_owned(),
            ),
            ("animation-play-state", "paused".to_owned()),
        ]);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "spin");
        assert_eq!(list[0].duration, 2000.0);
        assert_eq!(list[0].easing, Easing::Linear);
        assert!(list[0].iterations.is_infinite());
        assert_eq!(list[1].delay, 1000.0);
        assert_eq!(list[1].fill, FillMode::Both);
        assert!(list[1].paused);
    }

    #[test]
    fn keyword_names_go_last() {
        // 第一个 `forwards` 是填充模式，名字 `none` 项被跳过。
        let list = cascade([("animation", "1s forwards reverse".to_owned())]);
        assert!(list.is_empty());
        let list = cascade([("-webkit-animation", "1s ease-in alternate slide".to_owned())]);
        assert_eq!(list[0].name, "slide");
        assert_eq!(list[0].direction, Direction::Alternate);
        // 非法项使整条声明无效，保留之前的值。
        let list = cascade([
            ("animation-name", "a".to_owned()),
            ("animation-duration", "-1s".to_owned()),
        ]);
        assert_eq!(list[0].duration, 0.0);
    }
}
