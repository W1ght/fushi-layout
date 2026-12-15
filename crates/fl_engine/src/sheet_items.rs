//! 样式表与本机用量统计共用的规则及声明切分。
/// 规则块内的一项。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Item<'t> {
    /// 声明（不含结尾分号）。
    Decl(&'t str),
    /// 无块的 at 规则（不含结尾分号）。
    Statement(&'t str),
    /// 带块的规则：前导与块内文本。
    Block(&'t str, &'t str),
}

/// 在 `text[from..]` 里找下一个顶层的 `;` 或 `{`（跳过字符串、括号；`stop_semicolon` 为假时
/// 只找 `{`）。`brace_in_value` 为真时 `{…}` 视为值的一部分（自定义属性值），只找 `;`。
fn scan(text: &str, from: usize, stop_semicolon: bool, brace_in_value: bool) -> (usize, u8) {
    let b = text.as_bytes();
    let mut i = from;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    while i < b.len() {
        let c = b[i];
        match c {
            b'\\' => {
                i += 2;
                continue;
            }
            b'"' | b'\'' => {
                i += 1;
                while i < b.len() && b[i] != c {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' if brace_in_value => brace += 1,
            b'}' if brace_in_value => {
                if brace == 0 {
                    // 块外多余的右花括号：当作值结束。
                    return (i, b';');
                }
                brace -= 1;
            }
            b'{' if paren == 0 && bracket == 0 => return (i, b'{'),
            b';' if stop_semicolon && paren == 0 && bracket == 0 && brace == 0 => return (i, b';'),
            _ => {}
        }
        i += 1;
    }
    (b.len(), 0)
}

/// 把规则块拆成若干项。`decls_allowed` 为假时（规则列表）非 at 规则一律读到 `{` 为止。
pub(super) fn items(text: &str, decls_allowed: bool) -> Vec<Item<'_>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b';') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        let rest = &text[start..];
        let custom = decls_allowed && rest.starts_with("--");
        let at = b[i] == b'@';
        let (end, stop) = scan(text, start, at || decls_allowed, custom);
        if stop == b'{' {
            let body_start = end + 1;
            let Some(len) = find_matching_brace(&text[body_start..]) else {
                // 未闭合的块：按 CSS 语法吞到文末。
                out.push(Item::Block(
                    text[start..end].trim(),
                    text[body_start..].trim(),
                ));
                break;
            };
            out.push(Item::Block(
                text[start..end].trim(),
                text[body_start..body_start + len].trim(),
            ));
            i = body_start + len + 1;
            continue;
        }
        let piece = text[start..end].trim();
        if at {
            out.push(Item::Statement(piece));
        } else if decls_allowed {
            out.push(Item::Decl(piece));
        }
        // 规则列表里不成规则的残片直接丢弃。
        i = end + 1;
    }
    out
}

/// at 规则名与其余前导：`@media screen` → `("media", "screen")`。
pub(super) fn at_name(prelude: &str) -> (String, &str) {
    let p = prelude.trim_start_matches('@');
    let end = p
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .unwrap_or(p.len());
    (p[..end].to_ascii_lowercase(), p[end..].trim())
}

pub(super) fn declaration_parts(text: &str) -> Option<(&str, &str, bool)> {
    let colon = find_top_level_byte(text, b':')?;
    let key = text[..colon].trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }
    let (val, important) = strip_important(text[colon + 1..].trim());
    let custom = key.starts_with("--");
    if val.is_empty() && !custom {
        return None;
    }
    Some((key, val.trim(), important))
}
pub(super) fn strip_important(raw: &str) -> (&str, bool) {
    let trimmed = raw.trim_end();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 9 && bytes[bytes.len() - 9..].eq_ignore_ascii_case(b"important") {
        let before = trimmed[..bytes.len() - 9].trim_end();
        if let Some(rest) = before.strip_suffix('!') {
            return (rest.trim_end(), true);
        }
    }
    (trimmed, false)
}

/// 在引号、圆括号、方括号外部查找目标 ASCII 字节的首次出现位置。
pub(super) fn find_top_level_byte(s: &str, target: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i: usize = 0;
    let mut paren: usize = 0;
    let mut bracket: usize = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if paren == 0 && bracket == 0 && b == target {
            return Some(i);
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_matching_brace(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth: usize = 1;
    let mut i: usize = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}
