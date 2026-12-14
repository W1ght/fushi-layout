//! 脚本 DOM 的选择器匹配器（解析与元素谓词来自共用的 `fl_selectors`，与样式侧同一套）。
//!
//! 两种方言：
//! - [`SelectorList::parse`]（`Dialect::Css`）：`querySelector(All)` / `matches` / `closest` 与
//!   `getComputedStyle` 的样式表规则用它，合法性与 Chrome 158 一致——Selectors 4 的标准伪类
//!   （`:is` / `:where` / `:has` / `:nth-child(An+B of S)` / `:lang` / `:dir` / `:link` / `:hover` ...）
//!   都能解析；jQuery 扩展伪类（`:visible`、`:eq()` 等）是 SyntaxError（jQuery 正是靠这个错误
//!   回退到 Sizzle）。带伪元素的选择器（`p::before`）合法，但永不匹配真实元素。
//! - [`SelectorList::parse_sizzle`] 与 [`ScriptDom::sizzle_select`]（`Dialect::Sizzle`）：按
//!   jQuery 3.x 内置 Sizzle 2.3 的语义求值，额外支持 `:visible` / `:hidden`（= 宿主
//!   [`ScriptDom::is_rendered`]，与 `getBoundingClientRect` 的判定一致）、`:contains()`、`:header`、
//!   `:input`、`:button`、`:text` 等表单伪类、`[a!=v]`、开头的组合器（`> p`，相对于上下文），以及集合
//!   位置伪类 `:eq/:first/:last/:even/:odd/:lt/:gt/:nth`（照 Sizzle `setMatcher`：位置伪类之前的整段
//!   选择器先在上下文内求出集合，按下标过滤，再用同一复合选择器余下的部分过滤，最后以剩余选择器
//!   相对于结果继续查找）。运行时以原生桥函数 `sizzleSelectJson` 暴露它，但**不**自动替换
//!   `jQuery.find`：Chrome 里 jQuery 先走原生 `querySelectorAll`、出错才回退 JS 版 Sizzle，
//!   默认路径应与之一致；是否让垫片在回退时改调原生实现（省掉 JS 版 Sizzle 的开销）留给集成时决定。
//!
//! 匹配是右到左、显式栈、失败状态记忆化的（见 [`MatchContext`]）：恶意选择器（如
//! `'q ' + 'div '.repeat(25) + 'p'` 配深层 DOM）不会触发指数回溯，超长选择器也不会耗尽 Rust 栈；
//! 剩余的多项式开销由中断轮询约束。递归只发生在函数式伪类的参数里，层数受解析器的嵌套上限约束。

use std::collections::{HashMap, HashSet};

use fl_selectors::tree as st;
use fl_selectors::{
    parse_selector_list, Combinator, Complex, Compound, Dialect, NthKind, ParseOptions, PseudoClass,
};

pub use fl_selectors::Specificity;

use crate::dom::{CompiledRule, DomError, NodeId, NodeKind, ScriptDom};
use crate::interrupt::Poller;

/// 行内样式使用的最高特异性（高于任何选择器）。
pub const INLINE_SPECIFICITY: Specificity = Specificity(u32::MAX, u32::MAX, u32::MAX);

/// 已编译的逗号分隔选择器列表。
#[derive(Debug, Clone)]
pub struct SelectorList {
    selectors: Vec<Complex>,
    dialect: Dialect,
}

impl SelectorList {
    /// 按标准 CSS（Chrome 158）解析选择器列表；任一分量非法（含 `:not()` 内部）即返回错误。
    pub fn parse(selector_list: &str) -> Result<Self, String> {
        let opts = ParseOptions {
            dialect: Dialect::Css,
            nest_parent: None,
        };
        parse_selector_list(selector_list, &opts)
            .map(|selectors| Self {
                selectors,
                dialect: Dialect::Css,
            })
            .map_err(|e| e.to_string())
    }

