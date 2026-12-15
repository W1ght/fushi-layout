//! CSS Pseudo 4 §2.3 `::first-letter`。
//!
//! 对齐 Blink `FirstLetterPseudoElement`（third_party/blink/renderer/core/dom/first_letter_pseudo_element.cc，
//! 分支 refs/branch-heads/8127）：
//! - `FirstLetterLength`：先跳过前导空白，再收前置标点（P* 全部类别；已见标点后允许 Zs 间隔），
//!   取一个字素簇作为字母，最后收后随标点（P* 去掉 Ps / Pd；中间可夹非词分隔的 Zs）。
//! - `FirstInFlowInlineDescendantForFirstLetter`：跳过浮动、绝对定位与列表标记，进入首个
//!   流内块级子盒；遇到不能有首行的块（弹性、网格、表格、按钮、替换元素）或自身另有
//!   `::first-letter` 的块即放弃（只采用最内层容器的规则）。
//! - `FirstLetterTextLayoutObject`：从首个行内后代按先序遍历，遇到 `<br>`、原子行内盒即放弃；
//!   只有标点的文本节点会把状态带到下一个文本节点，选中的是最先出现标点的那个文本节点。
//! - `AttachFirstLetterTextLayoutObjects`：选中文本按全新状态重算长度，拆成首字母片段与剩余片段；
//!   行内父盒里只含标点时整段都归首字母。
//!
//! 排版树里的拆分与 Blink 的 `LayoutTextFragment` 相同：剩余文字保留原文本节点编号，
//! 首字母放进新建的 `::first-letter` 元素。排版结束后把两段的字素簇矩形并回源文本节点，
//! `fl-tree` 导出仍按原始文本逐簇对应。
use super::{ComputedStyle, Display, DomTree, FloatSide, NodeId, NodeKind, WhiteSpace};
use crate::dom::DomNode;
use crate::fragments::TextNodeClusters;
use icu_properties::{maps, GeneralCategory as Gc};
use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;

/// Blink `LeadingPunctuationState`：跨文本节点累计的前置标点状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leading {
    NotStarted,
    Started,
    Finished,
}

fn category(c: char) -> Gc {
    maps::general_category().get(c)
}

/// 首字母之前允许的标点：P* 的全部七个类别。
fn is_preceding_punctuation(c: char) -> bool {
    matches!(
        category(c),
        Gc::ConnectorPunctuation
            | Gc::DashPunctuation
            | Gc::OpenPunctuation
            | Gc::ClosePunctuation
            | Gc::InitialPunctuation
            | Gc::FinalPunctuation
            | Gc::OtherPunctuation
    )
}

/// 前置标点之间的排版空格：Zs，U+3000 除外。
fn is_preceding_space(c: char) -> bool {
    category(c) == Gc::SpaceSeparator && c != '\u{3000}'
}

/// 首字母之后允许的标点：P* 去掉开标点 Ps 与连接号 Pd。
fn is_following_punctuation(c: char) -> bool {
    matches!(
        category(c),
        Gc::ConnectorPunctuation
            | Gc::ClosePunctuation
            | Gc::InitialPunctuation
            | Gc::FinalPunctuation
            | Gc::OtherPunctuation
    )
}

/// 首字母之后的排版空格：Zs，去掉 U+3000 与各文字的词分隔符。
fn is_following_space(c: char) -> bool {
    category(c) == Gc::SpaceSeparator
        && !matches!(
            c,
            '\u{3000}'
                | ' '
                | '\u{A0}'
                | '\u{1361}'
                | '\u{10100}'
                | '\u{10101}'
                | '\u{1039F}'
                | '\u{1091F}'
        )
}

fn is_newline(c: char) -> bool {
    matches!(c, '\n' | '\r')
}

/// WTF `IsSpaceOrNewline`：ASCII 段取 HTML 空白（含 VT），其余取双向类别 WS。
fn is_space_or_newline(c: char) -> bool {
    if c.is_ascii() {
        matches!(c, ' ' | '\t'..='\r')
    } else {
        unicode_bidi::bidi_class(c) == unicode_bidi::BidiClass::WS
    }
}

fn is_space_for_first_letter(c: char, preserve_breaks: bool) -> bool {
    (if preserve_breaks {
        !is_newline(c) && is_space_or_newline(c)
    } else {
        is_space_or_newline(c)
    }) || c == '\u{A0}'
}

