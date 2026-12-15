//! 脚本 DOM 的选择器匹配器（解析与元素谓词来自共用的 `fl_selectors`，与样式侧同一套）。
//!
//! 只有标准 CSS 一种方言：[`SelectorList::parse`] 供 `querySelector(All)` / `matches` / `closest`
//! 与 `getComputedStyle` 的样式表规则使用，合法性与 Chrome 158 一致——Selectors 4 的标准伪类
//! （`:is` / `:where` / `:has` / `:nth-child(An+B of S)` / `:lang` / `:dir` / `:link` / `:hover` ...）
//! 都能解析；jQuery 扩展伪类（`:visible`、`:eq()` 等）与 `[a!=v]` 是 SyntaxError，jQuery 正是靠
//! 这个错误回退到它自带的 JS 版 Sizzle（与 Chrome 的路径一致）。带伪元素的选择器（`p::before`）
//! 合法，但永不匹配真实元素。
//!
//! 匹配是右到左、显式栈、失败状态记忆化的（见 [`MatchContext`]）：恶意选择器（如
//! `'q ' + 'div '.repeat(25) + 'p'` 配深层 DOM）不会触发指数回溯，超长选择器也不会耗尽 Rust 栈；
//! 剩余的多项式开销由中断轮询约束。递归只发生在函数式伪类的参数里，层数受解析器的嵌套上限约束。

use std::collections::{HashMap, HashSet};

use fl_selectors::tree as st;
use fl_selectors::{
    parse_selector_list, Combinator, Complex, Compound, NthKind, ParseOptions, PseudoClass,
};

pub use fl_selectors::Specificity;

use crate::dom::{NodeId, NodeKind, ScriptDom};
use crate::interrupt::Poller;

/// 行内样式使用的最高特异性（高于任何选择器）。
pub const INLINE_SPECIFICITY: Specificity = Specificity(u32::MAX, u32::MAX, u32::MAX);

/// 已编译的逗号分隔选择器列表。
#[derive(Debug, Clone)]
pub struct SelectorList {
    selectors: Vec<Complex>,
}

impl SelectorList {
    /// 按标准 CSS（Chrome 158）解析选择器列表；任一分量非法（含 `:not()` 内部）即返回错误。
    pub fn parse(selector_list: &str) -> Result<Self, String> {
        parse_selector_list(selector_list, &ParseOptions::default())
            .map(|selectors| Self { selectors })
            .map_err(|e| e.to_string())
    }

    /// 解析得到的复杂选择器。
    pub fn selectors(&self) -> &[Complex] {
        &self.selectors
    }

    /// 节点是否匹配列表中任一选择器（`Element.matches` 语义：`:scope` 是节点自身）。
    pub fn matches(&self, dom: &ScriptDom, node_id: NodeId) -> bool {
        self.matches_in(dom, node_id, &mut MatchContext::with_scope(node_id))
    }

    /// 同 [`SelectorList::matches`]，在调用方提供的上下文里匹配（一次查询内复用记忆与轮询；
    /// `:scope` 取上下文的作用域，见 [`MatchContext::with_scope`]）。
    pub fn matches_in(&self, dom: &ScriptDom, node_id: NodeId, cx: &mut MatchContext) -> bool {
        self.selectors
            .iter()
            .any(|complex| match_complex(dom, node_id, complex, cx))
    }

    /// 匹配的选择器中最高的特异性；不匹配返回 `None`（样式表语义：`:scope` 等同 `:root`）。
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
            .filter(|complex| match_complex(dom, node_id, complex, cx))
            .map(|complex| complex.specificity)
            .max()
    }
}

/// 判断节点 `node_id` 是否匹配逗号分隔的 CSS 选择器列表（`Element.matches`）。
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

/// 记忆表最多记录这么多个「(复杂选择器, 锚点, 节点, 部分下标) 不匹配」状态（约十几 MiB）；
/// 满了以后不再新增（结果仍正确，只是可能重复计算），时间由中断轮询兜底。
const MAX_MEMO_ENTRIES: usize = 1 << 19;