    /// 按 jQuery Sizzle 方言解析：在 CSS 之上接受扩展伪类、`[a!=v]` 与开头的组合器（`> p`）。
    pub fn parse_sizzle(selector_list: &str) -> Result<Self, String> {
        let opts = ParseOptions {
            dialect: Dialect::Sizzle,
            nest_parent: None,
        };
        let mut selectors = Vec::new();
        for group in fl_selectors::parse::split_top_level_commas(selector_list) {
            let text = group.trim_matches(is_css_ws);
            // Sizzle 允许以组合器开头（相对于上下文元素），fl_selectors 只在 `:has()` 里允许，
            // 这里先剥掉再把组合器记到首部分上。
            let (lead, rest) = match text.chars().next() {
                Some('>') => (Combinator::Child, &text[1..]),
                Some('+') => (Combinator::NextSibling, &text[1..]),
                Some('~') => (Combinator::SubsequentSibling, &text[1..]),
                _ => (Combinator::None, text),
            };
            let parsed = parse_selector_list(rest, &opts).map_err(|e| e.to_string())?;
            for mut complex in parsed {
                if complex.pseudo_element.is_some() {
                    // Sizzle 不认识伪元素（`::before` 在它那里是「unsupported pseudo」）。
                    return Err(format!("Syntax error, unrecognized expression: {text}"));
                }
                if lead != Combinator::None {
                    if let Some(first) = complex.parts.first_mut() {
                        first.0 = lead;
                    }
                }
                selectors.push(complex);
            }
        }
        if selectors.is_empty() {
            return Err("空的选择器".to_owned());
        }
        validate_positionals(&selectors, true)?;
        Ok(Self {
            selectors,
            dialect: Dialect::Sizzle,
        })
    }

    /// 解析得到的复杂选择器。
    pub fn selectors(&self) -> &[Complex] {
        &self.selectors
    }

    /// 解析所用的方言。
    pub fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// 节点是否匹配列表中任一选择器（`Element.matches` 语义：`:scope` 是节点自身）。
    pub fn matches(&self, dom: &ScriptDom, node_id: NodeId) -> bool {
        self.matches_in(dom, node_id, &mut MatchContext::with_scope(node_id))
    }

