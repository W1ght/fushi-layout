//! `<img srcset sizes>` 与 `<picture>` 的选图（HTML §4.8.4.3 "Updating the image data"），
//! 按矩阵 DPR 选候选。选图规则逐项对应 Blink `HTMLSrcsetParser`：
//!
//! - 候选按密度稳定排序，相同密度只保留第一个；
//! - `SelectionLogic`：找到第一个密度不低于 DPR 的候选后，若 DPR ≤ 1 且高于前一候选密度，
//!   或 DPR 不低于前后两个密度的几何平均数，就取它，否则取前一个；
//! - `w` 描述符的密度为宽度 ÷ `sizes` 求得的源尺寸，缺省 `sizes` 为 100vw；
//! - 有 `w` 描述符时不把 `src` 作为 1x 候选；已有 1x 候选时 `src` 也不加入。
//!
//! `<video poster>` 同样在这里解析为来源（密度 1）。只接受 `data:image/` 资源。
//! https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/html/parser/html_srcset_parser.cc

use crate::dom::{DomTree, NodeId, NodeKind};
use std::collections::BTreeMap;

/// 选中的来源与它的当前像素密度。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Selected {
    pub url: String,
    pub density: f64,
}

/// 选图环境：设备像素比与视口（CSS px）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Env {
    pub dpr: f64,
    pub viewport: [f64; 2],
}

/// Blink `SizesAttributeParser` 的 em 基准是浏览器默认字号（16px），不随作者样式变化。
const DEFAULT_FONT_SIZE: f64 = 16.;

#[derive(Debug, Clone, PartialEq)]
enum Descriptor {
    Density(f64),
    Width(f64),
}

#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    url: String,
    descriptor: Option<Descriptor>,
}

/// 对文档中所有 `img` 与带 poster 的 `video` 选图。
pub(crate) fn select_all(dom: &DomTree, env: Env) -> BTreeMap<NodeId, Selected> {
    let mut out = BTreeMap::new();
    for node in &dom.nodes {
        let NodeKind::Element { tag, .. } = &node.kind else {
            continue;
        };
        let picked = match tag.as_str() {
            "img" => select_img(dom, node.id, env),
            "video" => dom
                .attr(node.id, "poster")
                .filter(|p| is_data_image(p))
                .map(|p| Selected {
                    url: p.trim().to_owned(),
                    density: 1.,
                }),
            _ => None,
        };
        if let Some(sel) = picked {
            out.insert(node.id, sel);
        }
    }
    out
}

fn is_data_image(url: &str) -> bool {
    url.trim()
        .get(..11)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:image/"))
}

