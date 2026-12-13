//! CSS 选择器解析与匹配器（覆盖词典脚本与 jQuery Sizzle 核心子集）。
//!
//! 支持：标签、`*`、`#id`、`.class`、属性选择器（`[a]` / `=` / `~=` / `|=` / `^=` / `$=` / `*=`）、
//! 组合器（后代 ` `、直接子代 `>`、相邻兄弟 `+`、通用兄弟 `~`）、逗号列表，以及常用伪类
//! （`:first-child`、`:last-child`、`:only-child`、`:empty`、`:root`、`:nth-child(...)`、
//! `:not(...)`、`:checked`、`:disabled`、`:enabled`）。未实现的伪类（如 jQuery 扩展 `:visible`）
//! 一律报 SyntaxError（含出现在 `:not()` 内部时），交由 jQuery 回退到 Sizzle。
//!
//! 匹配是右到左、显式栈、失败状态记忆化的（见 [`MatchContext`]）：恶意选择器（如
//! `'q ' + 'div '.repeat(25) + 'p'` 配深层 DOM）不会触发指数回溯，超长选择器也不会耗尽 Rust 栈；
//! 剩余的多项式开销由中断轮询约束。

use std::collections::{HashMap, HashSet};

use crate::dom::{NodeId, NodeKind, ScriptDom};
use crate::interrupt::Poller;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    None,
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttrOp {
    Present,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Debug, Clone)]
struct AttrSelector {
    name: String,
    op: AttrOp,
    value: String,
    case_insensitive: bool,
}

#[derive(Debug, Clone)]
enum PseudoClass {
    Root,
    FirstChild,
    LastChild,
    OnlyChild,
    Empty,
    Checked,
    Disabled,
    Enabled,
    NthChild(i32, i32), // a*n + b
    /// `:not(...)` 的参数在解析期即编译，参数非法时整个选择器抛 SyntaxError。
    Not(Vec<ComplexSelector>),
}

#[derive(Debug, Clone, Default)]
struct CompoundSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<AttrSelector>,
    pseudos: Vec<PseudoClass>,
}

#[derive(Debug, Clone)]
struct ComplexSelector {
    parts: Vec<(Combinator, CompoundSelector)>,
}

/// CSS 选择器特异性 `(id 数, class/属性/伪类数, 类型数)`，按字典序比较。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Specificity(pub u32, pub u32, pub u32);

impl Specificity {
    /// 行内样式使用的最高特异性。
    pub const MAX: Specificity = Specificity(u32::MAX, u32::MAX, u32::MAX);

    fn add(self, other: Specificity) -> Specificity {
        Specificity(
            self.0.saturating_add(other.0),
            self.1.saturating_add(other.1),
            self.2.saturating_add(other.2),
        )
    }
}

/// `:not()` 允许的最大嵌套层数（防止恶意选择器递归耗尽调用栈）。
const MAX_SELECTOR_NESTING: usize = 32;

/// 已编译的逗号分隔选择器列表。
#[derive(Debug, Clone)]
pub struct SelectorList {
    selectors: Vec<ComplexSelector>,
}

impl SelectorList {
    /// 解析选择器列表；任一分量非法（含 `:not()` 内部）即返回错误。
    pub fn parse(selector_list: &str) -> Result<Self, String> {
        parse_selector_list(selector_list, 0).map(|selectors| Self { selectors })
    }

    /// 节点是否匹配列表中任一选择器。
    pub fn matches(&self, dom: &ScriptDom, node_id: NodeId) -> bool {
        self.matches_in(dom, node_id, &mut MatchContext::new())
    }

    /// 同 [`SelectorList::matches`]，在调用方提供的上下文里匹配（一次查询内复用记忆与轮询）。
    pub fn matches_in(&self, dom: &ScriptDom, node_id: NodeId, cx: &mut MatchContext) -> bool {
        self.selectors
            .iter()
            .any(|complex| matches_complex(dom, node_id, complex, cx))
    }

