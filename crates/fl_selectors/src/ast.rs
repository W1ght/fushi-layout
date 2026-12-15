//! 选择器 AST 与特异性（对齐 Blink `CSSSelector::Specificity`）。

use crate::nth::Nth;

/// 特异性 `(id 数, class / 属性 / 伪类数, 类型 / 伪元素数)`，按字典序比较。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub struct Specificity(pub u32, pub u32, pub u32);

/// 分量各自饱和相加。
impl std::ops::Add for Specificity {
    type Output = Specificity;

    fn add(self, other: Specificity) -> Specificity {
        Specificity(
            self.0.saturating_add(other.0),
            self.1.saturating_add(other.1),
            self.2.saturating_add(other.2),
        )
    }
}

impl std::ops::AddAssign for Specificity {
    fn add_assign(&mut self, other: Specificity) {
        *self = *self + other;
    }
}

impl Specificity {
    pub const ZERO: Specificity = Specificity(0, 0, 0);
    pub const ID: Specificity = Specificity(1, 0, 0);
    pub const CLASS: Specificity = Specificity(0, 1, 0);
    pub const TYPE: Specificity = Specificity(0, 0, 1);

    /// 选择器列表里最高的特异性（空列表为零）。
    pub fn max_of(list: &[Complex]) -> Specificity {
        list.iter().map(|c| c.specificity).max().unwrap_or_default()
    }
}

/// 组合器。`None` 只出现在非相对选择器的首个复合选择器前。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Combinator {
    None,
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

/// 属性选择器操作符。`NotEquals` 只在 Sizzle 方言里出现（`[a!=v]` ≡ `:not([a=v])`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
    NotEquals,
}

/// 属性值大小写标志（Selectors 4 §6.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrCase {
    /// 未写标志：HTML 文档里 HTML 元素的「遗留大小写不敏感属性」按 ASCII 不敏感比较，
    /// 其余敏感（见 [`crate::tree::legacy_case_insensitive_attr`]）。
    Default,
    /// `i`：ASCII 大小写不敏感。
    Insensitive,
    /// `s`：强制大小写敏感（覆盖遗留列表）。
    Sensitive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrSelector {
    /// 小写的属性名：HTML 元素按它匹配。
    pub name: String,
    /// 原样书写的属性名：外来元素（SVG / MathML）按它大小写敏感地匹配。
    pub raw_name: String,
    pub op: AttrOp,
    pub value: String,
    pub case: AttrCase,
}

impl AttrSelector {
    /// 在元素上查找属性时用的名字（HTML 元素用小写名，外来元素用原样书写的名字）。
    pub fn lookup_name(&self, html_element: bool) -> &str {
        if html_element {
            &self.name
        } else {
            &self.raw_name
        }
    }

    /// 按大小写规则比较属性值。`html_element` 为假（SVG / MathML 等外来元素）时不套用遗留列表。
    pub fn matches(&self, actual: Option<&str>, html_element: bool) -> bool {
        let insensitive = match self.case {
            AttrCase::Insensitive => true,
            AttrCase::Sensitive => false,
            AttrCase::Default => {
                html_element && crate::tree::legacy_case_insensitive_attr(&self.name)
            }
        };
        if self.op == AttrOp::NotEquals {
            // Sizzle：属性缺失也算「不等于」。
            return match actual {
                None => true,
                Some(a) => !eq(a, &self.value, insensitive),
            };
        }
        let Some(a) = actual else {
            return false;
        };
        let v = self.value.as_str();
        match self.op {
            AttrOp::Exists => true,
            AttrOp::Equals => eq(a, v, insensitive),
            AttrOp::Includes => {
                !v.is_empty()
                    && !v.contains(is_html_ws)
                    && a.split(is_html_ws).any(|t| eq(t, v, insensitive))
            }
            AttrOp::DashMatch => {
                eq(a, v, insensitive)
                    || (a.len() > v.len()
                        && a.as_bytes()[v.len()] == b'-'
                        && a.is_char_boundary(v.len())
                        && eq(&a[..v.len()], v, insensitive))
            }
            AttrOp::Prefix => {
                !v.is_empty()
                    && a.len() >= v.len()
                    && a.is_char_boundary(v.len())
                    && eq(&a[..v.len()], v, insensitive)
            }
            AttrOp::Suffix => {
                !v.is_empty()
                    && a.len() >= v.len()
                    && a.is_char_boundary(a.len() - v.len())
                    && eq(&a[a.len() - v.len()..], v, insensitive)
            }
            AttrOp::Substring => {
                !v.is_empty()
                    && if insensitive {
                        a.to_ascii_lowercase().contains(&v.to_ascii_lowercase())
                    } else {
                        a.contains(v)
                    }
            }
            AttrOp::NotEquals => unreachable!("前面已返回"),
        }
    }
}

fn is_html_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r')
}