/// Blink `FirstLetterLength`，返回 UTF-8 字节长度。
pub(crate) fn first_letter_length(text: &str, preserve_breaks: bool, state: &mut Leading) -> usize {
    let n = text.len();
    if n == 0 {
        return 0;
    }
    let ch = |i: usize| text[i..].chars().next().unwrap_or(' ');
    let cluster = |i: usize| text[i..].graphemes(true).next().map_or(1, str::len);
    let mut len = 0;
    // 模拟空白折叠：开头的空白不计入字母（但随首字母片段一起拆出）。
    if *state == Leading::NotStarted {
        while len < n && is_space_for_first_letter(ch(len), preserve_breaks) {
            len += ch(len).len_utf8();
        }
        if len == n {
            return 0;
        }
    }
    while len < n
        && (is_preceding_punctuation(ch(len))
            || (*state == Leading::Started && is_preceding_space(ch(len))))
    {
        len += cluster(len);
        *state = Leading::Started;
    }
    if len == n && *state == Leading::Started {
        // 文本以前置标点结束：后续文本节点继续寻找字母。
        return len;
    }
    *state = Leading::Finished;
    if len >= n {
        return 0;
    }
    let c = ch(len);
    if is_space_for_first_letter(c, preserve_breaks) || is_newline(c) {
        return 0;
    }
    len += cluster(len);
    // 同一文本节点内的后随标点与其间的空格；末尾悬空的空格不计入。
    let mut uncommitted = len;
    while uncommitted < n {
        let c = ch(uncommitted);
        if is_following_space(c) {
            uncommitted += cluster(uncommitted);
        } else if is_following_punctuation(c) {
            uncommitted += cluster(uncommitted);
            len = uncommitted;
        } else {
            break;
        }
    }
    len
}

/// Blink `ShouldPreserveBreaks`：`white-space-collapse` 为 preserve / preserve-breaks / break-spaces。
pub(crate) fn preserves_breaks(ws: WhiteSpace) -> bool {
    !matches!(ws, WhiteSpace::Normal | WhiteSpace::Nowrap)
}

/// Blink `LayoutObject::CanHaveFirstLineOrLetter`：块流容器（含行内块、表格单元格与标题），
/// 不含弹性、网格、表格、替换元素与表单控件。
pub(crate) fn can_have_first_line_or_letter(style: &ComputedStyle, tag: Option<&str>) -> bool {
    let block_flow = matches!(
        style.display,
        Display::Block | Display::ListItem | Display::InlineBlock
    ) || (style.float != FloatSide::None
        && !matches!(
            style.display,
            Display::None | Display::Contents | Display::Flex | Display::InlineFlex
        ));
    block_flow
        && !style.grid.active
        && matches!(
            style.table.role,
            crate::style::TableRole::Other
                | crate::style::TableRole::Cell
                | crate::style::TableRole::Caption
        )
        && !crate::images::is_replaced(tag)
        && !matches!(
            tag,
            Some("input" | "textarea" | "select" | "button" | "br" | "img" | "iframe" | "video")
        )
}

/// 定位用到的节点内容。
pub(crate) enum Item<'a> {
    Text(&'a str),
    Elem {
        style: &'a ComputedStyle,
        tag: Option<&'a str>,
        /// 该元素自身也有 `::first-letter` 样式。
        first_letter: bool,
    },
    Skip,
}

/// 样式阶段（生成内容尚是宿主样式里的文字）与排版树阶段共用同一套定位算法。
pub(crate) trait Tree {
    type N: Copy;
    fn kids(&self, n: Self::N) -> Vec<Self::N>;
    fn item(&self, n: Self::N) -> Item<'_>;
    fn style(&self, n: Self::N) -> Option<&ComputedStyle>;
}

fn out_of_line(style: &ComputedStyle) -> bool {
    style.float != FloatSide::None || style.position.out_of_flow()
}

/// 展开 `display: contents`：它不生成盒，子节点直接参与父级流。
fn flat<T: Tree>(t: &T, n: T::N) -> Vec<T::N> {
    let mut out = Vec::new();
    for c in t.kids(n) {
        match t.item(c) {
            Item::Elem { style, .. } if style.display == Display::Contents => {
                out.extend(flat(t, c))
            }
            _ => out.push(c),
        }
    }
    out
}