    /// 匹配的选择器中最高的特异性；不匹配返回 `None`。
    pub fn matching_specificity(&self, dom: &ScriptDom, node_id: NodeId) -> Option<Specificity> {
        self.matching_specificity_in(dom, node_id, &mut MatchContext::new())
    }

    /// 同 [`SelectorList::matching_specificity`]，在调用方提供的上下文里匹配。
    pub fn matching_specificity_in(
        &self,
        dom: &ScriptDom,
        node_id: NodeId,
        cx: &mut MatchContext,
    ) -> Option<Specificity> {
        self.selectors
            .iter()
            .filter(|complex| matches_complex(dom, node_id, complex, cx))
            .map(complex_specificity)
            .max()
    }
}

/// 判断节点 `node_id` 是否匹配逗号分隔的 CSS 选择器列表。
pub fn matches_selector_list(
    dom: &ScriptDom,
    node_id: NodeId,
    selector_list: &str,
) -> Result<bool, String> {
    Ok(SelectorList::parse(selector_list)?.matches(dom, node_id))
}

/// 选择器列表中与节点匹配的最高特异性（供 `getComputedStyle` 级联排序）。
pub fn matching_specificity(
    dom: &ScriptDom,
    node_id: NodeId,
    selector_list: &str,
) -> Result<Option<Specificity>, String> {
    Ok(SelectorList::parse(selector_list)?.matching_specificity(dom, node_id))
}

fn parse_selector_list(selector_list: &str, depth: usize) -> Result<Vec<ComplexSelector>, String> {
    if depth > MAX_SELECTOR_NESTING {
        return Err(format!("选择器嵌套过深：{selector_list}"));
    }
    let trimmed = selector_list.trim();
    if trimmed.is_empty() {
        return Err("空的 CSS 选择器".to_owned());
    }
    let mut out = Vec::new();
    for raw in split_top_level(trimmed, ',') {
        let s = raw.trim();
        if s.is_empty() {
            return Err(format!("无效 CSS 选择器：{selector_list}"));
        }
        out.push(parse_complex_selector(s, depth)?);
    }
    Ok(out)
}

fn complex_specificity(complex: &ComplexSelector) -> Specificity {
    complex
        .parts
        .iter()
        .fold(Specificity::default(), |acc, (_, comp)| {
            acc.add(compound_specificity(comp))
        })
}

fn compound_specificity(comp: &CompoundSelector) -> Specificity {
    let mut spec = Specificity(
        u32::from(comp.id.is_some()),
        (comp.classes.len() + comp.attrs.len()) as u32,
        u32::from(comp.tag.is_some()),
    );
    for pseudo in &comp.pseudos {
        spec = match pseudo {
            // `:not()` 的特异性取其参数中最高者（Selectors Level 4）。
            PseudoClass::Not(inner) => spec.add(
                inner
                    .iter()
                    .map(complex_specificity)
                    .max()
                    .unwrap_or_default(),
            ),
            _ => spec.add(Specificity(0, 1, 0)),
        };
    }
    spec
}