fn eq(a: &str, b: &str, insensitive: bool) -> bool {
    if insensitive {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// `:dir()` 的参数。Blink 接受任意标识符，非 `ltr` / `rtl` 的值合法但永不匹配。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Ltr,
    Rtl,
    Other,
}

/// `:nth-*()` 的计数方向与范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NthKind {
    Child,
    LastChild,
    OfType,
    LastOfType,
}

/// Sizzle 的集合位置伪类（`:eq()` / `:first` / ...）。它们按「当前已匹配集合」里的下标过滤，
/// 不是元素自身的性质，由脚本端的集合求值器处理（见 `fl_script::selector`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Positional {
    /// `:eq(n)` / `:nth(n)`：负数从末尾数。
    Eq(i64),
    First,
    Last,
    Even,
    Odd,
    /// `:lt(n)`：负数从末尾换算。
    Lt(i64),
    /// `:gt(n)`：负数从末尾换算。
    Gt(i64),
}

impl Positional {
    /// 0 起下标 `i` 在长度 `len` 的集合里是否保留（Sizzle `setFilters` 的语义）。
    pub fn keeps(self, i: usize, len: usize) -> bool {
        let len_i = len as i64;
        let i = i as i64;
        let norm = |n: i64| if n < 0 { n + len_i } else { n };
        match self {
            Positional::Eq(n) => i == norm(n),
            Positional::First => i == 0,
            Positional::Last => i == len_i - 1,
            Positional::Even => i % 2 == 0,
            Positional::Odd => i % 2 == 1,
            Positional::Lt(n) => {
                // Sizzle：argument < 0 时 +length；> length 时取 length。
                let n = norm(n).min(len_i);
                i < n
            }
            Positional::Gt(n) => {
                let n = if n < 0 { n + len_i } else { n.min(len_i) };
                i > n
            }
        }
    }
}

/// 伪类。动态交互状态在静态排版里恒不匹配，但仍是合法选择器（Blink 不会丢弃规则）。
#[derive(Debug, Clone, PartialEq)]
pub enum PseudoClass {
    // ---- 树结构 ----
    Root,
    Empty,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    Nth {
        kind: NthKind,
        nth: Nth,
        /// `:nth-child(An+B of S)` 的 `S`（只对 `Child` / `LastChild`）。
        of: Option<Vec<Complex>>,
    },
    // ---- 逻辑组合 ----
    Is(Vec<Complex>),
    Where(Vec<Complex>),
    Not(Vec<Complex>),
    /// 相对选择器列表：每项 `parts[0].0` 是锚点到首个复合选择器的组合器。
    Has(Vec<Complex>),
    // ---- 语言与方向 ----
    /// 语言范围（已转小写，可含 `*` 通配）。
    Lang(Vec<String>),
    Dir(Dir),
    // ---- 链接与位置 ----
    AnyLink,
    Link,
    Visited,
    Target,
    Scope,
    /// `:open`：带 `open` 属性的 `<details>` / `<dialog>`（`<select>` 的弹出层在静态渲染里恒合上）。
    Open,
    // ---- 用户操作 ----
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
    // ---- 表单 / 元素状态 ----
    Enabled,
    Disabled,
    Checked,
    Indeterminate,
    Default,
    ReadOnly,
    ReadWrite,
    PlaceholderShown,
    Required,
    Optional,
    Valid,
    Invalid,
    InRange,
    OutOfRange,
    Defined,
    /// 静态无交互渲染里恒假的其余合法伪类（`:fullscreen`、`:modal`、`:popover-open`、
    /// `:autofill`、`:user-invalid`、`:host` 等）。
    Never,
    // ---- Sizzle 扩展（只在 `Dialect::Sizzle` 下解析出来） ----
    /// `:visible`：`offsetWidth || offsetHeight || getClientRects().length`。
    Visible,
    /// `:hidden`：`!:visible`。
    Hidden,
    /// `:contains(text)`：`textContent` 含该子串。
    Contains(String),
    /// `:header`：`h1`–`h6`。
    Header,
    /// `:input`：`input` / `select` / `textarea` / `button`。
    Input,
    /// `:button`：`button` 元素或 `input[type=button]`。
    Button,
    /// `:text` / `:checkbox` / `:radio` / `:file` / `:password` / `:image`：`input` 且 `type` 属性（规范化后）等于该值。
    InputType(&'static str),
    /// `:submit` / `:reset`：`input` 或 `button` 且 `type`（`button` 默认 `submit`）等于该值。
    ButtonType(&'static str),
    /// `:parent`：`!:empty`（Sizzle 语义：任何元素或文本子节点都算内容）。
    Parent,
    /// `:selected`：`option` 的选中状态。
    Selected,
    /// `:animated`：没有 jQuery 动画队列可查，恒假。
    Animated,
    /// `:eq()` 等集合位置伪类。
    Position(Positional),
}

/// 伪元素。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    FirstLine,
    FirstLetter,
    Placeholder,
    Selection,
    Backdrop,
    FileSelectorButton,
    /// 合法但本引擎不生成盒的其余伪元素（`::-webkit-*`、`::slotted()`、`::part()`、
    /// `::highlight()`、`::target-text` 等）。保存小写名以便诊断。
    Other(String),
}

/// 复合选择器。`tag == None` 表示通配。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Compound {
    /// 小写的元素本地名；`None` 为 `*` 或省略。HTML 元素按它匹配。
    pub tag: Option<String>,
    /// 原样书写的类型选择器：外来元素（SVG `foreignObject` 等）按它大小写敏感地匹配。
    pub raw_tag: Option<String>,
    /// `|div` 这类「无命名空间」类型选择器：HTML 元素都在 HTML 命名空间里，恒不匹配。
    pub no_namespace: bool,
    pub ids: Vec<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<PseudoClass>,
}