/// 节点在父节点子列表里的位置（按父节点一次算好）。
#[derive(Debug, Clone, Copy)]
struct SibPos {
    /// 在 `children` 中的下标。
    index: usize,
    /// 在元素兄弟中的 0 起下标。
    elem: usize,
    /// 元素兄弟总数。
    elem_total: usize,
    /// 在同类型元素兄弟中的 0 起下标。
    of_type: usize,
    /// 同类型元素兄弟总数。
    type_total: usize,
}

/// 一次查询（`querySelectorAll`、一次样式级联等）内共享的匹配状态：
/// - 失败记忆：右到左匹配遇到后代 / 兄弟组合器要回溯，记住「节点 n 作为第 i 部分的主体时整段
///   前缀匹配失败」，同一状态不再重算，把无记忆回溯的指数复杂度压到「状态数 × 候选数」；
/// - 兄弟位置缓存：`:nth-*` / `+` / `~` 需要的序号按父节点一次算好；`:has()` 与 `of S` 的结果也缓存；
/// - 中断轮询：每步计数，定期询问墙钟截止 / 宿主取消（[`crate::interrupt`]），中断后所有匹配
///   立即返回 `false`，调用方据 [`MatchContext::aborted`] 报错；
/// - `:scope`：查询的作用域节点（`querySelectorAll` 调用者、`matches` 的元素自身）；没有作用域时
///   （样式表）等同 `:root`。
///
/// 只在 DOM 不变的一次查询内复用；DOM 变更后必须换新的上下文。
#[derive(Debug, Default)]
pub struct MatchContext {
    failed: HashSet<(usize, usize, NodeId, usize)>,
    positions: HashMap<NodeId, SibPos>,
    /// 已扫描过子列表的父节点。
    scanned: HashSet<NodeId>,
    /// `(:has() 参数列表地址, 锚点)` → 结果。
    has_cache: HashMap<(usize, NodeId), bool>,
    /// `(of S 列表地址, 父节点)` → 满足 `S` 的元素兄弟（树序）。
    nth_of_cache: HashMap<(usize, NodeId), Vec<NodeId>>,
    scope: Option<NodeId>,
    poll: Poller,
}

impl MatchContext {
    /// 没有作用域的上下文（样式表语义：`:scope` 等同 `:root`）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 以 `scope` 为 `:scope` 的上下文（`querySelectorAll` 的调用节点、`matches` 的元素）。
    pub fn with_scope(scope: NodeId) -> Self {
        Self {
            scope: Some(scope),
            ..Self::default()
        }
    }

    /// 是否已被中断（墙钟超时 / 宿主取消）；中断后的匹配结果无效。
    pub fn aborted(&self) -> bool {
        self.poll.aborted()
    }

    fn tick(&mut self) -> bool {
        self.poll.tick()
    }

    /// 节点在父节点中的位置。
    fn position(&mut self, dom: &ScriptDom, node_id: NodeId) -> Option<(NodeId, SibPos)> {
        let parent = dom.node(node_id)?.parent?;
        if !self.scanned.contains(&parent) {
            let children = &dom.node(parent)?.children;
            let mut type_counts: HashMap<&str, usize> = HashMap::new();
            let mut elems = 0usize;
            let mut pending: Vec<(NodeId, usize, usize, Option<&str>, usize)> =
                Vec::with_capacity(children.len());
            for (i, &c) in children.iter().enumerate() {
                match dom.tag_name(c) {
                    Some(tag) => {
                        let t = type_counts.entry(tag).or_insert(0);
                        pending.push((c, i, elems, Some(tag), *t));
                        *t += 1;
                        elems += 1;
                    }
                    None => pending.push((c, i, elems, None, 0)),
                }
            }
            for (c, index, elem, tag, of_type) in pending {
                let type_total = tag.and_then(|t| type_counts.get(t).copied()).unwrap_or(0);
                self.positions.insert(
                    c,
                    SibPos {
                        index,
                        elem,
                        elem_total: elems,
                        of_type,
                        type_total,
                    },
                );
            }
            self.scanned.insert(parent);
        }
        let pos = *self.positions.get(&node_id)?;
        Some((parent, pos))
    }
}