fn split_top_level(input: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut prev_escape = false;

    for (idx, ch) in input.char_indices() {
        if prev_escape {
            prev_escape = false;
            continue;
        }
        if ch == '\\' {
            prev_escape = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            c if c == sep && bracket_depth == 0 && paren_depth == 0 => {
                parts.push(&input[start..idx]);
                start = idx + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn parse_complex_selector(input: &str, depth: usize) -> Result<ComplexSelector, String> {
    let mut parts: Vec<(Combinator, CompoundSelector)> = Vec::new();
    let mut bytes = input.as_bytes();
    let mut s = input;
    let mut pending_comb = Combinator::None;

    while !s.is_empty() {
        let had_ws = s.starts_with(|c: char| c.is_ascii_whitespace());
        s = s.trim_start();
        if s.is_empty() {
            break;
        }
        bytes = s.as_bytes();
        let comb_char = match bytes[0] {
            b'>' => Some(Combinator::Child),
            b'+' => Some(Combinator::NextSibling),
            b'~' => Some(Combinator::SubsequentSibling),
            _ => None,
        };
        if let Some(c) = comb_char {
            if parts.is_empty() {
                return Err(format!("组合器前缺少选择器：{input}"));
            }
            pending_comb = c;
            s = s[1..].trim_start();
            continue;
        }
        if !parts.is_empty() && pending_comb == Combinator::None && had_ws {
            pending_comb = Combinator::Descendant;
        }

        let (compound, consumed) = parse_compound_selector(s, depth)?;
        if consumed == 0 {
            return Err(format!("无法解析选择器片段：{s}"));
        }
        parts.push((pending_comb, compound));
        pending_comb = Combinator::None;
        s = &s[consumed..];
    }

    if parts.is_empty() {
        return Err(format!("无效选择器：{input}"));
    }
    let _ = bytes;
    Ok(ComplexSelector { parts })
}

fn parse_compound_selector(input: &str, depth: usize) -> Result<(CompoundSelector, usize), String> {
    let mut comp = CompoundSelector::default();
    let mut i = 0usize;
    let bytes = input.as_bytes();

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() || matches!(b, b'>' | b'+' | b'~' | b',') {
            break;
        }
        match b {
            b'*' => {
                i += 1;
            }
            b'#' => {
                i += 1;
                let (ident, len) = read_ident(&input[i..]);
                if len == 0 {
                    return Err(format!("无效 #id 选择器：{input}"));
                }
                comp.id = Some(ident);
                i += len;
            }
            b'.' => {
                i += 1;
                let (ident, len) = read_ident(&input[i..]);
                if len == 0 {
                    return Err(format!("无效 .class 选择器：{input}"));
                }
                comp.classes.push(ident);
                i += len;
            }
            b'[' => {
                let (attr, len) = parse_attr_selector(&input[i..])?;
                comp.attrs.push(attr);
                i += len;
            }
            b':' => {
                let (pseudo_opt, len) = parse_pseudo(&input[i..], depth)?;
                if let Some(p) = pseudo_opt {
                    comp.pseudos.push(p);
                }
                i += len;
            }
            _ => {
                let (ident, len) = read_ident(&input[i..]);
                if len == 0 {
                    return Err(format!("非法选择器字符：{}", &input[i..]));
                }
                comp.tag = Some(ident.to_ascii_lowercase());
                i += len;
            }
        }
    }
    Ok((comp, i))
}

/// 读一个标识符（支持 `\\` 转义），返回 `(标识符, 消耗字节数)`。逐字符惰性读取，
/// 开销与标识符长度成正比（不随剩余输入长度增长）。
fn read_ident(s: &str) -> (String, usize) {
    let mut out = String::new();
    let mut i = 0usize;
    let mut chars = s.char_indices();
    while let Some((pos, ch)) = chars.next() {
        if ch == '\\' {
            if let Some((next_pos, next_ch)) = chars.next() {
                out.push(next_ch);
                i = next_pos + next_ch.len_utf8();
                continue;
            }
            break;
        }
        if ch.is_alphanumeric() || ch == '-' || ch == '_' || !ch.is_ascii() {
            out.push(ch);
            i = pos + ch.len_utf8();
        } else {
            break;
        }
    }
    (out, i)
}

fn parse_attr_selector(input: &str) -> Result<(AttrSelector, usize), String> {
    let mut close_idx = None;
    let mut quote: Option<char> = None;
    for (idx, ch) in input.char_indices().skip(1) {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == ']' {
            close_idx = Some(idx);
            break;
        }
    }
    let Some(end) = close_idx else {
        return Err(format!("属性选择器缺少 `]`：{input}"));
    };
    let inside = input[1..end].trim();
    let (name, rest) = split_attr_name(inside);
    if name.is_empty() {
        return Err(format!("属性选择器缺少属性名：{input}"));
    }
    let rest = rest.trim_start();
    if rest.is_empty() {
        return Ok((
            AttrSelector {
                name: name.to_ascii_lowercase(),
                op: AttrOp::Present,
                value: String::new(),
                case_insensitive: false,
            },
            end + 1,
        ));
    }

    let (op, after_op) = if let Some(r) = rest.strip_prefix("~=") {
        (AttrOp::Includes, r)
    } else if let Some(r) = rest.strip_prefix("|=") {
        (AttrOp::DashMatch, r)
    } else if let Some(r) = rest.strip_prefix("^=") {
        (AttrOp::Prefix, r)
    } else if let Some(r) = rest.strip_prefix("$=") {
        (AttrOp::Suffix, r)
    } else if let Some(r) = rest.strip_prefix("*=") {
        (AttrOp::Substring, r)
    } else if let Some(r) = rest.strip_prefix('=') {
        (AttrOp::Equals, r)
    } else {
        return Err(format!("不支持的属性选择器操作符：{inside}"));
    };

    let (val, ci) = parse_attr_value(after_op.trim());
    Ok((
        AttrSelector {
            name: name.to_ascii_lowercase(),
            op,
            value: val,
            case_insensitive: ci,
        },
        end + 1,
    ))
}

fn split_attr_name(s: &str) -> (&str, &str) {
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':'))
        .unwrap_or(s.len());
    (&s[..end], &s[end..])
}

fn parse_attr_value(raw: &str) -> (String, bool) {
    let mut s = raw;
    let mut ci = false;
    if let Some(first) = s.chars().next() {
        if first == '"' || first == '\'' {
            let after = &s[1..];
            if let Some(close) = after.find(first) {
                let val = after[..close].to_owned();
                let tail = after[close + 1..].trim();
                ci = tail.eq_ignore_ascii_case("i");
                return (val, ci);
            }
        }
    }
    if let Some(stripped) = s.strip_suffix(" i").or_else(|| s.strip_suffix(" I")) {
        s = stripped.trim();
        ci = true;
    }
    (s.to_owned(), ci)
}

fn parse_pseudo(input: &str, depth: usize) -> Result<(Option<PseudoClass>, usize), String> {
    // `::before` / `::after` 等伪元素不匹配任何真实 DOM 元素，向调用方报错使 jQuery 回退 Sizzle 或安全跳过。
    if input.starts_with("::") {
        return Err(format!("DOM 查询不支持伪元素：{input}"));
    }
    let after = &input[1..];
    let (name, name_len) = read_ident(after);
    if name_len == 0 {
        return Err(format!("无效伪类：{input}"));
    }
    let mut consumed = 1 + name_len;
    let lower = name.to_ascii_lowercase();

    let mut arg: Option<&str> = None;
    if input[consumed..].starts_with('(') {
        let mut paren_depth = 0usize;
        let mut close_rel = None;
        for (idx, ch) in input[consumed..].char_indices() {
            match ch {
                '(' => paren_depth += 1,
                ')' => {
                    paren_depth -= 1;
                    if paren_depth == 0 {
                        close_rel = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(cidx) = close_rel else {
            return Err(format!("伪类参数缺少 `)`：{input}"));
        };
        arg = Some(input[consumed + 1..consumed + cidx].trim());
        consumed += cidx + 1;
    }

    let pseudo = match lower.as_str() {
        "root" => PseudoClass::Root,
        "first-child" => PseudoClass::FirstChild,
        "last-child" => PseudoClass::LastChild,
        "only-child" => PseudoClass::OnlyChild,
        "empty" => PseudoClass::Empty,
        "checked" => PseudoClass::Checked,
        "disabled" => PseudoClass::Disabled,
        "enabled" => PseudoClass::Enabled,
        "nth-child" => {
            let (a, b) = parse_nth_expr(arg.unwrap_or(""))?;
            PseudoClass::NthChild(a, b)
        }
        "not" => PseudoClass::Not(parse_selector_list(arg.unwrap_or(""), depth + 1)?),
        _ => return Err(format!("未实现的 CSS 伪类：:{lower}")),
    };
    Ok((Some(pseudo), consumed))
}

fn parse_nth_expr(expr: &str) -> Result<(i32, i32), String> {
    let s = expr.trim().to_ascii_lowercase().replace(' ', "");
    if s == "odd" {
        return Ok((2, 1));
    }
    if s == "even" {
        return Ok((2, 0));
    }
    if let Ok(b) = s.parse::<i32>() {
        return Ok((0, b));
    }
    if let Some((a_part, b_part)) = s.split_once('n') {
        let a = match a_part {
            "" | "+" => 1,
            "-" => -1,
            other => other
                .parse::<i32>()
                .map_err(|_| format!("无效 nth-child 表达式：{expr}"))?,
        };
        let b = if b_part.is_empty() {
            0
        } else {
            b_part
                .parse::<i32>()
                .map_err(|_| format!("无效 nth-child 表达式：{expr}"))?
        };
        return Ok((a, b));
    }
    Err(format!("无效 nth-child 表达式：{expr}"))
}

/// 记忆表最多记录这么多个「(复杂选择器, 节点, 部分下标) 不匹配」状态（约十几 MiB）；
/// 满了以后不再新增（结果仍正确，只是可能重复计算），时间由中断轮询兜底。
const MAX_MEMO_ENTRIES: usize = 1 << 19;

/// 一次查询（`querySelectorAll`、一次样式级联等）内共享的匹配状态：
/// - 失败记忆：右到左匹配遇到后代 / 兄弟组合器要回溯，记住「节点 n 作为第 i 部分的主体时整段
///   前缀匹配失败」，同一状态不再重算，把无记忆回溯的指数复杂度压到「状态数 × 候选数」；
/// - 兄弟位置缓存：`:nth-child` / `+` / `~` 需要的元素序号按父节点一次算好；
/// - 中断轮询：每步计数，定期询问墙钟截止 / 宿主取消（[`crate::interrupt`]），中断后所有匹配
///   立即返回 `false`，调用方据 [`MatchContext::aborted`] 报错。
///
/// 只在 DOM 不变的一次查询内复用；DOM 变更后必须换新的上下文。
#[derive(Debug, Default)]
pub struct MatchContext {
    failed: HashSet<(usize, NodeId, usize)>,
    /// 子节点 → (在父节点 children 中的下标, 在元素兄弟中的下标)。
    positions: HashMap<NodeId, (usize, usize)>,
    /// 父节点 → 元素子节点个数（同时表示该父节点的位置已缓存）。
    element_counts: HashMap<NodeId, usize>,
    poll: Poller,
}

impl MatchContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否已被中断（墙钟超时 / 宿主取消）；中断后的匹配结果无效。
    pub fn aborted(&self) -> bool {
        self.poll.aborted()
    }

    fn tick(&mut self) -> bool {
        self.poll.tick()
    }

    /// 节点在父节点中的位置：`(父节点, children 下标, 元素兄弟下标, 元素兄弟总数)`。
    fn position(
        &mut self,
        dom: &ScriptDom,
        node_id: NodeId,
    ) -> Option<(NodeId, usize, usize, usize)> {
        let parent = dom.node(node_id)?.parent?;
        if !self.element_counts.contains_key(&parent) {
            let mut elems = 0usize;
            for (i, &c) in dom.node(parent)?.children.iter().enumerate() {
                self.positions.insert(c, (i, elems));
                if is_element(dom, c) {
                    elems += 1;
                }
            }
            self.element_counts.insert(parent, elems);
        }
        let &(pos, elem_pos) = self.positions.get(&node_id)?;
        let count = *self.element_counts.get(&parent)?;
        Some((parent, pos, elem_pos, count))
    }
}

fn is_element(dom: &ScriptDom, id: NodeId) -> bool {
    matches!(dom.nodes[id].kind, NodeKind::Element { .. })
}

/// 回溯时下一个候选节点的游标（对应 `parts[idx]` 前面的组合器）。
enum Cursor {
    /// `>`：父节点，只试一次。
    Parent(Option<NodeId>),
    /// 后代组合器：从父节点起依次向上。
    Ancestors(Option<NodeId>),
    /// `+`：紧邻的前一个元素兄弟，只试一次。
    PrevElement {
        parent: NodeId,
        pos: usize,
        done: bool,
    },
    /// `~`：前面所有元素兄弟，由近到远。
    PrevElements { parent: NodeId, pos: usize },
}

impl Cursor {
    fn start(dom: &ScriptDom, cx: &mut MatchContext, node_id: NodeId, comb: Combinator) -> Self {
        let parent = dom.node(node_id).and_then(|n| n.parent);
        match comb {
            Combinator::Child => Cursor::Parent(parent),
            Combinator::Descendant => Cursor::Ancestors(parent),
            Combinator::NextSibling | Combinator::SubsequentSibling => {
                match cx.position(dom, node_id) {
                    Some((parent, pos, _, _)) if comb == Combinator::NextSibling => {
                        Cursor::PrevElement {
                            parent,
                            pos,
                            done: false,
                        }
                    }
                    Some((parent, pos, _, _)) => Cursor::PrevElements { parent, pos },
                    None => Cursor::Parent(None),
                }
            }
            // 首部分之外不会出现「无组合器」；按无候选处理。
            Combinator::None => Cursor::Parent(None),
        }
    }

    fn next(&mut self, dom: &ScriptDom) -> Option<NodeId> {
        match self {
            Cursor::Parent(slot) => slot.take(),
            Cursor::Ancestors(cur) => {
                let id = (*cur)?;
                *cur = dom.node(id).and_then(|n| n.parent);
                Some(id)
            }
            Cursor::PrevElement { parent, pos, done } => {
                if *done {
                    return None;
                }
                *done = true;
                let siblings = &dom.node(*parent)?.children;
                siblings[..*pos]
                    .iter()
                    .rev()
                    .copied()
                    .find(|&c| is_element(dom, c))
            }
            Cursor::PrevElements { parent, pos } => {
                let siblings = &dom.node(*parent)?.children;
                while *pos > 0 {
                    *pos -= 1;
                    let c = siblings[*pos];
                    if is_element(dom, c) {
                        return Some(c);
                    }
                }
                None
            }
        }
    }
}

/// 一帧：`node` 已匹配 `parts[idx]` 的复合选择器，正在为 `parts[idx - 1]` 找候选。
struct Frame {
    node: NodeId,
    idx: usize,
    cursor: Cursor,
}

/// 右到左匹配复杂选择器（显式栈，深度与选择器长度无关；失败状态记忆化）。
fn matches_complex(
    dom: &ScriptDom,
    node_id: NodeId,
    sel: &ComplexSelector,
    cx: &mut MatchContext,
) -> bool {
    let parts = &sel.parts;
    let last = parts.len() - 1;
    if !matches_compound(dom, node_id, &parts[last].1, cx) {
        return false;
    }
    if last == 0 || parts[last].0 == Combinator::None {
        return true;
    }
    // 同一次查询里每个复杂选择器的地址稳定，用作记忆键的一部分。
    let key = parts.as_ptr() as usize;
    let cursor = Cursor::start(dom, cx, node_id, parts[last].0);
    let mut stack = vec![Frame {
        node: node_id,
        idx: last,
        cursor,
    }];
    while let Some(top) = stack.last_mut() {
        if cx.tick() {
            return false;
        }
        let want = top.idx - 1;
        let Some(cand) = top.cursor.next(dom) else {
            // 该帧所有候选都失败：记住，回到上一帧试下一个候选。
            let Some(done) = stack.pop() else {
                break;
            };
            if cx.failed.len() < MAX_MEMO_ENTRIES {
                cx.failed.insert((key, done.node, done.idx));
            }
            continue;
        };
        if cx.failed.contains(&(key, cand, want)) {
            continue;
        }
        if !matches_compound(dom, cand, &parts[want].1, cx) {
            continue;
        }
        if want == 0 || parts[want].0 == Combinator::None {
            return true;
        }
        let cursor = Cursor::start(dom, cx, cand, parts[want].0);
        stack.push(Frame {
            node: cand,
            idx: want,
            cursor,
        });
    }
    false
}

fn matches_compound(
    dom: &ScriptDom,
    node_id: NodeId,
    comp: &CompoundSelector,
    cx: &mut MatchContext,
) -> bool {
    let Some(NodeKind::Element { tag, attrs }) = dom.node(node_id).map(|n| &n.kind) else {
        return false;
    };
    if let Some(ref want_tag) = comp.tag {
        if tag != want_tag {
            return false;
        }
    }
    if let Some(ref want_id) = comp.id {
        if attrs.get("id") != Some(want_id.as_str()) {
            return false;
        }
    }
    if !comp.classes.is_empty() {
        let actual = attrs.get("class").unwrap_or("");
        for want_cls in &comp.classes {
            if cx.tick() {
                return false;
            }
            if !actual.split_ascii_whitespace().any(|c| c == want_cls) {
                return false;
            }
        }
    }
    for attr in &comp.attrs {
        if cx.tick() {
            return false;
        }
        if !matches_attr(attrs.get(&attr.name), attr) {
            return false;
        }
    }
    for pseudo in &comp.pseudos {
        if cx.tick() {
            return false;
        }
        if !matches_pseudo(dom, node_id, pseudo, cx) {
            return false;
        }
    }
    true
}

fn matches_attr(actual: Option<&str>, sel: &AttrSelector) -> bool {
    let Some(raw) = actual else {
        return false;
    };
    if sel.op == AttrOp::Present {
        return true;
    }
    let a = if sel.case_insensitive {
        raw.to_ascii_lowercase()
    } else {
        raw.to_owned()
    };
    let b = if sel.case_insensitive {
        sel.value.to_ascii_lowercase()
    } else {
        sel.value.clone()
    };
    match sel.op {
        AttrOp::Present => true,
        AttrOp::Equals => a == b,
        AttrOp::Includes => !b.is_empty() && a.split_ascii_whitespace().any(|tok| tok == b),
        AttrOp::DashMatch => a == b || (a.starts_with(&b) && a[b.len()..].starts_with('-')),
        AttrOp::Prefix => !b.is_empty() && a.starts_with(&b),
        AttrOp::Suffix => !b.is_empty() && a.ends_with(&b),
        AttrOp::Substring => !b.is_empty() && a.contains(&b),
    }
}

fn matches_pseudo(
    dom: &ScriptDom,
    node_id: NodeId,
    pseudo: &PseudoClass,
    cx: &mut MatchContext,
) -> bool {
    match pseudo {
        PseudoClass::Root => dom.document_element() == Some(node_id),
        PseudoClass::FirstChild => {
            element_child_index(dom, node_id, cx).is_some_and(|(i, _)| i == 1)
        }
        PseudoClass::LastChild => {
            element_child_index(dom, node_id, cx).is_some_and(|(i, len)| i == len)
        }
        PseudoClass::OnlyChild => {
            element_child_index(dom, node_id, cx).is_some_and(|(i, len)| i == 1 && len == 1)
        }
        PseudoClass::Empty => dom.node(node_id).is_some_and(|n| {
            n.children.iter().all(|&c| match &dom.nodes[c].kind {
                NodeKind::Comment(_) => true,
                NodeKind::Text(s) => s.is_empty(),
                _ => false,
            })
        }),
        PseudoClass::Checked => {
            dom.has_attr(node_id, "checked") || dom.has_attr(node_id, "selected")
        }
        PseudoClass::Disabled => dom.has_attr(node_id, "disabled"),
        PseudoClass::Enabled => !dom.has_attr(node_id, "disabled"),
        PseudoClass::NthChild(a, b) => {
            element_child_index(dom, node_id, cx).is_some_and(|(i, _)| {
                let idx = i as i32;
                if *a == 0 {
                    idx == *b
                } else {
                    let diff = idx - *b;
                    diff % *a == 0 && diff / *a >= 0
                }
            })
        }
        PseudoClass::Not(inner) => !inner
            .iter()
            .any(|complex| matches_complex(dom, node_id, complex, cx)),
    }
}

/// 元素在元素兄弟中的 1 起序号与元素兄弟总数（按父节点缓存，不再每次重建兄弟列表）。
fn element_child_index(
    dom: &ScriptDom,
    node_id: NodeId,
    cx: &mut MatchContext,
) -> Option<(usize, usize)> {
    let (_, _, elem_pos, count) = cx.position(dom, node_id)?;
    Some((elem_pos + 1, count))
}