impl Compound {
    /// 是否没有任何简单选择器（`*` 也算有）。
    pub fn is_empty(&self) -> bool {
        self.tag.is_none()
            && !self.no_namespace
            && self.ids.is_empty()
            && self.classes.is_empty()
            && self.attrs.is_empty()
            && self.pseudos.is_empty()
    }

    /// 类型选择器是否匹配本地名为 `local` 的元素（Blink `TagMatches`：HTML 元素比小写名，
    /// 外来元素比原样书写的名字）。
    pub fn tag_matches(&self, local: &str, html_element: bool) -> bool {
        if self.no_namespace {
            return false;
        }
        match (&self.tag, &self.raw_tag) {
            (Some(lower), Some(raw)) => {
                if html_element {
                    local == lower
                } else {
                    local == raw
                }
            }
            _ => true,
        }
    }

    pub fn specificity(&self) -> Specificity {
        let mut sp = Specificity::ZERO;
        if self.tag.is_some() {
            sp += Specificity::TYPE;
        }
        for _ in &self.ids {
            sp += Specificity::ID;
        }
        for _ in 0..self.classes.len() + self.attrs.len() {
            sp += Specificity::CLASS;
        }
        for p in &self.pseudos {
            sp += match p {
                PseudoClass::Where(_) => Specificity::ZERO,
                PseudoClass::Is(list) | PseudoClass::Not(list) | PseudoClass::Has(list) => {
                    Specificity::max_of(list)
                }
                PseudoClass::Nth { of: Some(list), .. } => {
                    Specificity::CLASS + Specificity::max_of(list)
                }
                _ => Specificity::CLASS,
            };
        }
        sp
    }
}

/// 复杂选择器：从左到右的复合选择器链，可选一个伪元素。
#[derive(Debug, Clone, PartialEq)]
pub struct Complex {
    /// `parts[i].0` 是 `parts[i-1]` 到 `parts[i]` 的组合器；`parts[0].0` 对普通选择器为
    /// `Combinator::None`，对相对选择器（`:has()` 参数）是锚点到首部分的组合器。
    pub parts: Vec<(Combinator, Compound)>,
    pub pseudo_element: Option<PseudoElement>,
    pub specificity: Specificity,
}

impl Complex {
    /// 由复合选择器链构造并计算特异性。
    pub fn new(parts: Vec<(Combinator, Compound)>, pseudo_element: Option<PseudoElement>) -> Self {
        let mut c = Complex {
            parts,
            pseudo_element,
            specificity: Specificity::ZERO,
        };
        c.compute_specificity();
        c
    }

    /// 单个 `:scope` 构成的选择器（`@scope` 与顶层 `&` 的锚点）。
    pub fn scope() -> Self {
        Complex::new(
            vec![(
                Combinator::None,
                Compound {
                    pseudos: vec![PseudoClass::Scope],
                    ..Compound::default()
                },
            )],
            None,
        )
    }

    /// 依 `parts` 与伪元素重新计算特异性。
    pub fn compute_specificity(&mut self) {
        let mut sp = Specificity::ZERO;
        for (_, c) in &self.parts {
            sp += c.specificity();
        }
        if self.pseudo_element.is_some() {
            sp += Specificity::TYPE;
        }
        self.specificity = sp;
    }

    /// 选择器（含嵌套参数）里是否出现 `:has()`。
    pub fn contains_has(&self) -> bool {
        self.any_pseudo(&|p| matches!(p, PseudoClass::Has(_)))
    }

    /// 选择器（含嵌套参数）里是否出现 Sizzle 集合位置伪类。
    pub fn contains_positional(&self) -> bool {
        self.any_pseudo(&|p| matches!(p, PseudoClass::Position(_)))
    }

    /// 深度优先检查所有伪类（含 `:is()` / `:not()` / `:has()` / `of S` 的参数）。
    pub fn any_pseudo(&self, f: &dyn Fn(&PseudoClass) -> bool) -> bool {
        self.parts.iter().any(|(_, c)| {
            c.pseudos.iter().any(|p| {
                f(p) || match p {
                    PseudoClass::Is(l)
                    | PseudoClass::Where(l)
                    | PseudoClass::Not(l)
                    | PseudoClass::Has(l)
                    | PseudoClass::Nth { of: Some(l), .. } => l.iter().any(|s| s.any_pseudo(f)),
                    _ => false,
                }
            })
        })
    }
}