fn collapsible_blank<T: Tree>(t: &T, parent: T::N, text: &str) -> bool {
    let preserve = t.style(parent).is_some_and(|s| {
        !matches!(
            s.white_space,
            WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
        )
    });
    !preserve
        && text
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C'))
}

enum Step<N> {
    Continue,
    Found(N, N),
    Fail,
}

fn visit<T: Tree>(
    t: &T,
    parent: T::N,
    nodes: &[T::N],
    state: &mut Leading,
    punctuation: &mut Option<(T::N, T::N)>,
) -> Step<T::N> {
    for &n in nodes {
        match t.item(n) {
            Item::Skip => {}
            Item::Text(text) => {
                let preserve = t
                    .style(parent)
                    .is_some_and(|s| preserves_breaks(s.white_space));
                if first_letter_length(text, preserve, state) > 0 {
                    if *state == Leading::Started {
                        punctuation.get_or_insert((n, parent));
                    } else {
                        return Step::Found(
                            punctuation.map_or(n, |p| p.0),
                            punctuation.map_or(parent, |p| p.1),
                        );
                    }
                } else if *state == Leading::Finished {
                    return Step::Fail;
                }
            }
            Item::Elem { style, tag, .. } => {
                if matches!(tag, Some("br" | "wbr")) {
                    return Step::Fail;
                }
                if style.display == Display::None || out_of_line(style) {
                    continue;
                }
                let inline_box = matches!(
                    style.display,
                    Display::Inline | Display::Contents | Display::Ruby | Display::RubyText
                ) && !crate::images::is_replaced(tag)
                    && !matches!(tag, Some("input" | "textarea" | "select" | "button"));
                if !inline_box {
                    // 原子行内盒（行内块、替换元素、控件）或行内里的块：没有可取的首字母。
                    return Step::Fail;
                }
                match visit(t, n, &flat(t, n), state, punctuation) {
                    Step::Continue => {}
                    found => return found,
                }
            }
        }
    }
    Step::Continue
}

/// 返回（首字母所在文本节点，它的父节点）。
pub(crate) fn locate<T: Tree>(t: &T, block: T::N) -> Option<(T::N, T::N)> {
    let mut parent = block;
    // FirstInFlowInlineDescendantForFirstLetter
    let (stay, start) = 'outer: loop {
        let kids = flat(t, parent);
        let mut next = None;
        for (i, &c) in kids.iter().enumerate() {
            match t.item(c) {
                Item::Skip => {}
                Item::Text(text) => {
                    // 块之间只含可折叠空白的文本不生成排版对象。
                    if !collapsible_blank(t, parent, text) {
                        break 'outer (parent, kids[i..].to_vec());
                    }
                }
                Item::Elem {
                    style,
                    tag,
                    first_letter,
                } => {
                    if style.display == Display::None || out_of_line(style) {
                        continue;
                    }
                    let inline_level = matches!(
                        style.display,
                        Display::Inline
                            | Display::InlineBlock
                            | Display::InlineFlex
                            | Display::Ruby
                            | Display::RubyText
                    );
                    if inline_level {
                        break 'outer (parent, kids[i..].to_vec());
                    }
                    if !can_have_first_line_or_letter(style, tag) || first_letter {
                        return None;
                    }
                    next = Some(c);
                    break;
                }
            }
        }
        parent = next?;
    };
    let mut state = Leading::NotStarted;
    let mut punctuation = None;
    match visit(t, stay, &start, &mut state, &mut punctuation) {
        Step::Found(text, parent) => Some((text, parent)),
        _ => None,
    }
}

/// 排版树（`expand` 之后，生成内容已是真实节点）。
struct Layout<'a> {
    tree: &'a DomTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
}

impl Tree for Layout<'_> {
    type N = NodeId;
    fn kids(&self, n: NodeId) -> Vec<NodeId> {
        self.tree.node(n).children.clone()
    }
    fn item(&self, n: NodeId) -> Item<'_> {
        match &self.tree.node(n).kind {
            NodeKind::Text(text) => Item::Text(text),
            NodeKind::Element { .. } => match self.styles.get(&n) {
                Some(style) => Item::Elem {
                    style,
                    tag: self.tree.tag_name(n),
                    first_letter: style.first_letter_style().is_some(),
                },
                None => Item::Skip,
            },
            _ => Item::Skip,
        }
    }
    fn style(&self, n: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(&n)
    }
}