    /// 同 [`SelectorList::matches`]，在调用方提供的上下文里匹配（一次查询内复用记忆与轮询；
    /// `:scope` 取上下文的作用域，见 [`MatchContext::with_scope`]）。
    pub fn matches_in(&self, dom: &ScriptDom, node_id: NodeId, cx: &mut MatchContext) -> bool {
        let prev = cx.enter_dialect(self.dialect);
        let hit = self
            .selectors
            .iter()
            .any(|complex| match_top(dom, node_id, complex, cx));
        cx.sizzle = prev;
        hit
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
        let prev = cx.enter_dialect(self.dialect);
        let best = self
            .selectors
            .iter()
            .filter(|complex| match_top(dom, node_id, complex, cx))
            .map(|complex| complex.specificity)
            .max();
        cx.sizzle = prev;
        best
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

fn is_css_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

/// Sizzle 位置伪类只允许出现在顶层复合选择器、`:not()` 与 `:has()` 的参数里（Sizzle 本身也只在
/// 这些位置支持「集合匹配器」）；出现在 `:is()` / `:where()` / `of S` 里时报错。
fn validate_positionals(list: &[Complex], allowed: bool) -> Result<(), String> {
    for complex in list {
        for (_, compound) in &complex.parts {
            for p in &compound.pseudos {
                match p {
                    PseudoClass::Position(_) if !allowed => {
                        return Err(
                            "Sizzle 位置伪类不能出现在 :is() / :where() / of S 里".to_owned()
                        );
                    }
                    PseudoClass::Not(l) | PseudoClass::Has(l) => validate_positionals(l, allowed)?,
                    PseudoClass::Is(l)
                    | PseudoClass::Where(l)
                    | PseudoClass::Nth { of: Some(l), .. } => validate_positionals(l, false)?,
                    _ => {}
                }
            }
        }
    }
    Ok(())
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

/// `:visible` / `:hidden` 用的渲染判定缓存（样式表只编译一次，结果按节点记住）。
#[derive(Debug)]
struct RenderCache {
    rules: Vec<CompiledRule>,
    /// 样式级联自己的匹配上下文（样式表语义的 `:scope`，与外层查询的作用域分开）。
    cx: MatchContext,
    memo: HashMap<NodeId, bool>,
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
    /// 当前按 Sizzle 语义判定（影响 `:empty`）。
    sizzle: bool,
    render: Option<Box<RenderCache>>,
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

    /// 切换方言，返回之前的 Sizzle 标志（调用方负责恢复）。
    fn enter_dialect(&mut self, dialect: Dialect) -> bool {
        let prev = self.sizzle;
        self.sizzle = dialect == Dialect::Sizzle;
        prev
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

    /// 节点是否被渲染（Sizzle `:visible`）。
    fn rendered(&mut self, dom: &ScriptDom, node_id: NodeId) -> bool {
        let cache = self.render.get_or_insert_with(|| {
            Box::new(RenderCache {
                rules: dom.compiled_stylesheet_rules(),
                cx: MatchContext::new(),
                memo: HashMap::new(),
            })
        });
        let RenderCache { rules, cx, memo } = &mut **cache;
        if let Some(&v) = memo.get(&node_id) {
            return v;
        }
        let v = dom.is_rendered_with(node_id, rules.as_slice(), cx);
        if cx.aborted() {
            // 内层被中断：结果作废；外层的下一次轮询同样会询问到中断并停下。
            return false;
        }
        memo.insert(node_id, v);
        v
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

/// 顶层入口：伪元素选择器永不匹配元素；Sizzle 选择器含集合位置伪类时按「种子集合只有该节点」求值
/// （Sizzle `matchesSelector` 的语义）。
fn match_top(dom: &ScriptDom, node: NodeId, complex: &Complex, cx: &mut MatchContext) -> bool {
    if complex.pseudo_element.is_some() {
        return false;
    }
    if cx.sizzle && has_set_pseudo(complex) {
        return seed_eval(dom, complex, &[node], cx).is_ok_and(|v| !v.is_empty());
    }
    match_complex(dom, node, complex, cx)
}

/// 普通（非相对）复杂选择器匹配；首部分带组合器时相对于 `:scope`。
fn match_complex(dom: &ScriptDom, node: NodeId, complex: &Complex, cx: &mut MatchContext) -> bool {
    if complex.pseudo_element.is_some() {
        return false;
    }
    match_parts(dom, node, &complex.parts, None, None, cx)
}

/// 右到左匹配复合选择器链（显式栈，深度与选择器长度无关；失败状态记忆化）。
///
/// - `last`：替换末部分的复合选择器（Sizzle 集合求值时只用位置伪类之前的那段）；
/// - `lead`：`(组合器, 锚点)`——首部分必须经该组合器与锚点相连（`:has()` 的相对选择器、Sizzle 以
///   组合器开头的选择器、按 `querySelectorAll` 语义限定在上下文之内的查找）。`None` 且首部分带
///   组合器时以 `:scope` 为锚点。
///
/// 记忆键是 `(parts 起始地址, 锚点, 节点, 下标)`：状态「节点匹配了 `parts[i]`、但前缀 `parts[..i]`
/// 找不到合法链」只取决于前缀与锚点，与末部分是否被替换无关，所以同一数组的不同前缀切片可以共用。
fn match_parts(
    dom: &ScriptDom,
    node: NodeId,
    parts: &[(Combinator, Compound)],
    last: Option<&Compound>,
    lead: Option<(Combinator, NodeId)>,
    cx: &mut MatchContext,
) -> bool {
    let Some(end) = parts.len().checked_sub(1) else {
        return false;
    };
    let last_compound = last.unwrap_or(&parts[end].1);
    if !matches_compound(dom, node, last_compound, cx) {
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
        P::Not(list) => !list.iter().any(|c| match_top(dom, node_id, c, cx)),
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
        P::Empty => {
            if cx.sizzle {
                st::sizzle_is_empty(dom, node_id)
            } else {
                st::is_empty(dom, node_id)
            }
        }
        // 静态 DOM 没有焦点与 URL 片段状态。
        P::Focus | P::FocusVisible | P::Target => false,
        P::Visible => cx.rendered(dom, node_id),
        P::Hidden => !cx.rendered(dom, node_id),
        // 用迭代版 textContent（fl_selectors 的版本是递归的，深树会耗栈）。
        P::Contains(text) => dom.text_content(node_id).contains(text.as_str()),
        // 集合位置伪类在集合求值里处理（见 [`apply_seq`]）；单独匹配一个元素时不会到这里。
        P::Position(_) => false,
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
        let found = if cx.sizzle && has_set_pseudo(rel) {
            // Sizzle `:has(sel)` ≡ `Sizzle(sel, elem).length > 0`。
            sizzle_eval(dom, &rel.parts, &[anchor], cx, true).is_ok_and(|v| !v.is_empty())
        } else {
            !plain_find(dom, &rel.parts, None, &[anchor], false, true, cx).is_empty()
        };
        if found {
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

// ---------------------------------------------------------------- 查找与 Sizzle 集合求值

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

/// 在各上下文里查找匹配 `parts` 的元素（不含集合伪类）。
/// - 首部分带组合器：相对于每个上下文（Sizzle `> p`、`:has()` 参数）；
/// - `scoped`：按 `querySelectorAll` 语义要求整条链都在上下文之内（等价于 `:scope parts`；Sizzle 把
///   能交给原生 qSA 的子选择器改写成 `#ctx parts`）；否则祖先可以在上下文之外（Sizzle 自己的匹配器）。
///
/// 多个上下文的结果去重并按树序排列。`first_only` 时找到一个就返回。
fn plain_find(
    dom: &ScriptDom,
    parts: &[(Combinator, Compound)],
    last: Option<&Compound>,
    contexts: &[NodeId],
    scoped: bool,
    first_only: bool,
    cx: &mut MatchContext,
) -> Vec<NodeId> {
    let mut out = Vec::new();
    let Some(&(lead_comb, _)) = parts.first() else {
        return out;
    };
    let multi = contexts.len() > 1;
    let mut seen: HashSet<NodeId> = HashSet::new();
    for &ctx in contexts {
        let lead = if lead_comb != Combinator::None {
            Some((lead_comb, ctx))
        } else if scoped && is_element(dom, ctx) {
            Some((Combinator::Descendant, ctx))
        } else {
            None
        };
        for cand in candidate_domain(dom, ctx, parts, cx) {
            if cx.aborted() {
                return out;
            }
            if match_parts(dom, cand, parts, last, lead, cx) && (!multi || seen.insert(cand)) {
                out.push(cand);
                if first_only {
                    return out;
                }
            }
        }
    }
    if multi {
        sort_document_order(dom, &mut out);
    }
    out
}

/// 按文档序排序并去重。
fn sort_document_order(dom: &ScriptDom, v: &mut Vec<NodeId>) {
    v.sort_by(|&a, &b| {
        if a == b {
            std::cmp::Ordering::Equal
        } else if dom.compare_document_position(a, b) & 4 != 0 {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        }
    });
    v.dedup();
}

/// Sizzle 的「集合伪类」：位置伪类，以及参数里含位置伪类的 `:not()`（Sizzle 把它编译成种子
/// 匹配器，对当前集合整体求值后取补集）。
fn is_set_pseudo(p: &PseudoClass) -> bool {
    match p {
        PseudoClass::Position(_) => true,
        PseudoClass::Not(list) => list.iter().any(has_set_pseudo),
        _ => false,
    }
}

/// 复杂选择器的复合选择器里（顶层）是否有集合伪类。
fn has_set_pseudo(c: &Complex) -> bool {
    c.parts
        .iter()
        .any(|(_, comp)| comp.pseudos.iter().any(is_set_pseudo))
}

/// 首个集合伪类所在的 `(部分下标, 伪类下标)`。
fn first_set_pseudo(parts: &[(Combinator, Compound)]) -> Option<(usize, usize)> {
    parts
        .iter()
        .enumerate()
        .find_map(|(k, (_, c))| c.pseudos.iter().position(is_set_pseudo).map(|p| (k, p)))
}

/// 伪类是否只有 Sizzle 认识（含它的子选择器无法交给原生 qSA）。
fn is_sizzle_only(p: &PseudoClass) -> bool {
    use PseudoClass as P;
    match p {
        P::Visible
        | P::Hidden
        | P::Contains(_)
        | P::Header
        | P::Input
        | P::Button
        | P::InputType(_)
        | P::ButtonType(_)
        | P::Parent
        | P::Selected
        | P::Animated
        | P::Position(_) => true,
        P::Is(l) | P::Where(l) | P::Not(l) | P::Has(l) | P::Nth { of: Some(l), .. } => {
            l.iter().any(|c| !complex_is_css(c))
        }
        _ => false,
    }
}

fn compound_is_css(c: &Compound) -> bool {
    c.attrs
        .iter()
        .all(|a| a.op != fl_selectors::AttrOp::NotEquals)
        && !c.pseudos.iter().any(is_sizzle_only)
}

/// 选择器是否是合法的标准 CSS（Sizzle 会先交给原生 qSA）。
fn complex_is_css(c: &Complex) -> bool {
    // 开头的组合器只有 Sizzle 认识，但 Sizzle 把它改写成 `#ctx > p` 交给 qSA，同样限定在上下文内，
    // 所以不影响判定。
    c.parts.iter().all(|(_, comp)| compound_is_css(comp))
}

/// 按 Sizzle `setMatcher` 语义在 `contexts` 下求 `parts`：
/// 1. 首个集合伪类之前的整段（前面的部分 + 本复合选择器里排在它前面的简单选择器）先在各上下文内
///    求出集合（树序）；能交给原生 qSA 的前缀按 qSA 语义限定在上下文之内；
/// 2. 依次应用本复合选择器里余下的伪类：位置伪类按集合下标过滤，其余伪类逐个过滤；
/// 3. 还有后续部分时，以结果集合为上下文、相对地继续求值（后续部分可再含集合伪类）。
///
/// 已知偏差：AST 不保留简单选择器的书写顺序，类型 / id / class / 属性一律视为排在伪类之前
/// （`p:first.a` 按 `p.a:first` 求值）。
fn sizzle_eval(
    dom: &ScriptDom,
    parts: &[(Combinator, Compound)],
    contexts: &[NodeId],
    cx: &mut MatchContext,
    scoped: bool,
) -> Result<Vec<NodeId>, String> {
    let Some((k, p)) = first_set_pseudo(parts) else {
        return Ok(plain_find(dom, parts, None, contexts, scoped, false, cx));
    };
    let mut head = parts[k].1.clone();
    head.pseudos.truncate(p);
    let prefix = &parts[..=k];
    let prefix_css = compound_is_css(&head) && prefix[..k].iter().all(|(_, c)| compound_is_css(c));
    let mut set = plain_find(dom, prefix, Some(&head), contexts, prefix_css, false, cx);
    for pseudo in &parts[k].1.pseudos[p..] {
        set = apply_seq(dom, set, pseudo, cx)?;
    }
    if k + 1 == parts.len() || set.is_empty() {
        return Ok(set);
    }
    sizzle_eval(dom, &parts[k + 1..], &set, cx, true)
}

/// 对当前集合应用一个伪类（Sizzle 的过滤顺序）。
fn apply_seq(
    dom: &ScriptDom,
    set: Vec<NodeId>,
    pseudo: &PseudoClass,
    cx: &mut MatchContext,
) -> Result<Vec<NodeId>, String> {
    match pseudo {
        PseudoClass::Position(pos) => {
            let len = set.len();
            Ok(set
                .into_iter()
                .enumerate()
                .filter(|&(i, _)| pos.keeps(i, len))
                .map(|(_, n)| n)
                .collect())
        }
        PseudoClass::Not(list) if list.iter().any(has_set_pseudo) => {
            let mut removed: HashSet<NodeId> = HashSet::new();
            for c in list {
                removed.extend(seed_eval(dom, c, &set, cx)?);
            }
            Ok(set.into_iter().filter(|n| !removed.contains(n)).collect())
        }
        _ => {
            let mut out = Vec::with_capacity(set.len());
            for n in set {
                if matches_pseudo(dom, n, pseudo, cx) {
                    out.push(n);
                }
            }
            Ok(out)
        }
    }
}

/// 以 `seed`（树序）为候选集求复杂选择器（Sizzle 带种子的编译匹配器）：返回 `seed` 中被选中的元素。
fn seed_eval(
    dom: &ScriptDom,
    complex: &Complex,
    seed: &[NodeId],
    cx: &mut MatchContext,
) -> Result<Vec<NodeId>, String> {
    if complex.pseudo_element.is_some() {
        return Ok(Vec::new());
    }
    let parts = &complex.parts;
    let Some(end) = parts.len().checked_sub(1) else {
        return Ok(Vec::new());
    };
    match first_set_pseudo(parts) {
        None => {
            let mut out = Vec::new();
            for &n in seed {
                if match_parts(dom, n, parts, None, None, cx) {
                    out.push(n);
                }
            }
            Ok(out)
        }
        Some((k, p)) if k == end => {
            let mut head = parts[end].1.clone();
            head.pseudos.truncate(p);
            let mut set = Vec::new();
            for &n in seed {
                if match_parts(dom, n, parts, Some(&head), None, cx) {
                    set.push(n);
                }
            }
            for pseudo in &parts[end].1.pseudos[p..] {
                set = apply_seq(dom, set, pseudo, cx)?;
            }
            Ok(set)
        }
        Some(_) => {
            // 位置伪类出现在前面的复合选择器（`div:first p` 作种子匹配）：先以整篇文档为上下文
            // 求出集合，再与种子求交（近似 Sizzle 的种子 + postFinder 路径）。
            let root = cx.scope.map_or(dom.document, |s| tree_root(dom, s));
            let all: HashSet<NodeId> = sizzle_eval(dom, parts, &[root], cx, false)?
                .into_iter()
                .collect();
            Ok(seed.iter().copied().filter(|n| all.contains(n)).collect())
        }
    }
}

/// 节点所在树的根（文档、片段或游离子树的顶端）。
fn tree_root(dom: &ScriptDom, id: NodeId) -> NodeId {
    let mut cur = id;
    let mut steps = 0usize;
    while let Some(p) = dom.node(cur).and_then(|n| n.parent) {
        cur = p;
        steps += 1;
        if steps > dom.nodes.len() {
            break;
        }
    }
    cur
}

impl ScriptDom {
    /// 按 jQuery Sizzle 2.3 语义在 `context` 的后代里求选择器（树序、去重），见模块文档。
    ///
    /// 语法错误返回 `Err`（由原生桥抛 `SyntaxError`）；被中断时返回中断错误。
    pub fn sizzle_select(&self, context: NodeId, selector: &str) -> Result<Vec<NodeId>, String> {
        let list = SelectorList::parse_sizzle(selector)?;
        let mut cx = MatchContext::with_scope(context);
        cx.sizzle = true;
        // 整个列表都是标准 CSS 时 Sizzle 直接走原生 qSA（`:scope` 限定）；否则用它自己的匹配器，
        // 祖先可以在上下文之外。
        let scoped = list.selectors.iter().all(complex_is_css);
        let mut out = Vec::new();
        for complex in &list.selectors {
            out.extend(sizzle_eval(
                self,
                &complex.parts,
                &[context],
                &mut cx,
                scoped,
            )?);
            if cx.aborted() {
                break;
            }
        }
        if cx.aborted() {
            return Err(DomError::Interrupted.to_string());
        }
        if list.selectors.len() > 1 {
            sort_document_order(self, &mut out);
        }
        Ok(out)
    }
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

    fn sizzle(dom: &ScriptDom, ctx: NodeId, sel: &str) -> Result<Vec<String>, String> {
        dom.sizzle_select(ctx, sel)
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
    fn sizzle_extension_pseudos() {
        let dom = doc(PAGE);
        let d = dom.document;
        assert_eq!(
            sizzle(&dom, d, "li:visible").unwrap(),
            ids(&["l1", "l2", "l4"])
        );
        assert_eq!(sizzle(&dom, d, "li:hidden").unwrap(), ids(&["l3"]));
        assert_eq!(sizzle(&dom, d, "em:hidden").unwrap(), ids(&["e1"]));
        assert_eq!(sizzle(&dom, d, "li:contains(bold)").unwrap(), ids(&["l2"]));
        assert_eq!(
            sizzle(&dom, d, "li:contains('t')").unwrap(),
            ids(&["l2", "l3"])
        );
        assert_eq!(sizzle(&dom, d, ":header").unwrap(), ids(&["h"]));
        assert_eq!(
            sizzle(&dom, d, "#f :input").unwrap(),
            ids(&["i1", "i2", "i3", "bt", "i4", "sel", "ta"])
        );
        assert_eq!(sizzle(&dom, d, ":button").unwrap(), ids(&["bt", "i4"]));
        // Sizzle `:text`：type 缺省或字面为 text（大小写不敏感）。
        assert_eq!(sizzle(&dom, d, ":text").unwrap(), ids(&["i1", "i3"]));
        assert_eq!(sizzle(&dom, d, ":checkbox").unwrap(), ids(&["i2"]));
        assert_eq!(sizzle(&dom, d, ":submit").unwrap(), ids(&["bt"]));
        assert_eq!(sizzle(&dom, d, "option:selected").unwrap(), ids(&["o1"]));
        assert_eq!(sizzle(&dom, d, "span:parent").unwrap(), ids(&[]));
        assert_eq!(sizzle(&dom, d, "li:parent").unwrap().len(), 4);
        // `[a!=v]` 比较整个属性值（`"x gone"` 不等于 `"x"`），属性缺失也算不等。
        assert_eq!(
            sizzle(&dom, d, "li[class!=x]").unwrap(),
            ids(&["l2", "l3", "l4"])
        );
        assert_eq!(
            sizzle(&dom, d, "li[id!='l1']").unwrap(),
            ids(&["l2", "l3", "l4"])
        );
        // 标准选择器在 Sizzle 方言里照常可用。
        assert_eq!(sizzle(&dom, d, "ul > li.x").unwrap(), ids(&["l1", "l3"]));
        assert!(sizzle(&dom, d, "li:bogus").is_err());
        assert!(sizzle(&dom, d, "p::before").is_err());
    }

    #[test]
    fn sizzle_positional_pseudos_follow_set_matcher() {
        let dom = doc(PAGE);
        let d = dom.document;
        assert_eq!(sizzle(&dom, d, "li:first").unwrap(), ids(&["l1"]));
        assert_eq!(sizzle(&dom, d, "li:last").unwrap(), ids(&["l4"]));
        assert_eq!(sizzle(&dom, d, "li:eq(1)").unwrap(), ids(&["l2"]));
        assert_eq!(sizzle(&dom, d, "li:nth(2)").unwrap(), ids(&["l3"]));
        assert_eq!(sizzle(&dom, d, "li:eq(-1)").unwrap(), ids(&["l4"]));
        assert_eq!(sizzle(&dom, d, "li:even").unwrap(), ids(&["l1", "l3"]));
        assert_eq!(sizzle(&dom, d, "li:odd").unwrap(), ids(&["l2", "l4"]));
        assert_eq!(sizzle(&dom, d, "li:lt(2)").unwrap(), ids(&["l1", "l2"]));
        assert_eq!(sizzle(&dom, d, "li:gt(1)").unwrap(), ids(&["l3", "l4"]));
        assert_eq!(sizzle(&dom, d, "li:gt(-2)").unwrap(), ids(&["l4"]));
        // 位置伪类之后的过滤作用于已按下标筛过的集合。
        assert_eq!(sizzle(&dom, d, "li:visible:eq(2)").unwrap(), ids(&["l4"]));
        assert_eq!(sizzle(&dom, d, "li:eq(2):visible").unwrap(), ids(&[]));
        assert_eq!(sizzle(&dom, d, "li:gt(0):first").unwrap(), ids(&["l2"]));
        // 剩余选择器相对于位置过滤后的结果继续查找。
        assert_eq!(sizzle(&dom, d, "li:eq(1) b").unwrap(), ids(&["b2"]));
        assert_eq!(sizzle(&dom, d, "li:eq(0) b").unwrap(), ids(&[]));
        assert_eq!(sizzle(&dom, d, "ul:first > li:last").unwrap(), ids(&["l4"]));
        // `:not()` 里的位置伪类对当前集合整体求值后取补集。
        assert_eq!(
            sizzle(&dom, d, "li:not(:first)").unwrap(),
            ids(&["l2", "l3", "l4"])
        );
        assert_eq!(
            sizzle(&dom, d, "li:not(.x:last)").unwrap(),
            ids(&["l1", "l2", "l4"])
        );
        // `:has()` 参数里的位置伪类相对于锚点求值。
        assert_eq!(sizzle(&dom, d, "ul:has(li:eq(3))").unwrap(), ids(&["list"]));
        assert_eq!(sizzle(&dom, d, "ul:has(li:eq(4))").unwrap(), ids(&[]));
        // 多个分组合并后按文档序去重。
        assert_eq!(
            sizzle(&dom, d, "li:last, h1:first").unwrap(),
            ids(&["h", "l4"])
        );
        // 位置伪类不能出现在 :is() 里。
        assert!(sizzle(&dom, d, ":is(li:first)").is_err());
    }

    #[test]
    fn sizzle_context_and_leading_combinator() {
        let dom = doc(PAGE);
        let list = dom.get_element_by_id(dom.document, "list").unwrap();
        assert_eq!(sizzle(&dom, list, "> li:eq(1)").unwrap(), ids(&["l2"]));
        assert_eq!(sizzle(&dom, list, "+ p").unwrap(), ids(&["p1"]));
        assert_eq!(sizzle(&dom, list, "~ p:last").unwrap(), ids(&["p2"]));
        assert_eq!(sizzle(&dom, list, ":first").unwrap(), ids(&["l1"]));
        // Sizzle 自己的匹配器（选择器含扩展、qSA 失败时）：祖先可以在上下文之外。
        assert_eq!(
            sizzle(&dom, list, "body li:visible").unwrap(),
            ids(&["l1", "l2", "l4"])
        );
        // 交给 qSA 的纯 CSS 选择器 / 位置伪类前缀按 `:scope` 限定（Sizzle 改写成 `#ctx body li`）。
        assert_eq!(sizzle(&dom, list, "body li").unwrap(), ids(&[]));
        assert_eq!(sizzle(&dom, list, "body li:eq(0)").unwrap(), ids(&[]));
        assert_eq!(sizzle(&dom, list, "li li:first").unwrap(), ids(&[]));
    }

    #[test]
    fn sizzle_matches_uses_seed_of_one() {
        let dom = doc(PAGE);
        let l2 = dom.get_element_by_id(dom.document, "l2").unwrap();
        let list = SelectorList::parse_sizzle("li:first").unwrap();
        // Sizzle.matchesSelector(elem, ':first') 以 [elem] 为种子，单元素集合的第一个就是它。
        assert!(list.matches(&dom, l2));
        let vis = SelectorList::parse_sizzle(":visible").unwrap();
        assert!(vis.matches(&dom, l2));
        let l3 = dom.get_element_by_id(dom.document, "l3").unwrap();
        assert!(!vis.matches(&dom, l3));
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