/// HTML "select an image source"：先看父 `<picture>` 中位于 img 之前的 `<source>`。
pub(crate) fn select_img(dom: &DomTree, id: NodeId, env: Env) -> Option<Selected> {
    if let Some(parent) = dom.node(id).parent {
        if dom.tag_name(parent) == Some("picture") {
            for &sib in &dom.node(parent).children {
                if sib == id {
                    break;
                }
                if dom.tag_name(sib) != Some("source") {
                    continue;
                }
                let Some(srcset) = dom.attr(sib, "srcset").filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                if let Some(media) = dom.attr(sib, "media") {
                    if !media_matches(media, env) {
                        continue;
                    }
                }
                if let Some(ty) = dom.attr(sib, "type") {
                    if !crate::images::supported_type(ty.split(';').next().unwrap_or(ty)) {
                        continue;
                    }
                }
                let candidates = parse_srcset(srcset);
                if candidates.is_empty() {
                    continue;
                }
                let size = source_size(dom.attr(sib, "sizes"), env);
                return pick(candidates, size, env.dpr);
            }
        }
    }
    let mut candidates = dom.attr(id, "srcset").map(parse_srcset).unwrap_or_default();
    let has_width = candidates
        .iter()
        .any(|c| matches!(c.descriptor, Some(Descriptor::Width(_))));
    let has_1x = candidates.iter().any(|c| match c.descriptor {
        None => true,
        Some(Descriptor::Density(d)) => d == 1.,
        Some(Descriptor::Width(_)) => false,
    });
    if let Some(src) = dom.attr(id, "src").filter(|s| !s.trim().is_empty()) {
        if !has_width && !has_1x {
            candidates.push(Candidate {
                url: src.trim().to_owned(),
                descriptor: None,
            });
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let size = source_size(dom.attr(id, "sizes"), env);
    pick(candidates, size, env.dpr)
}

fn pick(candidates: Vec<Candidate>, source_size: f64, dpr: f64) -> Option<Selected> {
    let mut list: Vec<(f64, Candidate)> = candidates
        .into_iter()
        .map(|c| {
            let density = match c.descriptor {
                None => 1.,
                Some(Descriptor::Density(d)) => d,
                Some(Descriptor::Width(w)) => {
                    if source_size > 0. {
                        w / source_size
                    } else {
                        f64::INFINITY
                    }
                }
            };
            (density, c)
        })
        .collect();
    // std::stable_sort 按密度升序。
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut deduped: Vec<(f64, Candidate)> = Vec::new();
    let mut prev = -1.;
    for (d, c) in list {
        if d != prev {
            deduped.push((d, c));
        }
        prev = d;
    }
    let winner = selection_logic(&deduped.iter().map(|(d, _)| *d).collect::<Vec<_>>(), dpr);
    let (density, c) = deduped.into_iter().nth(winner)?;
    if !is_data_image(&c.url) {
        return None;
    }
    Some(Selected {
        url: c.url,
        density,
    })
}

/// Blink `SelectionLogic`。
fn selection_logic(densities: &[f64], dpr: f64) -> usize {
    let mut i = 0;
    while i + 1 < densities.len() {
        let next = i + 1;
        let next_density = densities[next];
        if next_density < dpr {
            i += 1;
            continue;
        }
        let current = densities[i];
        let geometric_mean = (current * next_density).sqrt();
        if (dpr <= 1. && dpr > current) || dpr >= geometric_mean {
            return next;
        }
        break;
    }
    i
}

/// HTML "parse a srcset attribute"。URL 不含空白，可含逗号（data: URL）；
/// URL 以逗号结尾时去掉逗号且没有描述符。
fn parse_srcset(input: &str) -> Vec<Candidate> {
    let bytes: Vec<char> = input.chars().collect();
    let ws = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r');
    let mut pos = 0;
    let mut out = Vec::new();
    loop {
        while pos < bytes.len() && (ws(bytes[pos]) || bytes[pos] == ',') {
            pos += 1;
        }
        if pos >= bytes.len() {
            return out;
        }
        let start = pos;
        while pos < bytes.len() && !ws(bytes[pos]) {
            pos += 1;
        }
        let mut url: String = bytes[start..pos].iter().collect();
        let mut descriptors = Vec::new();
        if url.ends_with(',') {
            while url.ends_with(',') {
                url.pop();
            }
        } else {
            // 描述符分词：括号内的逗号不结束候选。
            let mut current = String::new();
            let mut in_parens = false;
            while pos < bytes.len() {
                let c = bytes[pos];
                pos += 1;
                if in_parens {
                    current.push(c);
                    if c == ')' {
                        in_parens = false;
                    }
                    continue;
                }
                if ws(c) {
                    if !current.is_empty() {
                        descriptors.push(std::mem::take(&mut current));
                    }
                } else if c == ',' {
                    break;
                } else {
                    if c == '(' {
                        in_parens = true;
                    }
                    current.push(c);
                }
            }
            if !current.is_empty() {
                descriptors.push(current);
            }
        }
        if url.is_empty() {
            continue;
        }
        if let Some(descriptor) = parse_descriptors(&descriptors) {
            out.push(Candidate { url, descriptor });
        }
    }
}

/// 返回 Some(None) 表示没有描述符（按 1x），None 表示候选无效。
fn parse_descriptors(list: &[String]) -> Option<Option<Descriptor>> {
    let (mut width, mut density, mut height) = (None, None, None);
    for d in list {
        let (last, _) = d.char_indices().last()?;
        let (num, unit) = d.split_at(last);
        match unit {
            "w" if width.is_none() && density.is_none() => {
                let n: u64 = num
                    .parse()
                    .ok()
                    .filter(|_| num.bytes().all(|b| b.is_ascii_digit()))?;
                if n == 0 {
                    return None;
                }
                width = Some(n as f64);
            }
            "x" if width.is_none() && density.is_none() && height.is_none() => {
                let n: f64 = num.parse().ok()?;
                if !n.is_finite() || n < 0. {
                    return None;
                }
                density = Some(n);
            }
            "h" if height.is_none() && density.is_none() => {
                let n: u64 = num
                    .parse()
                    .ok()
                    .filter(|_| num.bytes().all(|b| b.is_ascii_digit()))?;
                if n == 0 {
                    return None;
                }
                height = Some(n);
            }
            _ => return None,
        }
    }
    if height.is_some() && width.is_none() {
        return None;
    }
    Some(match (width, density) {
        (Some(w), _) => Some(Descriptor::Width(w)),
        (None, Some(d)) => Some(Descriptor::Density(d)),
        (None, None) => None,
    })
}

/// `sizes`：按顺序取第一个媒体条件成立的长度，末项可不带条件；全部无效时为 100vw。
fn source_size(sizes: Option<&str>, env: Env) -> f64 {
    let fallback = env.viewport[0];
    let Some(sizes) = sizes else {
        return fallback;
    };
    for entry in split_commas(sizes) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        // 长度是最后一个顶层成分；之前的部分是媒体条件。
        let (condition, length) = match last_component(entry) {
            Some(split) => split,
            None => continue,
        };
        let Some(value) = parse_length(length, env) else {
            continue;
        };
        if value < 0. {
            continue;
        }
        if condition.trim().is_empty() || media_condition(condition.trim(), env) {
            return value;
        }
    }
    fallback
}

fn split_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// 拆出末尾的顶层成分（可为带括号的 calc）。
fn last_component(entry: &str) -> Option<(&str, &str)> {
    let trimmed = entry.trim_end();
    if trimmed.ends_with(')') {
        let mut depth = 0;
        for (i, c) in trimmed.char_indices().rev() {
            match c {
                ')' => depth += 1,
                '(' => {
                    depth -= 1;
                    if depth == 0 {
                        // 函数名紧贴左括号。
                        let head = &trimmed[..i];
                        let name_start = head
                            .rfind(|c: char| c.is_ascii_whitespace() || c == ')')
                            .map_or(0, |p| p + 1);
                        if name_start == i {
                            // 纯括号是媒体条件而不是长度。
                            return None;
                        }
                        return Some((&trimmed[..name_start], &trimmed[name_start..]));
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    match trimmed.rfind(|c: char| c.is_ascii_whitespace()) {
        Some(p) => Some((&trimmed[..p], &trimmed[p + 1..])),
        None => Some(("", trimmed)),
    }
}

/// `sizes` 长度：绝对单位、字体相对单位（按默认字号）、视口单位与简单的 calc。
fn parse_length(raw: &str, env: Env) -> Option<f64> {
    let raw = raw.trim().to_ascii_lowercase();
    if let Some(inner) = raw.strip_prefix("calc(").and_then(|r| r.strip_suffix(')')) {
        return calc(inner, env);
    }
    if raw == "0" {
        return Some(0.);
    }
    let split = raw
        .find(|c: char| c.is_ascii_alphabetic() || c == '%')
        .unwrap_or(raw.len());
    let (num, unit) = raw.split_at(split);
    let n: f64 = num.parse().ok().filter(|n: &f64| n.is_finite())?;
    let [vw, vh] = env.viewport;
    let factor = match unit {
        "px" => 1.,
        "em" | "rem" => DEFAULT_FONT_SIZE,
        "ex" | "ch" => DEFAULT_FONT_SIZE / 2.,
        "vw" => vw / 100.,
        "vh" => vh / 100.,
        "vmin" => vw.min(vh) / 100.,
        "vmax" => vw.max(vh) / 100.,
        "in" => 96.,
        "cm" => 96. / 2.54,
        "mm" => 96. / 25.4,
        "q" => 96. / 101.6,
        "pt" => 96. / 72.,
        "pc" => 16.,
        _ => return None,
    };
    Some(n * factor)
}

/// calc 中的 `a ± b ± …` 与 `× / ÷` 数字因子，从左到右、乘除优先。
fn calc(inner: &str, env: Env) -> Option<f64> {
    let tokens: Vec<&str> = inner.split_ascii_whitespace().collect();
    let mut sum = 0.;
    let mut sign = 1.;
    let mut term: Option<f64> = None;
    let mut op = '*';
    for t in tokens {
        match t {
            "+" | "-" => {
                sum += sign * term?;
                term = None;
                sign = if t == "+" { 1. } else { -1. };
                op = '*';
            }
            "*" | "/" => op = t.chars().next()?,
            _ => {
                let v = parse_length(t, env).or_else(|| t.parse::<f64>().ok())?;
                term = Some(match (term, op) {
                    (None, _) => v,
                    (Some(a), '*') => a * v,
                    (Some(a), _) => a / v,
                });
            }
        }
    }
    Some(sum + sign * term?)
}

/// `<source media>`：媒体查询列表，逗号取并集。
fn media_matches(query: &str, env: Env) -> bool {
    let q = query.trim();
    if q.is_empty() || q.eq_ignore_ascii_case("all") {
        return true;
    }
    split_commas(q)
        .iter()
        .any(|part| media_query(part.trim(), env))
}

fn media_query(q: &str, env: Env) -> bool {
    let lower = q.to_ascii_lowercase();
    let mut rest = lower.as_str();
    let mut negate = false;
    if let Some(r) = rest.strip_prefix("not ") {
        negate = true;
        rest = r.trim_start();
    } else if let Some(r) = rest.strip_prefix("only ") {
        rest = r.trim_start();
    }
    let result = if rest.starts_with('(') {
        media_condition(rest, env)
    } else {
        let (ty, cond) = match rest.split_once(" and ") {
            Some((t, c)) => (t.trim(), Some(c)),
            None => (rest.trim(), None),
        };
        matches!(ty, "all" | "screen") && cond.is_none_or(|c| media_condition(c, env))
    };
    result != negate
}

/// 媒体条件：`(特性)`、`not`、`and`、`or` 组合。
fn media_condition(cond: &str, env: Env) -> bool {
    let lower = cond.trim().to_ascii_lowercase();
    let c = lower.as_str();
    if let Some(rest) = c.strip_prefix("not ") {
        return !media_condition(rest, env);
    }
    let parts = split_top_level_words(c);
    if parts.len() == 1 {
        let p = parts[0];
        let inner = p.strip_prefix('(').and_then(|s| s.strip_suffix(')'));
        return match inner {
            Some(inner)
                if inner.trim_start().starts_with('(')
                    || inner.contains(" and ")
                    || inner.contains(" or ")
                    || inner.trim_start().starts_with("not ") =>
            {
                media_condition(inner, env)
            }
            Some(inner) => media_feature(inner, env),
            None => false,
        };
    }
    // 交替的 条件 / 连接词。
    let mut result = media_condition(parts[0], env);
    let mut i = 1;
    while i + 1 < parts.len() {
        let rhs = media_condition(parts[i + 1], env);
        result = match parts[i] {
            "and" => result && rhs,
            "or" => result || rhs,
            _ => return false,
        };
        i += 2;
    }
    result
}

fn split_top_level_words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, None);
    for (i, c) in s.char_indices() {
        match c {
            '(' => {
                if depth == 0 && start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => depth -= 1,
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

/// 单个媒体特性：宽高、方向与分辨率（`resolution` / `-webkit-device-pixel-ratio`）。
fn media_feature(feature: &str, env: Env) -> bool {
    let [w, h] = env.viewport;
    let Some((name, value)) = feature.split_once(':') else {
        return matches!(feature.trim(), "color" | "width" | "height" | "resolution");
    };
    let (name, value) = (name.trim(), value.trim());
    let resolution = || -> Option<f64> {
        if let Some(n) = value
            .strip_suffix("dppx")
            .or_else(|| value.strip_suffix('x'))
        {
            n.trim().parse().ok()
        } else if let Some(n) = value.strip_suffix("dpi") {
            n.trim().parse::<f64>().ok().map(|v| v / 96.)
        } else if let Some(n) = value.strip_suffix("dpcm") {
            n.trim().parse::<f64>().ok().map(|v| v * 2.54 / 96.)
        } else {
            None
        }
    };
    let ratio = || value.parse::<f64>().ok();
    match name {
        "min-width" => parse_length(value, env).is_some_and(|v| w >= v),
        "max-width" => parse_length(value, env).is_some_and(|v| w <= v),
        "width" => parse_length(value, env).is_some_and(|v| w == v),
        "min-height" => parse_length(value, env).is_some_and(|v| h >= v),
        "max-height" => parse_length(value, env).is_some_and(|v| h <= v),
        "height" => parse_length(value, env).is_some_and(|v| h == v),
        "orientation" => match value {
            "portrait" => h >= w,
            "landscape" => w > h,
            _ => false,
        },
        "min-resolution" => resolution().is_some_and(|v| env.dpr >= v),
        "max-resolution" => resolution().is_some_and(|v| env.dpr <= v),
        "resolution" => resolution().is_some_and(|v| env.dpr == v),
        "-webkit-min-device-pixel-ratio" => ratio().is_some_and(|v| env.dpr >= v),
        "-webkit-max-device-pixel-ratio" => ratio().is_some_and(|v| env.dpr <= v),
        "-webkit-device-pixel-ratio" => ratio().is_some_and(|v| env.dpr == v),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV: Env = Env {
        dpr: 2.,
        viewport: [400., 800.],
    };

    #[test]
    fn parses_data_urls_with_commas_and_descriptors() {
        let c = parse_srcset(
            "data:image/png;base64,AA 1x, data:image/png;base64,BB 2x,data:image/gif;base64,CC,",
        );
        assert_eq!(c.len(), 3);
        assert_eq!(c[1].descriptor, Some(Descriptor::Density(2.)));
        assert_eq!(c[2].url, "data:image/gif;base64,CC");
        assert_eq!(c[2].descriptor, None);
        assert!(parse_srcset("a 1x 2x").is_empty());
        assert!(parse_srcset("a 0w").is_empty());
    }

    #[test]
    fn blink_selection_logic() {
        assert_eq!(selection_logic(&[1., 2., 3.], 2.), 1);
        // DPR 1.5：前一密度 1、后一密度 2，几何平均 1.414，取 2x。
        assert_eq!(selection_logic(&[1., 2.], 1.5), 1);
        // DPR 1.3 低于几何平均且大于 1，取 1x。
        assert_eq!(selection_logic(&[1., 2.], 1.3), 0);
        // DPR 不超过 1 时只要高于当前密度就取下一个。
        assert_eq!(selection_logic(&[0.5, 2.], 1.), 1);
        assert_eq!(selection_logic(&[1., 2.], 3.), 1);
    }

    #[test]
    fn sizes_and_media() {
        assert_eq!(
            source_size(Some("(max-width: 300px) 100px, 50vw"), ENV),
            200.
        );
        assert_eq!(
            source_size(Some("(min-width: 300px) calc(50vw - 10px), 10px"), ENV),
            190.
        );
        assert_eq!(source_size(Some("bad, 2em"), ENV), 32.);
        assert!(media_matches("(min-resolution: 2dppx)", ENV));
        assert!(!media_matches("(orientation: landscape)", ENV));
        assert!(media_matches("screen and (max-width: 500px)", ENV));
    }
}