/// 样式阶段的视图：块自身尚未写入 `out`，`::before` / `::after` 还只是宿主样式里的文字。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Virtual {
    Dom(NodeId),
    /// 宿主的生成内容盒（`true` 为 `::before`）。
    Gen(NodeId, bool),
    GenText(NodeId, bool),
}

pub(crate) struct Cascade<'a> {
    pub(crate) dom: &'a DomTree,
    pub(crate) out: &'a BTreeMap<NodeId, ComputedStyle>,
    pub(crate) block: NodeId,
    pub(crate) block_style: &'a ComputedStyle,
}

impl Cascade<'_> {
    fn host(&self, id: NodeId) -> Option<&ComputedStyle> {
        if id == self.block {
            Some(self.block_style)
        } else {
            self.out.get(&id)
        }
    }
    fn generated(
        &self,
        host: NodeId,
        before: bool,
    ) -> Option<&(super::Pseudo, super::generated::Text, ComputedStyle)> {
        let kind = if before {
            super::Pseudo::Before
        } else {
            super::Pseudo::After
        };
        self.host(host)?
            .generated
            .iter()
            .find(|(k, _, s)| *k == kind && s.display != Display::None)
    }
}

impl Tree for Cascade<'_> {
    type N = Virtual;
    fn kids(&self, n: Virtual) -> Vec<Virtual> {
        match n {
            Virtual::Dom(id) => {
                let mut kids = Vec::new();
                if self.generated(id, true).is_some() {
                    kids.push(Virtual::Gen(id, true));
                }
                kids.extend(self.dom.node(id).children.iter().map(|&c| Virtual::Dom(c)));
                if self.generated(id, false).is_some() {
                    kids.push(Virtual::Gen(id, false));
                }
                kids
            }
            Virtual::Gen(host, before) => vec![Virtual::GenText(host, before)],
            Virtual::GenText(..) => Vec::new(),
        }
    }
    fn item(&self, n: Virtual) -> Item<'_> {
        match n {
            Virtual::Dom(id) => match &self.dom.node(id).kind {
                NodeKind::Text(text) => Item::Text(text),
                NodeKind::Element { .. } => match self.host(id) {
                    Some(style) => Item::Elem {
                        style,
                        tag: self.dom.tag_name(id),
                        first_letter: id != self.block && style.first_letter_style().is_some(),
                    },
                    None => Item::Skip,
                },
                _ => Item::Skip,
            },
            Virtual::Gen(host, before) => match self.generated(host, before) {
                Some((_, _, style)) => Item::Elem {
                    style,
                    tag: None,
                    first_letter: false,
                },
                None => Item::Skip,
            },
            Virtual::GenText(host, before) => match self.generated(host, before) {
                Some((_, text, _)) => Item::Text(text.value()),
                None => Item::Skip,
            },
        }
    }
    fn style(&self, n: Virtual) -> Option<&ComputedStyle> {
        match n {
            Virtual::Dom(id) => self.host(id),
            Virtual::Gen(host, before) => self.generated(host, before).map(|g| &g.2),
            Virtual::GenText(..) => None,
        }
    }
}

/// 一次首字母拆分：`source` 保留剩余文字，`letter` 是新建的首字母文本节点。
#[derive(Debug, Clone)]
pub(crate) struct Split {
    pub(crate) source: NodeId,
    pub(crate) letter: NodeId,
    /// 拆分前的完整文本。
    pub(crate) text: String,
    /// 首字母片段的字节长度。
    pub(crate) letter_len: usize,
}