fn is_element(dom: &ScriptDom, id: NodeId) -> bool {
    matches!(
        dom.node(id).map(|n| &n.kind),
        Some(NodeKind::Element { .. })
    )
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
                    Some((parent, pos)) if comb == Combinator::NextSibling => Cursor::PrevElement {
                        parent,
                        pos: pos.index,
                        done: false,
                    },
                    Some((parent, pos)) => Cursor::PrevElements {
                        parent,
                        pos: pos.index,
                    },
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

/// 普通（非相对）复杂选择器匹配；伪元素选择器永不匹配元素，首部分带组合器时相对于 `:scope`。
fn match_complex(dom: &ScriptDom, node: NodeId, complex: &Complex, cx: &mut MatchContext) -> bool {
    if complex.pseudo_element.is_some() {
        return false;
    }
    match_parts(dom, node, &complex.parts, None, cx)
}

/// 右到左匹配复合选择器链（显式栈，深度与选择器长度无关；失败状态记忆化）。
///
/// `lead`：`(组合器, 锚点)`——首部分必须经该组合器与锚点相连（`:has()` 的相对选择器）。`None`
/// 且首部分带组合器时以 `:scope` 为锚点。
///
/// 记忆键是 `(parts 起始地址, 锚点, 节点, 下标)`：状态「节点匹配了 `parts[i]`、但前缀 `parts[..i]`
/// 找不到合法链」只取决于前缀与锚点。
fn match_parts(
    dom: &ScriptDom,
    node: NodeId,
    parts: &[(Combinator, Compound)],
    lead: Option<(Combinator, NodeId)>,
    cx: &mut MatchContext,
) -> bool {
    let Some(end) = parts.len().checked_sub(1) else {
        return false;
    };
    if !matches_compound(dom, node, &parts[end].1, cx) {
        return false;
    }
    let lead = match lead {
        Some(l) => Some(l),
        None if parts[0].0 != Combinator::None => match cx.scope {
            Some(s) => Some((parts[0].0, s)),
            None => return false,
        },
        None => None,
    };
    if end == 0 {
        return lead_ok(dom, node, lead, cx);
    }
    let key = (parts.as_ptr() as usize, lead.map_or(usize::MAX, |(_, a)| a));
    let cursor = Cursor::start(dom, cx, node, parts[end].0);
    let mut stack = vec![Frame {
        node,
        idx: end,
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
                cx.failed.insert((key.0, key.1, done.node, done.idx));
            }
            continue;
        };
        let state = (key.0, key.1, cand, want);
        if cx.failed.contains(&state) {
            continue;
        }
        if !matches_compound(dom, cand, &parts[want].1, cx) {
            continue;
        }
        if want == 0 {
            if lead_ok(dom, cand, lead, cx) {
                return true;
            }
            if cx.failed.len() < MAX_MEMO_ENTRIES {
                cx.failed.insert(state);
            }
            continue;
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

/// 首部分的节点 `node` 是否经组合器与锚点相连。
fn lead_ok(
    dom: &ScriptDom,
    node: NodeId,
    lead: Option<(Combinator, NodeId)>,
    cx: &mut MatchContext,
) -> bool {
    let Some((comb, anchor)) = lead else {
        return true;
    };
    let mut cursor = Cursor::start(dom, cx, node, comb);
    while let Some(c) = cursor.next(dom) {
        if c == anchor {
            return true;
        }
        if cx.tick() {
            return false;
        }
    }
    false
}

/// 复合选择器只由 `:scope` 构成（非元素的文档 / 片段作用域只能这样被匹配）。
fn is_scope_only(c: &Compound) -> bool {
    c.tag.is_none()
        && !c.no_namespace
        && c.ids.is_empty()
        && c.classes.is_empty()
        && c.attrs.is_empty()
        && !c.pseudos.is_empty()
        && c.pseudos.iter().all(|p| match p {
            PseudoClass::Scope => true,
            PseudoClass::Where(l) | PseudoClass::Is(l) => l.iter().any(|s| {
                s.parts.len() == 1 && s.pseudo_element.is_none() && is_scope_only(&s.parts[0].1)
            }),
            _ => false,
        })
}

fn matches_compound(
    dom: &ScriptDom,
    node_id: NodeId,
    comp: &Compound,
    cx: &mut MatchContext,
) -> bool {
    if cx.tick() {
        return false;
    }
    if !is_element(dom, node_id) {
        // `document.querySelectorAll(':scope > html')`：作用域是文档 / 片段时，`:scope` 匹配它。
        return cx.scope == Some(node_id) && is_scope_only(comp);
    }
    // ScriptDom 不记录怪异模式，id / class 一律按大小写敏感比较。
    if !st::compound_basics_match(dom, node_id, comp, false) {
        return false;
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

/// `:root`：父节点是文档的元素。
fn is_root(dom: &ScriptDom, node_id: NodeId) -> bool {
    dom.node(node_id)
        .and_then(|n| n.parent)
        .and_then(|p| dom.node(p))
        .is_some_and(|p| matches!(p.kind, NodeKind::Document))
}

fn matches_pseudo(
    dom: &ScriptDom,
    node_id: NodeId,
    pseudo: &PseudoClass,
    cx: &mut MatchContext,
) -> bool {
    use PseudoClass as P;
    match pseudo {
        P::Root => is_root(dom, node_id),
        P::Scope => match cx.scope {
            Some(s) => s == node_id,
            None => is_root(dom, node_id),
        },
        P::Is(list) | P::Where(list) => list.iter().any(|c| match_complex(dom, node_id, c, cx)),
        P::Not(list) => !list.iter().any(|c| match_complex(dom, node_id, c, cx)),
        P::Has(list) => has_matches(dom, node_id, list, cx),
        P::Nth {
            kind,
            nth,
            of: Some(list),
        } => nth_of_matches(dom, node_id, *kind, *nth, list, cx),
        P::FirstChild
        | P::LastChild
        | P::OnlyChild
        | P::FirstOfType
        | P::LastOfType
        | P::OnlyOfType
        | P::Nth { .. } => structural_cached(dom, node_id, pseudo, cx),
        P::Empty => st::is_empty(dom, node_id),
        // 静态 DOM 没有焦点与 URL 片段状态。
        P::Focus | P::FocusVisible | P::Target => false,
        _ => st::element_state(dom, node_id, pseudo).unwrap_or(false),
    }
}

/// 结构伪类（不带 `of S`），用按父节点缓存的序号，避免每次重建兄弟列表。
fn structural_cached(
    dom: &ScriptDom,
    node_id: NodeId,
    pseudo: &PseudoClass,
    cx: &mut MatchContext,
) -> bool {
    use PseudoClass as P;
    let Some((_, pos)) = cx.position(dom, node_id) else {
        return false;
    };
    let child_first = pos.elem as i64 + 1;
    let child_last = (pos.elem_total - pos.elem) as i64;
    let type_first = pos.of_type as i64 + 1;
    let type_last = (pos.type_total - pos.of_type) as i64;
    match pseudo {
        P::FirstChild => child_first == 1,
        P::LastChild => child_last == 1,
        P::OnlyChild => pos.elem_total == 1,
        P::FirstOfType => type_first == 1,
        P::LastOfType => type_last == 1,
        P::OnlyOfType => pos.type_total == 1,
        P::Nth { kind, nth, .. } => nth.matches(match kind {
            NthKind::Child => child_first,
            NthKind::LastChild => child_last,
            NthKind::OfType => type_first,
            NthKind::LastOfType => type_last,
        }),
        _ => false,
    }
}

/// `:nth-child(An+B of S)` / `:nth-last-child(An+B of S)`。
fn nth_of_matches(
    dom: &ScriptDom,
    node_id: NodeId,
    kind: NthKind,
    nth: fl_selectors::Nth,
    list: &[Complex],
    cx: &mut MatchContext,
) -> bool {
    if !list.iter().any(|c| match_complex(dom, node_id, c, cx)) {
        return false;
    }
    let Some(parent) = dom.node(node_id).and_then(|n| n.parent) else {
        return false;
    };
    let key = (list.as_ptr() as usize, parent);
    if !cx.nth_of_cache.contains_key(&key) {
        let Some(p) = dom.node(parent) else {
            return false;
        };
        let mut matched = Vec::new();
        for &c in &p.children {
            if cx.tick() {
                return false;
            }
            if is_element(dom, c) && list.iter().any(|s| match_complex(dom, c, s, cx)) {
                matched.push(c);
            }
        }
        cx.nth_of_cache.insert(key, matched);
    }
    let Some(matched) = cx.nth_of_cache.get(&key) else {
        return false;
    };
    let Some(pos) = matched.iter().position(|&c| c == node_id) else {
        return false;
    };
    let idx = if matches!(kind, NthKind::LastChild | NthKind::LastOfType) {
        matched.len() - pos
    } else {
        pos + 1
    };
    nth.matches(idx as i64)
}

/// `:has(相对选择器列表)`：从锚点向下 / 向后找满足任一相对选择器的元素（结果按锚点缓存）。
fn has_matches(dom: &ScriptDom, anchor: NodeId, list: &[Complex], cx: &mut MatchContext) -> bool {
    let key = (list.as_ptr() as usize, anchor);
    if let Some(&v) = cx.has_cache.get(&key) {
        return v;
    }
    let mut hit = false;
    for rel in list {
        if relative_exists(dom, &rel.parts, anchor, cx) {
            hit = true;
            break;
        }
    }
    if cx.aborted() {
        return false;
    }
    cx.has_cache.insert(key, hit);
    hit
}

// ---------------------------------------------------------------- `:has()` 的查找

/// `root` 的后代元素（先序，显式栈；被中断时提前结束）。
fn descendant_elements(
    dom: &ScriptDom,
    root: NodeId,
    cx: &mut MatchContext,
    out: &mut Vec<NodeId>,
) {
    let Some(node) = dom.node(root) else {
        return;
    };
    let mut stack: Vec<NodeId> = node.children.iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        if cx.tick() {
            return;
        }
        if is_element(dom, id) {
            out.push(id);
        }
        if let Some(n) = dom.node(id) {
            stack.extend(n.children.iter().rev());
        }
    }
}

/// 以 `ctx` 为锚点、首部分组合器为 `parts[0].0` 时可能匹配的候选元素（树序）。
fn candidate_domain(
    dom: &ScriptDom,
    ctx: NodeId,
    parts: &[(Combinator, Compound)],
    cx: &mut MatchContext,
) -> Vec<NodeId> {
    let mut out = Vec::new();
    match parts.first().map(|(c, _)| *c) {
        Some(Combinator::NextSibling) | Some(Combinator::SubsequentSibling) => {
            let deep = parts[1..]
                .iter()
                .any(|(c, _)| matches!(c, Combinator::Descendant | Combinator::Child));
            let only_next = parts.len() == 1 && parts[0].0 == Combinator::NextSibling;
            let Some((parent, pos)) = cx.position(dom, ctx) else {
                return out;
            };
            let Some(p) = dom.node(parent) else {
                return out;
            };
            for &s in &p.children[pos.index + 1..] {
                if !is_element(dom, s) {
                    continue;
                }
                out.push(s);
                if deep {
                    descendant_elements(dom, s, cx, &mut out);
                }
                if only_next || cx.aborted() {
                    break;
                }
            }
        }
        _ => descendant_elements(dom, ctx, cx, &mut out),
    }
    out
}

/// 以 `anchor` 为锚点查找满足相对选择器 `parts`（首部分带组合器）的元素，找到一个即返回 `true`。
fn relative_exists(
    dom: &ScriptDom,
    parts: &[(Combinator, Compound)],
    anchor: NodeId,
    cx: &mut MatchContext,
) -> bool {
    let Some(&(lead_comb, _)) = parts.first() else {
        return false;
    };
    let lead = (lead_comb != Combinator::None).then_some((lead_comb, anchor));
    for cand in candidate_domain(dom, anchor, parts, cx) {
        if cx.aborted() {
            return false;
        }
        if match_parts(dom, cand, parts, lead, cx) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(html: &str) -> ScriptDom {
        ScriptDom::parse_document(html)
    }

    /// 按 Css 方言在整篇文档查询，返回匹配元素的 `id` 属性（无 id 记 `tag`）。
    fn qsa(dom: &ScriptDom, sel: &str) -> Result<Vec<String>, String> {
        dom.query_selector_all(dom.document, sel)
            .map(|ids| ids.iter().map(|&n| label(dom, n)).collect())
    }

    fn label(dom: &ScriptDom, n: NodeId) -> String {
        dom.attr(n, "id")
            .map(str::to_owned)
            .unwrap_or_else(|| dom.tag_name(n).unwrap_or("?").to_owned())
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    const PAGE: &str = r##"<!DOCTYPE html><html lang="en"><head><style>.gone{display:none}</style></head><body>
<h1 id="h">T</h1>
<ul id="list"><li id="l1" class="x">one</li><li id="l2">two <b id="b2">bold</b></li><li id="l3" class="x gone">three</li><li id="l4">four</li></ul>
<p id="p1" dir="rtl">x</p><p id="p2" lang="de-CH">y</p><span id="s1"></span>
<a id="a1" href="#t">link</a><a id="a2">anchor</a>
<form id="f"><input id="i1"><input id="i2" type="checkbox" checked><input id="i3" type="TEXT" data-k="ABC">
<button id="bt">go</button><input id="i4" type="button"><select id="sel"><option id="o1">a</option><option id="o2">b</option></select><textarea id="ta"></textarea></form>
<div id="hid" style="display:none"><em id="e1">in hidden</em></div>
</body></html>"##;

    #[test]
    fn standard_pseudo_classes_parse_and_match_like_chrome() {
        let dom = doc(PAGE);
        assert_eq!(qsa(&dom, ":is(h1, #p1)").unwrap(), ids(&["h", "p1"]));
        assert_eq!(qsa(&dom, "li:where(.x)").unwrap(), ids(&["l1", "l3"]));
        assert_eq!(qsa(&dom, "li:has(> b)").unwrap(), ids(&["l2"]));
        assert_eq!(qsa(&dom, "ul:has(+ p)").unwrap(), ids(&["list"]));
        assert_eq!(qsa(&dom, "p:nth-of-type(2)").unwrap(), ids(&["p2"]));
        assert_eq!(qsa(&dom, "li:nth-child(2 of .x)").unwrap(), ids(&["l3"]));
        assert_eq!(qsa(&dom, "li:nth-last-child(1)").unwrap(), ids(&["l4"]));
        assert_eq!(qsa(&dom, "p:lang(de)").unwrap(), ids(&["p2"]));
        assert_eq!(qsa(&dom, "h1:lang(en)").unwrap(), ids(&["h"]));
        assert_eq!(qsa(&dom, "p:dir(rtl)").unwrap(), ids(&["p1"]));
        assert_eq!(qsa(&dom, "span:only-of-type").unwrap(), ids(&["s1"]));
        assert_eq!(qsa(&dom, "a:link").unwrap(), ids(&["a1"]));
        assert_eq!(qsa(&dom, "a:any-link").unwrap(), ids(&["a1"]));
        assert_eq!(qsa(&dom, "li:hover").unwrap(), ids(&[]));
        assert_eq!(qsa(&dom, "li:not(:hover)").unwrap().len(), 4);
        assert_eq!(qsa(&dom, "option:checked").unwrap(), ids(&["o1"]));
        assert_eq!(qsa(&dom, "input:enabled").unwrap().len(), 4);
        assert_eq!(qsa(&dom, ":root").unwrap(), ids(&["html"]));
        // 伪元素合法但不匹配（Chrome 的 qSA 不抛错）。
        assert_eq!(qsa(&dom, "p::before").unwrap(), ids(&[]));
        assert_eq!(qsa(&dom, "li::marker, h1").unwrap(), ids(&["h"]));
        // jQuery 扩展在 Css 方言里是 SyntaxError。
        assert!(qsa(&dom, "li:visible").is_err());
        assert!(qsa(&dom, "li:not(:visible)").is_err());
        assert!(qsa(&dom, "li:eq(0)").is_err());
        assert!(qsa(&dom, "[id!=l1]").is_err());
        assert!(qsa(&dom, "> li").is_err());
    }

    #[test]
    fn scope_is_the_query_root() {
        let dom = doc(PAGE);
        let list = dom.get_element_by_id(dom.document, "list").unwrap();
        let got: Vec<String> = dom
            .query_selector_all(list, ":scope > li.x")
            .unwrap()
            .iter()
            .map(|&n| label(&dom, n))
            .collect();
        assert_eq!(got, ids(&["l1", "l3"]));
        // 文档作为作用域：`:scope > html`。
        assert_eq!(qsa(&dom, ":scope > html").unwrap(), ids(&["html"]));
        // `matches` 的 `:scope` 是元素自身。
        assert!(matches_selector_list(&dom, list, ":scope").unwrap());
        let l1 = dom.get_element_by_id(dom.document, "l1").unwrap();
        assert!(!matches_selector_list(&dom, l1, ":scope > li").unwrap());
        assert!(matches_selector_list(&dom, l1, "ul > li:first-child").unwrap());
    }

    #[test]
    fn attribute_case_flags() {
        let dom = doc(PAGE);
        assert_eq!(qsa(&dom, "[data-k='abc' i]").unwrap(), ids(&["i3"]));
        assert_eq!(qsa(&dom, "[data-k='abc']").unwrap(), ids(&[]));
        assert_eq!(qsa(&dom, "[data-k='ABC' s]").unwrap(), ids(&["i3"]));
        // `type` 在 HTML 的遗留大小写不敏感列表里；`s` 强制敏感。
        assert_eq!(qsa(&dom, "[type='text']").unwrap(), ids(&["i3"]));
        assert_eq!(qsa(&dom, "[type='text' s]").unwrap(), ids(&[]));
        assert!(qsa(&dom, "[type='text' q]").is_err());
    }

    #[test]
    fn specificity_comes_from_fl_selectors() {
        let dom = doc(PAGE);
        let l1 = dom.get_element_by_id(dom.document, "l1").unwrap();
        let sp = |s: &str| matching_specificity(&dom, l1, s).unwrap();
        assert_eq!(sp("li"), Some(Specificity(0, 0, 1)));
        assert_eq!(sp("#l1.x, li"), Some(Specificity(1, 1, 0)));
        assert_eq!(sp(":is(#l1, li)"), Some(Specificity(1, 0, 0)));
        assert_eq!(sp(":where(#l1)"), Some(Specificity(0, 0, 0)));
        assert_eq!(sp("p"), None);
    }
}