/// 在排版树中为 `block` 拆出首字母；找不到合格文字时不改动树。
pub(crate) fn split(
    tree: &mut DomTree,
    styles: &mut BTreeMap<NodeId, ComputedStyle>,
    block: NodeId,
    letter_style: &ComputedStyle,
) -> Option<Split> {
    let (text_id, parent) = locate(
        &Layout {
            tree: &*tree,
            styles: &*styles,
        },
        block,
    )?;
    let NodeKind::Text(full) = &tree.node(text_id).kind else {
        return None;
    };
    let full = full.clone();
    let parent_style = styles.get(&parent)?;
    let preserve = preserves_breaks(parent_style.white_space);
    let mut state = Leading::NotStarted;
    let mut len = first_letter_length(&full, preserve, &mut state);
    // Blink：行内父盒里只含标点的文本整段归首字母。
    if len == 0 && parent != block && parent_style.display == Display::Inline {
        len = full.len();
    }
    if len == 0 {
        return None;
    }
    let elem = tree.nodes.len();
    tree.nodes.push(DomNode {
        id: elem,
        parent: Some(parent),
        children: vec![elem + 1],
        kind: NodeKind::Element {
            tag: "::first-letter".into(),
            attrs: BTreeMap::new(),
        },
    });
    tree.nodes.push(DomNode {
        id: elem + 1,
        parent: Some(elem),
        children: Vec::new(),
        kind: NodeKind::Text(full[..len].to_owned()),
    });
    let siblings = &mut tree.nodes[parent].children;
    let at = siblings.iter().position(|&c| c == text_id)?;
    siblings.insert(at, elem);
    tree.nodes[text_id].kind = NodeKind::Text(full[len..].to_owned());
    styles.insert(elem, letter_style.clone());
    Some(Split {
        source: text_id,
        letter: elem + 1,
        text: full,
        letter_len: len,
    })
}

/// 把首字母片段与剩余片段的字素簇矩形并回源文本节点（只处理源 DOM 里的文本）。
pub(crate) fn merge_clusters(
    clusters: &mut BTreeMap<NodeId, TextNodeClusters>,
    splits: &[Split],
    source_len: usize,
) {
    for split in splits {
        let letter = clusters.remove(&split.letter);
        if split.source >= source_len {
            continue;
        }
        let rest = clusters.remove(&split.source);
        let slices = crate::text::segment_graphemes(&split.text);
        if slices.is_empty() {
            continue;
        }
        let mut rects = vec![Vec::new(); slices.len()];
        for (base, part) in [(0, letter), (split.letter_len, rest)] {
            let Some(part) = part else {
                continue;
            };
            for (slice, r) in part.slices.iter().zip(part.rects) {
                let at = base + slice.byte_start;
                let index = slices
                    .partition_point(|s| s.byte_start <= at)
                    .saturating_sub(1);
                rects[index].extend(r);
            }
        }
        clusters.insert(split.source, TextNodeClusters { slices, rects });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn len(text: &str) -> usize {
        first_letter_length(text, false, &mut Leading::NotStarted)
    }

    #[test]
    fn leading_spaces_and_punctuation_join_the_letter() {
        assert_eq!(len("  Hello"), 3);
        assert_eq!(len("\u{201C}Hi"), "\u{201C}H".len());
        // 开引号 + 空格 + 字母 + 句点与闭引号。
        assert_eq!(len("( A.) b"), "( A.)".len());
        // 首字母之后的普通空格是词分隔符，不再继续收标点。
        assert_eq!(len("A ."), 1);
        // 后随标点不收开标点 Ps 与连接号 Pd。
        assert_eq!(len("A(b"), 1);
        assert_eq!(len("A-b"), 1);
        assert_eq!(len("   "), 0);
    }

    #[test]
    fn grapheme_cluster_is_one_letter() {
        // e + 组合尖音符是一个字素簇。
        assert_eq!(len("e\u{301}tude"), "e\u{301}".len());
        // 汉字与随后的句号。
        assert_eq!(len("永。字"), "永。".len());
    }

    #[test]
    fn punctuation_only_text_carries_state() {
        let mut state = Leading::NotStarted;
        assert_eq!(first_letter_length("\u{300C}", false, &mut state), 3);
        assert_eq!(state, Leading::Started);
        assert_eq!(first_letter_length("字", false, &mut state), 3);
        assert_eq!(state, Leading::Finished);
    }

    #[test]
    fn preserved_newline_blocks_the_letter() {
        assert_eq!(
            first_letter_length("\nA", true, &mut Leading::NotStarted),
            0
        );
        assert_eq!(
            first_letter_length("\nA", false, &mut Leading::NotStarted),
            2
        );
    }
}
