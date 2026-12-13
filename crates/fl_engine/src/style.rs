//! CSS 样式解析、自定义属性（`var(--*)`）、`@font-face` 提取、选择器级联与计算值。
//!
//! 覆盖冒烟语料与查词弹窗核心子集，严格遵守 CSS 级联优先级：
//! UA 默认表 < 作者样式（`@layer` 分层规则 < 未分层规则；同层按特异度与出现顺序） < 行内 `style` 属性。
//!
//! 对照矩阵的基准字号 / 行高不在引擎里写死优先级：调用方按参考端提取器实际的注入方式
//! （[`MatrixInjection`]）把同一段 CSS 交给本模块，由层叠规则自然决定谁覆盖谁。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::dom::{DomTree, NodeId, NodeKind, StyleSource};
use crate::fonts::FontRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    Flex,
    Ruby,
    RubyText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Ltr,
    Rtl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WritingMode {
    HorizontalTb,
    VerticalRl,
    VerticalLr,
}

impl WritingMode {
    /// 是否为竖排书写模式（`vertical-rl` 或 `vertical-lr`）。
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::VerticalRl | Self::VerticalLr)
    }

    /// 块轴起、止边在物理边数组（上、右、下、左）中的下标。
    fn block_sides(self) -> (usize, usize) {
        match self {
            Self::HorizontalTb => (0, 2),
            Self::VerticalRl => (1, 3),
            Self::VerticalLr => (3, 1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Start,
    End,
    Left,
    Right,
    Center,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowWrap {
    Normal,
    BreakWord,
    Anywhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RubyPosition {
    Over,
    Under,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordBreak {
    Normal,
    KeepAll,
    BreakAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineBreak {
    Auto,
    Loose,
    Normal,
    Strict,
    Anywhere,
}

/// CSS Text 3 §3 `white-space`（断行层用：决定 `line-break: anywhere` 下哪些空白悬挂、
/// `nowrap` / `pre` 是否允许软换行）。级联与排版尚未实现该属性，排版一律按 `normal` 处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Nowrap,
    Pre,
    PreWrap,
    PreLine,
    BreakSpaces,
}

/// CSS Text 3 `hyphens`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hyphens {
    None,
    Manual,
    Auto,
}

/// CSS Flexbox `flex-direction`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

/// CSS Flexbox `justify-content`（基础子集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// CSS Flexbox `align-items` / `align-self`（基础子集；`Auto` 只用于 `align-self`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignItems {
    Auto,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
}

/// 矩阵基准字号 / 行高注入方式：必须与生成参考答案的提取器一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatrixInjection {
    /// main 的 `extract.mjs`（#22 合入后）：`adoptedStyleSheets` 注入
    /// `@layer __fl_matrix_base { :where(html) { ... } }`（作者来源、具名层、特异度 0，不改 DOM）。
    Layer,
    /// #22 之前 main 版 `extract.mjs` 的写法：在 `<head>` 最前插入普通 `<style>`（作者来源、未分层、
    /// 出现顺序最早，DOM 里 `head` 多出一个子元素）。
    StyleElement,
    /// 不注入（根元素取 CSS 初始值）。
    None,
}

impl MatrixInjection {
    /// 命令行取值：`layer` / `style-element` / `none`。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "layer" => Some(Self::Layer),
            "style-element" => Some(Self::StyleElement),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// 生成与提取器逐字一致的注入 CSS 文本。
    pub fn css(self, font_size_px: f64, line_height: &str) -> Option<String> {
        match self {
            Self::Layer => Some(format!(
                "@layer __fl_matrix_base {{ :where(html) {{ font-size: {font_size_px}px; line-height: {line_height}; }} }}"
            )),
            Self::StyleElement => Some(format!(
                "html{{font-size:{font_size_px}px;line-height:{line_height}}}"
            )),
            Self::None => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    Number(f64),
    LengthPx(f64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LengthOrAuto {
    Auto,
    Px(f64),
    Percent(f64),
}

/// 行内轴的最大内容尺寸。百分比留到布局时按包含块的同行内轴尺寸解析；固有尺寸关键字
/// （CSS Sizing 3 §3.2）留到布局时按元素内容区的 min-content / max-content 解析。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MaxSize {
    None,
    Px(f64),
    Percent(f64),
    MinContent,
    MaxContent,
    FitContent,
}

impl MaxSize {
    /// 是否为固有尺寸关键字，解析时需要元素内容区的 `(min-content, max-content)`。
    pub fn is_intrinsic(self) -> bool {
        matches!(self, Self::MinContent | Self::MaxContent | Self::FitContent)
    }

    /// 不需要固有尺寸的解析：关键字视为不限制（调用方无法提供固有尺寸时使用）。
    pub fn resolve(self, containing: f64) -> Option<f64> {
        self.resolve_optional(Some(containing))
    }

    pub fn resolve_optional(self, containing: Option<f64>) -> Option<f64> {
        self.resolve_with(containing, None, None)
    }

    /// 完整解析。`intrinsic` 为元素内容区的 `(min-content, max-content)` 行内尺寸，
    /// `avail` 为 `fit-content` 用的可用内容区尺寸（拉伸适配尺寸）；不确定时按 max-content。
    pub fn resolve_with(
        self,
        containing: Option<f64>,
        intrinsic: Option<(f64, f64)>,
        avail: Option<f64>,
    ) -> Option<f64> {
        match self {
            Self::None => None,
            Self::Px(px) => Some(px),
            Self::Percent(p) => containing.map(|c| c * p / 100.0),
            Self::MinContent => intrinsic.map(|(min, _)| min),
            Self::MaxContent => intrinsic.map(|(_, max)| max),
            Self::FitContent => intrinsic.map(|(min, max)| match avail {
                Some(a) => max.min(min.max(a)),
                None => max,
            }),
        }
    }

    pub fn clamp(self, size: f64, containing: f64) -> f64 {
        self.resolve(containing).map_or(size, |max| size.min(max))
    }

    pub fn clamp_optional(self, size: f64, containing: Option<f64>) -> f64 {
        self.resolve_optional(containing)
            .map_or(size, |max| size.min(max))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextCombineUpright {
    None,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSpacingTrim {
    Normal,
    SpaceAll,
    TrimStart,
}

/// 解析 `text-emphasis-position` 的 `[ over | under ] && [ right | left ]?`；不合语法返回 `None`。
fn parse_text_emphasis_position(val: &str) -> Option<TextEmphasisPosition> {
    let mut horizontal: Option<bool> = None;
    let mut vertical: Option<bool> = None;
    for tok in val.split_ascii_whitespace() {
        let (slot, under_or_left) = match tok.to_ascii_lowercase().as_str() {
            "over" => (&mut horizontal, false),
            "under" => (&mut horizontal, true),
            "right" => (&mut vertical, false),
            "left" => (&mut vertical, true),
            _ => return None,
        };
        if slot.replace(under_or_left).is_some() {
            return None;
        }
    }
    Some(TextEmphasisPosition {
        horizontal_under: horizontal?,
        vertical_left: vertical.unwrap_or(false),
    })
}

/// CSS Text Decoration 4 `text-emphasis-position`：分别记录横排（over/under）与竖排（right/left）的着重号位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextEmphasisPosition {
    pub horizontal_under: bool,
    pub vertical_left: bool,
}

impl TextEmphasisPosition {
    /// 按书写方向返回着重号是否位于逻辑 over 侧（横排为 over，竖排 `vertical-rl` 为 right）。
    pub fn is_over(self, vertical: bool) -> bool {
        if vertical {
            !self.vertical_left
        } else {
            !self.horizontal_under
        }
    }
}

/// 单个元素的计算样式（ComputedStyle）。
#[derive(Debug, Clone)]
pub struct ComputedStyle {
    pub display: Display,
    pub direction: Direction,
    pub writing_mode: WritingMode,
    pub font_family: Vec<String>,
    pub font_size: f64,
    pub font_weight: u16,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub text_align_last: Option<TextAlign>,
    pub text_transform: TextTransform,
    pub word_break: WordBreak,
    pub overflow_wrap: OverflowWrap,
    pub line_break: LineBreak,
    pub ruby_position: RubyPosition,
    pub text_combine_upright: TextCombineUpright,
    pub text_spacing_trim: TextSpacingTrim,
    pub text_emphasis: Option<String>,
    pub text_emphasis_position: TextEmphasisPosition,
    pub letter_spacing: f64,
    pub word_spacing: f64,
    pub color: [u8; 4],
    pub background_color: [u8; 4],
    pub text_underline: bool,
    pub text_overline: bool,
    pub text_line_through: bool,
    pub width: LengthOrAuto,
    pub height: LengthOrAuto,
    pub max_inline_size: MaxSize,
    pub margin: [f64; 4],       // top, right, bottom, left
    pub padding: [f64; 4],      // top, right, bottom, left
    pub border_width: [f64; 4], // top, right, bottom, left
    pub border_color: [u8; 4],
    pub gap: f64,
    pub row_gap: f64,
    pub hyphens: Hyphens,
    pub flex_direction: FlexDirection,
    pub flex_wrap: bool,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_self: AlignItems,
    pub flex_grow: f64,
    pub flex_shrink: f64,
    pub flex_basis: LengthOrAuto,
    pub custom_props: BTreeMap<String, String>,
}

impl ComputedStyle {
    fn root_default(base_font_size: f64, base_line_height: LineHeight) -> Self {
        Self {
            display: Display::Block,
            direction: Direction::Ltr,
            writing_mode: WritingMode::HorizontalTb,
            font_family: Vec::new(),
            font_size: base_font_size,
            font_weight: 400,
            line_height: base_line_height,
            text_align: TextAlign::Start,
            text_align_last: None,
            text_transform: TextTransform::None,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            line_break: LineBreak::Auto,
            ruby_position: RubyPosition::Over,
            text_combine_upright: TextCombineUpright::None,
            text_spacing_trim: TextSpacingTrim::Normal,
            text_emphasis: None,
            text_emphasis_position: TextEmphasisPosition::default(),
            letter_spacing: 0.0,
            word_spacing: 0.0,
            color: [0, 0, 0, 255],
            background_color: [0, 0, 0, 0],
            text_underline: false,
            text_overline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            height: LengthOrAuto::Auto,
            max_inline_size: MaxSize::None,
            margin: [0.0; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_color: [0, 0, 0, 255],
            gap: 0.0,
            row_gap: 0.0,
            hyphens: Hyphens::Manual,
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            align_self: AlignItems::Auto,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: LengthOrAuto::Auto,
            custom_props: BTreeMap::new(),
        }
    }

    fn inherit_from(parent: &ComputedStyle) -> Self {
        Self {
            display: Display::Inline,
            direction: parent.direction,
            writing_mode: parent.writing_mode,
            font_family: parent.font_family.clone(),
            font_size: parent.font_size,
            font_weight: parent.font_weight,
            line_height: parent.line_height,
            text_align: parent.text_align,
            text_align_last: parent.text_align_last,
            text_transform: parent.text_transform,
            word_break: parent.word_break,
            overflow_wrap: parent.overflow_wrap,
            line_break: parent.line_break,
            ruby_position: parent.ruby_position,
            text_combine_upright: parent.text_combine_upright,
            text_spacing_trim: parent.text_spacing_trim,
            text_emphasis: parent.text_emphasis.clone(),
            text_emphasis_position: parent.text_emphasis_position,
            letter_spacing: parent.letter_spacing,
            word_spacing: parent.word_spacing,
            color: parent.color,
            background_color: [0, 0, 0, 0],
            text_underline: false,
            text_overline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            height: LengthOrAuto::Auto,
            max_inline_size: MaxSize::None,
            margin: [0.0; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_color: parent.color,
            gap: 0.0,
            row_gap: 0.0,
            hyphens: parent.hyphens,
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            align_self: AlignItems::Auto,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: LengthOrAuto::Auto,
            custom_props: parent.custom_props.clone(),
        }
    }
}

/// 样式来源层（从低到高）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Ua = 0,
    Author = 1,
}

/// 未分层规则的层序（CSS Cascade 5：普通声明里未分层规则高于任何具名层）。
const UNLAYERED: u32 = u32::MAX;

#[derive(Debug, Clone)]
struct StyleRule {
    origin: Origin,
    /// 级联层序号（按层名首次出现顺序递增；未分层为 [`UNLAYERED`]）。
    layer: u32,
    order: usize,
    selector: Selector,
    decls: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
struct Selector {
    /// 复合选择器链（按从左到右；相邻关系为后代或直接子代）。
    parts: Vec<(Combinator, SimpleSelector)>,
    specificity: (u32, u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    None,
    Descendant,
    Child,
}

#[derive(Debug, Clone, Default)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
    root_pseudo: bool,
    /// `:where(...)` 内的备选复合选择器（任一匹配即可，不计特异度）。
    where_alternatives: Vec<SimpleSelector>,
    unsupported: bool,
}

/// 已解析的样式表集合（含收集到的 `@font-face` 与规则列表）。
pub struct StyleEngine {
    rules: Vec<StyleRule>,
    next_order: usize,
    layer_names: Vec<String>,
}

/// 按文档顺序解析 `<link>` 与 `<style>`，加载 `@font-face` 锁定字体并返回样式引擎。
///
/// `adopted_css` 对应 `document.adoptedStyleSheets`：作者来源，出现顺序排在全部文档样式表之后
/// （main 的提取器用它注入 `@layer` 矩阵基准层）。
pub fn load_document_styles(
    dom: &DomTree,
    base_dir: &Path,
    adopted_css: Option<&str>,
    fonts: &mut FontRegistry,
) -> Result<StyleEngine, String> {
    let mut engine = StyleEngine {
        rules: Vec::new(),
        next_order: 0,
        layer_names: Vec::new(),
    };

    // 1. UA 默认样式表（对齐 Chromium html.css 核心块/行内/外边距规则）。
    engine.parse_stylesheet(UA_STYLESHEET, Origin::Ua, UNLAYERED, base_dir, fonts)?;

    // 2. 文档样式表，严格按文档顺序（含 main 版提取器插入到 <head> 最前的 <style>）。
    for source in dom.stylesheet_sources() {
        match source {
            StyleSource::Link(href) => {
                let css_path = resolve_local_path(base_dir, &href);
                let css_text = fs::read_to_string(&css_path)
                    .map_err(|e| format!("读不到样式表 {}：{e}", css_path.display()))?;
                let css_dir = css_path.parent().unwrap_or(base_dir);
                engine.parse_stylesheet(&css_text, Origin::Author, UNLAYERED, css_dir, fonts)?;
            }
            StyleSource::Inline(css_text) => {
                engine.parse_stylesheet(&css_text, Origin::Author, UNLAYERED, base_dir, fonts)?;
            }
        }
    }

    // 3. adoptedStyleSheets（排在文档样式表之后）。
    if let Some(css) = adopted_css {
        engine.parse_stylesheet(css, Origin::Author, UNLAYERED, base_dir, fonts)?;
    }

    Ok(engine)
}

impl StyleEngine {
    /// 取（必要时登记）具名级联层的序号。
    fn layer_index(&mut self, name: &str) -> u32 {
        if let Some(pos) = self.layer_names.iter().position(|n| n == name) {
            return pos as u32;
        }
        self.layer_names.push(name.to_owned());
        (self.layer_names.len() - 1) as u32
    }

    fn parse_stylesheet(
        &mut self,
        css: &str,
        origin: Origin,
        layer: u32,
        css_dir: &Path,
        fonts: &mut FontRegistry,
    ) -> Result<(), String> {
        let cleaned = strip_css_comments(css);
        let mut i: usize = 0;
        let bytes = cleaned.as_bytes();

        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            // 语句式 at 规则（`@layer a, b;`、`@import ...;`）：以 `;` 结束、没有块。
            if bytes[i] == b'@' {
                let semi = cleaned[i..].find(';');
                let brace = cleaned[i..].find('{');
                if let Some(semi_pos) = semi {
                    if brace.is_none_or(|b| semi_pos < b) {
                        let stmt = cleaned[i..i + semi_pos].trim();
                        if let Some(names) = stmt.strip_prefix("@layer") {
                            for name in names.split(',') {
                                let n = name.trim();
                                if !n.is_empty() {
                                    self.layer_index(n);
                                }
                            }
                        }
                        i += semi_pos + 1;
                        continue;
                    }
                }
            }
            let Some(open) = cleaned[i..].find('{') else {
                break;
            };
            let header = cleaned[i..i + open].trim();
            let body_start = i + open + 1;
            let Some(body_len) = find_matching_brace(&cleaned[body_start..]) else {
                break;
            };
            let body = cleaned[body_start..body_start + body_len].trim();
            i = body_start + body_len + 1;

            if header.eq_ignore_ascii_case("@font-face") {
                let decls = parse_declarations(body);
                let mut family: Option<String> = None;
                let mut url: Option<String> = None;
                for (k, v) in decls {
                    if k == "font-family" {
                        family = Some(unquote(&v).to_owned());
                    } else if k == "src" {
                        url = extract_first_url(&v);
                    }
                }
                if let (Some(fam), Some(u)) = (family, url) {
                    let font_path = resolve_local_path(css_dir, &u);
                    fonts.load_file(&fam, &font_path)?;
                }
                continue;
            }
            if let Some(layer_name) = header.strip_prefix("@layer") {
                // 块式 `@layer name { ... }`：内部规则归入该层（每个匿名层各自独立）。
                let name = layer_name.trim();
                let idx = if name.is_empty() {
                    let anon = format!("__anon_{}", self.layer_names.len());
                    self.layer_index(&anon)
                } else {
                    self.layer_index(name)
                };
                self.parse_stylesheet(body, origin, idx, css_dir, fonts)?;
                continue;
            }
            if header.starts_with('@') {
                continue;
            }

            let decls = parse_declarations(body);
            if decls.is_empty() {
                continue;
            }
            for sel_str in header.split(',') {
                let sel = parse_selector(sel_str.trim());
                if sel.parts.is_empty() || sel.parts.iter().any(|(_, s)| s.unsupported) {
                    continue;
                }
                let order = self.next_order;
                self.next_order += 1;
                self.rules.push(StyleRule {
                    origin,
                    layer,
                    order,
                    selector: sel,
                    decls: decls.clone(),
                });
            }
        }
        Ok(())
    }

    /// 为整棵 DOM 树计算所有元素节点的 `ComputedStyle`。
    ///
    /// 根元素从 CSS 初始值出发（`font-size: medium` = 16px、`line-height: normal`）；
    /// 矩阵基准值只经由注入的样式表参与层叠。
    pub fn compute_tree(&self, dom: &DomTree) -> BTreeMap<NodeId, ComputedStyle> {
        let mut styles: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
        if let Some(root) = dom.document_element() {
            let root_style = ComputedStyle::root_default(INITIAL_FONT_SIZE_PX, LineHeight::Normal);
            self.compute_node(dom, root, &root_style, INITIAL_FONT_SIZE_PX, &mut styles);
        }
        styles
    }

    fn compute_node(
        &self,
        dom: &DomTree,
        id: NodeId,
        parent_style: &ComputedStyle,
        root_font_size: f64,
        out: &mut BTreeMap<NodeId, ComputedStyle>,
    ) {
        let is_root = dom.document_element() == Some(id);
        let mut style = if is_root {
            parent_style.clone()
        } else {
            ComputedStyle::inherit_from(parent_style)
        };

        // 处理 HTML `dir="rtl" | "ltr"` 呈现属性（优先级等同低层作者提示，会被 CSS direction 覆盖）。
        if let Some(dir) = dom.attr(id, "dir") {
            if dir.eq_ignore_ascii_case("rtl") {
                style.direction = Direction::Rtl;
            } else if dir.eq_ignore_ascii_case("ltr") {
                style.direction = Direction::Ltr;
            }
        }

        type CascadeKey = (Origin, u32, (u32, u32, u32), usize);
        type MatchedRule<'r> = (CascadeKey, &'r [(String, String)]);
        let mut matched: Vec<MatchedRule<'_>> = Vec::new();
        for rule in &self.rules {
            if matches_selector(dom, id, &rule.selector) {
                matched.push((
                    (
                        rule.origin,
                        rule.layer,
                        rule.selector.specificity,
                        rule.order,
                    ),
                    &rule.decls,
                ));
            }
        }
        // 层叠排序：来源 → 级联层 → 特异度 → 出现顺序（后者覆盖前者）。
        matched.sort_by_key(|&(key, _)| key);

        let inline_decls = dom
            .attr(id, "style")
            .map(parse_declarations)
            .unwrap_or_default();

        // 第一遍：收集自定义属性 `--*`（含继承与本节点声明）。
        for (_, decls) in &matched {
            for (k, v) in *decls {
                if k.starts_with("--") {
                    style.custom_props.insert(k.clone(), v.clone());
                }
            }
        }
        for (k, v) in &inline_decls {
            if k.starts_with("--") {
                style.custom_props.insert(k.clone(), v.clone());
            }
        }

        // 第二遍：先应用 `font-size`、`writing-mode`、`direction`，使后续 `em` 与逻辑外边距基于最终书写方向计算。
        let parent_fs = parent_style.font_size;
        let apply_early = |style: &mut ComputedStyle, k: &str, raw_v: &str| {
            let resolved = resolve_vars(raw_v, &style.custom_props);
            match k {
                "font-size" => {
                    if let Some(px) = parse_font_size(&resolved, parent_fs, root_font_size) {
                        style.font_size = px;
                    }
                }
                "writing-mode" => {
                    style.writing_mode = match resolved.trim().to_ascii_lowercase().as_str() {
                        "horizontal-tb" => WritingMode::HorizontalTb,
                        "vertical-rl" => WritingMode::VerticalRl,
                        "vertical-lr" => WritingMode::VerticalLr,
                        _ => style.writing_mode,
                    };
                }
                "direction" => {
                    let val = resolved.trim();
                    if val.eq_ignore_ascii_case("rtl") {
                        style.direction = Direction::Rtl;
                    } else if val.eq_ignore_ascii_case("ltr") {
                        style.direction = Direction::Ltr;
                    }
                }
                _ => {}
            }
        };
        for (_, decls) in &matched {
            for (k, v) in *decls {
                apply_early(&mut style, k, v);
            }
        }
        for (k, v) in &inline_decls {
            apply_early(&mut style, k, v);
        }

        let cur_root_fs = if is_root {
            style.font_size
        } else {
            root_font_size
        };

        // 第三遍：应用全部其余 CSS 声明。
        for (_, decls) in &matched {
            for (k, v) in *decls {
                if !matches!(k.as_str(), "font-size" | "writing-mode" | "direction")
                    && !k.starts_with("--")
                {
                    let resolved = resolve_vars(v, &style.custom_props);
                    apply_declaration(&mut style, k, &resolved, cur_root_fs);
                }
            }
        }
        for (k, v) in &inline_decls {
            if !matches!(k.as_str(), "font-size" | "writing-mode" | "direction")
                && !k.starts_with("--")
            {
                let resolved = resolve_vars(v, &style.custom_props);
                apply_declaration(&mut style, k, &resolved, cur_root_fs);
            }
        }

        // 对齐 Blink `LayoutUnit(float)`：盒模型外边距/内边距/边框宽度按 1/64 CSS px 截断量化。
        for edge in &mut style.margin {
            *edge = (*edge * 64.0).trunc() / 64.0;
        }
        for edge in &mut style.padding {
            *edge = (*edge * 64.0).trunc() / 64.0;
        }
        for edge in &mut style.border_width {
            *edge = (*edge * 64.0).trunc() / 64.0;
        }

        out.insert(id, style.clone());
        for &child in &dom.node(id).children {
            if matches!(dom.node(child).kind, NodeKind::Element { .. }) {
                self.compute_node(dom, child, &style, cur_root_fs, out);
            }
        }
    }
}

/// 纵中横的宽度受当前生效的上、下划线限制。装饰线沿盒树传播，子元素的
/// `none` 不会取消祖先画的线，但行内原子盒只向内部传播它自身的装饰线。
pub(crate) fn has_text_combine_decoration(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    id: NodeId,
) -> bool {
    let mut current = Some(id);
    while let Some(elem) = current {
        let Some(style) = styles.get(&elem) else {
            break;
        };
        if style.text_underline || style.text_overline {
            return true;
        }
        if style.display == Display::InlineBlock {
            break;
        }
        current = dom.node(elem).parent;
    }
    false
}

/// CSS `font-size` 初始值 `medium`（Chromium 默认 16px）。
const INITIAL_FONT_SIZE_PX: f64 = 16.0;

/// Chromium UA 默认样式表核心子集（块级默认外边距采用逻辑属性，自动适配竖排）。
const UA_STYLESHEET: &str = r#"
head, title, meta, link, style, script, template, noscript, rp { display: none; }
html, body, div, p, ul, ol, li, h1, h2, h3, h4, h5, h6, section, article, main, header, footer, blockquote, pre { display: block; }
body { margin: 8px; }
p { margin-block-start: 1em; margin-block-end: 1em; }
h1 { font-size: 2em; font-weight: 700; margin-block-start: 0.67em; margin-block-end: 0.67em; }
h2 { font-size: 1.5em; font-weight: 700; margin-block-start: 0.83em; margin-block-end: 0.83em; }
b, strong { font-weight: 700; }
u { text-decoration: underline; }
s, del { text-decoration: line-through; }
ruby { display: ruby; }
rt { display: ruby-text; font-size: 50%; }
"#;

fn apply_declaration(style: &mut ComputedStyle, key: &str, value: &str, root_fs: f64) {
    let val = value.trim();
    let em = style.font_size;
    match key {
        "display" => {
            style.display = match val.to_ascii_lowercase().as_str() {
                "none" => Display::None,
                "block" => Display::Block,
                "inline" => Display::Inline,
                "inline-block" => Display::InlineBlock,
                "flex" => Display::Flex,
                "ruby" => Display::Ruby,
                "ruby-text" => Display::RubyText,
                _ => style.display,
            };
        }
        "direction" => {
            if val.eq_ignore_ascii_case("rtl") {
                style.direction = Direction::Rtl;
            } else if val.eq_ignore_ascii_case("ltr") {
                style.direction = Direction::Ltr;
            }
        }
        "writing-mode" => {
            style.writing_mode = match val.to_ascii_lowercase().as_str() {
                "horizontal-tb" => WritingMode::HorizontalTb,
                "vertical-rl" => WritingMode::VerticalRl,
                "vertical-lr" => WritingMode::VerticalLr,
                _ => style.writing_mode,
            };
        }
        "font-family" => {
            let stack: Vec<String> = val
                .split(',')
                .map(|s| unquote(s).to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if !stack.is_empty() {
                style.font_family = stack;
            }
        }
        "font-weight" => {
            if val.eq_ignore_ascii_case("bold") {
                style.font_weight = 700;
            } else if val.eq_ignore_ascii_case("normal") {
                style.font_weight = 400;
            } else if let Ok(n) = val.parse::<u16>() {
                style.font_weight = n.clamp(100, 900);
            }
        }
        "line-height" => {
            if let Some(lh) = parse_line_height(val, em) {
                style.line_height = lh;
            }
        }
        "text-align" => {
            if let Some(a) = parse_text_align(val) {
                style.text_align = a;
            }
        }
        "text-align-last" => {
            if val.eq_ignore_ascii_case("auto") {
                style.text_align_last = None;
            } else if let Some(a) = parse_text_align(val) {
                style.text_align_last = Some(a);
            }
        }
        "text-transform" => {
            style.text_transform = match val.to_ascii_lowercase().as_str() {
                "none" => TextTransform::None,
                "uppercase" => TextTransform::Uppercase,
                "lowercase" => TextTransform::Lowercase,
                "capitalize" => TextTransform::Capitalize,
                _ => style.text_transform,
            };
        }
        "word-break" => {
            style.word_break = match val.to_ascii_lowercase().as_str() {
                "normal" => WordBreak::Normal,
                "keep-all" => WordBreak::KeepAll,
                "break-all" => WordBreak::BreakAll,
                _ => style.word_break,
            };
        }
        "overflow-wrap" | "word-wrap" => {
            style.overflow_wrap = match val.to_ascii_lowercase().as_str() {
                "normal" => OverflowWrap::Normal,
                "break-word" => OverflowWrap::BreakWord,
                "anywhere" => OverflowWrap::Anywhere,
                _ => style.overflow_wrap,
            };
        }
        "ruby-position" => {
            let lower = val.to_ascii_lowercase();
            if lower.contains("under") {
                style.ruby_position = RubyPosition::Under;
            } else if lower.contains("over") {
                style.ruby_position = RubyPosition::Over;
            }
        }
        "line-break" => {
            style.line_break = match val.to_ascii_lowercase().as_str() {
                "auto" => LineBreak::Auto,
                "loose" => LineBreak::Loose,
                "normal" => LineBreak::Normal,
                "strict" => LineBreak::Strict,
                "anywhere" => LineBreak::Anywhere,
                _ => style.line_break,
            };
        }
        "text-combine-upright" => {
            style.text_combine_upright = match val.to_ascii_lowercase().as_str() {
                "all" => TextCombineUpright::All,
                "none" => TextCombineUpright::None,
                _ => style.text_combine_upright,
            };
        }
        "text-spacing-trim" => {
            style.text_spacing_trim = match val.to_ascii_lowercase().as_str() {
                "normal" => TextSpacingTrim::Normal,
                "space-all" => TextSpacingTrim::SpaceAll,
                "trim-start" => TextSpacingTrim::TrimStart,
                _ => style.text_spacing_trim,
            };
        }
        "text-emphasis" | "text-emphasis-style" => {
            if val.eq_ignore_ascii_case("none") {
                style.text_emphasis = None;
            } else {
                style.text_emphasis = Some(val.to_owned());
            }
        }
        "text-emphasis-position" => {
            // 语法 `[ over | under ] && [ right | left ]?`（顺序不限，竖排默认 right）；
            // 不合语法的整条声明作废（保留继承值），`initial` 回到 `over right`。
            if val.eq_ignore_ascii_case("initial") {
                style.text_emphasis_position = TextEmphasisPosition::default();
            } else if let Some(pos) = parse_text_emphasis_position(val) {
                style.text_emphasis_position = pos;
            }
        }
        "letter-spacing" => {
            if val.eq_ignore_ascii_case("normal") {
                style.letter_spacing = 0.0;
            } else if let Some(px) = parse_length_px(val, em, root_fs) {
                style.letter_spacing = px;
            }
        }
        "word-spacing" => {
            if val.eq_ignore_ascii_case("normal") {
                style.word_spacing = 0.0;
            } else if let Some(px) = parse_length_px(val, em, root_fs) {
                style.word_spacing = px;
            }
        }
        "text-decoration" | "text-decoration-line" => {
            // 同一元素的后一个声明替换整组线型，不与先前声明相加。
            let has_line = |line: &str| {
                val.split_ascii_whitespace()
                    .any(|s| s.eq_ignore_ascii_case(line))
            };
            style.text_underline = has_line("underline");
            style.text_overline = has_line("overline");
            style.text_line_through = has_line("line-through");
        }
        "color" => {
            if let Some(c) = parse_color(val) {
                style.color = c;
            }
        }
        "background" | "background-color" => {
            if let Some(c) = parse_color(val) {
                style.background_color = c;
            }
        }
        "max-inline-size" => {
            let keyword = match val.trim().to_ascii_lowercase().as_str() {
                "none" => Some(MaxSize::None),
                "min-content" => Some(MaxSize::MinContent),
                "max-content" => Some(MaxSize::MaxContent),
                "fit-content" => Some(MaxSize::FitContent),
                _ => None,
            };
            if let Some(k) = keyword {
                style.max_inline_size = k;
            } else {
                match parse_length_or_auto(val, em, root_fs) {
                    Some(LengthOrAuto::Px(px)) if px.is_finite() && px >= 0.0 => {
                        style.max_inline_size = MaxSize::Px(px);
                    }
                    Some(LengthOrAuto::Percent(p)) if p.is_finite() && p >= 0.0 => {
                        style.max_inline_size = MaxSize::Percent(p);
                    }
                    _ => {}
                }
            }
        }
        "width" => {
            if let Some(l) = parse_length_or_auto(val, em, root_fs) {
                style.width = l;
            }
        }
        "height" => {
            if let Some(l) = parse_length_or_auto(val, em, root_fs) {
                style.height = l;
            }
        }
        // CSS Logical Properties and Values Level 1 §4.1：按书写模式映射逻辑尺寸至物理宽高。
        "inline-size" => {
            if let Some(l) = parse_length_or_auto(val, em, root_fs) {
                match style.writing_mode {
                    WritingMode::HorizontalTb => style.width = l,
                    WritingMode::VerticalRl | WritingMode::VerticalLr => style.height = l,
                }
            }
        }
        "block-size" => {
            if let Some(l) = parse_length_or_auto(val, em, root_fs) {
                match style.writing_mode {
                    WritingMode::HorizontalTb => style.height = l,
                    WritingMode::VerticalRl | WritingMode::VerticalLr => style.width = l,
                }
            }
        }
        "margin" => {
            if let Some(edges) = parse_box_edges(val, em, root_fs) {
                style.margin = edges;
            }
        }
        "margin-top" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.margin[0] = px;
            }
        }
        "margin-right" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.margin[1] = px;
            }
        }
        "margin-bottom" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.margin[2] = px;
            }
        }
        "margin-left" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.margin[3] = px;
            }
        }
        "margin-block-start" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.margin[style.writing_mode.block_sides().0] = px;
            }
        }
        "margin-block-end" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.margin[style.writing_mode.block_sides().1] = px;
            }
        }
        "margin-inline-start" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                let idx = match style.writing_mode {
                    WritingMode::HorizontalTb => {
                        if style.direction == Direction::Rtl {
                            1
                        } else {
                            3
                        }
                    }
                    WritingMode::VerticalRl | WritingMode::VerticalLr => 0,
                };
                style.margin[idx] = px;
            }
        }
        "margin-inline-end" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                let idx = match style.writing_mode {
                    WritingMode::HorizontalTb => {
                        if style.direction == Direction::Rtl {
                            3
                        } else {
                            1
                        }
                    }
                    WritingMode::VerticalRl | WritingMode::VerticalLr => 2,
                };
                style.margin[idx] = px;
            }
        }
        "padding" => {
            if let Some(edges) = parse_box_edges(val, em, root_fs) {
                style.padding = edges;
            }
        }
        "padding-top" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.padding[0] = px;
            }
        }
        "padding-right" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.padding[1] = px;
            }
        }
        "padding-bottom" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.padding[2] = px;
            }
        }
        "padding-left" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.padding[3] = px;
            }
        }
        "border" => {
            for token in val.split_ascii_whitespace() {
                if let Some(px) = parse_length_px(token, em, root_fs) {
                    style.border_width = [px; 4];
                } else if let Some(c) = parse_color(token) {
                    style.border_color = c;
                }
            }
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" | "border-block-start"
        | "border-block-end" => {
            let side = match key {
                "border-top" => 0,
                "border-right" => 1,
                "border-bottom" => 2,
                "border-block-start" => style.writing_mode.block_sides().0,
                "border-block-end" => style.writing_mode.block_sides().1,
                _ => 3,
            };
            for token in val.split_ascii_whitespace() {
                if let Some(px) = parse_length_px(token, em, root_fs) {
                    style.border_width[side] = px;
                } else if let Some(c) = parse_color(token) {
                    style.border_color = c;
                }
            }
        }
        "gap" => {
            // `gap: <row-gap> <column-gap>?`
            let mut parts = val.split_ascii_whitespace();
            if let Some(row) = parts.next().and_then(|t| parse_length_px(t, em, root_fs)) {
                let col = parts
                    .next()
                    .and_then(|t| parse_length_px(t, em, root_fs))
                    .unwrap_or(row);
                style.row_gap = row;
                style.gap = col;
            }
        }
        "column-gap" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.gap = px;
            }
        }
        "row-gap" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.row_gap = px;
            }
        }
        "hyphens" | "-webkit-hyphens" => {
            style.hyphens = match val.to_ascii_lowercase().as_str() {
                "none" => Hyphens::None,
                "manual" => Hyphens::Manual,
                "auto" => Hyphens::Auto,
                _ => style.hyphens,
            };
        }
        "flex-direction" => {
            style.flex_direction = match val.to_ascii_lowercase().as_str() {
                "row" => FlexDirection::Row,
                "row-reverse" => FlexDirection::RowReverse,
                "column" => FlexDirection::Column,
                "column-reverse" => FlexDirection::ColumnReverse,
                _ => style.flex_direction,
            };
        }
        "flex-wrap" => {
            match val.to_ascii_lowercase().as_str() {
                "nowrap" => style.flex_wrap = false,
                "wrap" => style.flex_wrap = true,
                _ => {}
            };
        }
        "justify-content" => {
            style.justify_content = match val.to_ascii_lowercase().as_str() {
                "flex-start" | "start" | "normal" | "left" => JustifyContent::FlexStart,
                "flex-end" | "end" | "right" => JustifyContent::FlexEnd,
                "center" => JustifyContent::Center,
                "space-between" => JustifyContent::SpaceBetween,
                "space-around" => JustifyContent::SpaceAround,
                "space-evenly" => JustifyContent::SpaceEvenly,
                _ => style.justify_content,
            };
        }
        "align-items" => {
            if let Some(a) = parse_align(val) {
                if a != AlignItems::Auto {
                    style.align_items = a;
                }
            }
        }
        "align-self" => {
            if let Some(a) = parse_align(val) {
                style.align_self = a;
            }
        }
        "flex-grow" => {
            if let Ok(n) = val.parse::<f64>() {
                if n.is_finite() && n >= 0.0 {
                    style.flex_grow = n;
                }
            }
        }
        "flex-shrink" => {
            if let Ok(n) = val.parse::<f64>() {
                if n.is_finite() && n >= 0.0 {
                    style.flex_shrink = n;
                }
            }
        }
        "flex-basis" => {
            if let Some(l) = parse_length_or_auto(val, em, root_fs) {
                style.flex_basis = l;
            }
        }
        "flex" => {
            // CSS Flexbox §7.1.1：`none` = 0 0 auto，`auto` = 1 1 auto，
            // 单个数字 = <n> 1 0%，其余按 <grow> <shrink>? <basis>? 解析。
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "none" => {
                    style.flex_grow = 0.0;
                    style.flex_shrink = 0.0;
                    style.flex_basis = LengthOrAuto::Auto;
                }
                "auto" => {
                    style.flex_grow = 1.0;
                    style.flex_shrink = 1.0;
                    style.flex_basis = LengthOrAuto::Auto;
                }
                "initial" => {
                    style.flex_grow = 0.0;
                    style.flex_shrink = 1.0;
                    style.flex_basis = LengthOrAuto::Auto;
                }
                _ => {
                    let mut nums: Vec<f64> = Vec::new();
                    let mut basis: Option<LengthOrAuto> = None;
                    for tok in lower.split_ascii_whitespace() {
                        match tok.parse::<f64>() {
                            Ok(n) if nums.len() < 2 && basis.is_none() => nums.push(n),
                            _ => basis = parse_length_or_auto(tok, em, root_fs),
                        }
                    }
                    if let Some(&g) = nums.first() {
                        style.flex_grow = g;
                        style.flex_shrink = nums.get(1).copied().unwrap_or(1.0);
                        style.flex_basis = basis.unwrap_or(LengthOrAuto::Percent(0.0));
                    } else if let Some(b) = basis {
                        style.flex_grow = 1.0;
                        style.flex_shrink = 1.0;
                        style.flex_basis = b;
                    }
                }
            }
        }
        _ => {}
    }
}

fn parse_align(val: &str) -> Option<AlignItems> {
    match val.to_ascii_lowercase().as_str() {
        "auto" => Some(AlignItems::Auto),
        "stretch" | "normal" => Some(AlignItems::Stretch),
        "flex-start" | "start" | "self-start" => Some(AlignItems::FlexStart),
        "flex-end" | "end" | "self-end" => Some(AlignItems::FlexEnd),
        "center" => Some(AlignItems::Center),
        _ => None,
    }
}

fn parse_text_align(val: &str) -> Option<TextAlign> {
    match val.to_ascii_lowercase().as_str() {
        "start" => Some(TextAlign::Start),
        "end" => Some(TextAlign::End),
        "left" => Some(TextAlign::Left),
        "right" => Some(TextAlign::Right),
        "center" => Some(TextAlign::Center),
        "justify" => Some(TextAlign::Justify),
        _ => None,
    }
}

pub fn parse_line_height(raw: &str, em: f64) -> Option<LineHeight> {
    let val = raw.trim();
    if val.eq_ignore_ascii_case("normal") {
        return Some(LineHeight::Normal);
    }
    if let Ok(n) = val.parse::<f64>() {
        if n.is_finite() && n >= 0.0 {
            return Some(LineHeight::Number(n));
        }
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            return Some(LineHeight::LengthPx(em * n / 100.0));
        }
    }
    parse_length_px(val, em, em).map(LineHeight::LengthPx)
}

fn parse_font_size(raw: &str, parent_fs: f64, root_fs: f64) -> Option<f64> {
    let val = raw.trim();
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            return Some(parent_fs * n / 100.0);
        }
    }
    parse_length_px(val, parent_fs, root_fs)
}

fn parse_length_or_auto(raw: &str, em: f64, root_fs: f64) -> Option<LengthOrAuto> {
    let val = raw.trim();
    if val.eq_ignore_ascii_case("auto") {
        return Some(LengthOrAuto::Auto);
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            return Some(LengthOrAuto::Percent(n));
        }
    }
    parse_length_px(val, em, root_fs).map(LengthOrAuto::Px)
}

fn parse_length_px(raw: &str, em: f64, root_fs: f64) -> Option<f64> {
    let val = raw.trim();
    if val == "0" {
        return Some(0.0);
    }
    if let Some(s) = val.strip_suffix("px") {
        return s.parse::<f64>().ok().filter(|n| n.is_finite());
    }
    if let Some(s) = val.strip_suffix("rem") {
        return s
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|n| n * root_fs);
    }
    if let Some(s) = val.strip_suffix("em") {
        return s
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|n| n * em);
    }
    None
}

fn parse_box_edges(raw: &str, em: f64, root_fs: f64) -> Option<[f64; 4]> {
    let parts: Vec<f64> = raw
        .split_ascii_whitespace()
        .filter_map(|t| parse_length_px(t, em, root_fs))
        .collect();
    match parts.as_slice() {
        [a] => Some([*a, *a, *a, *a]),
        [v, h] => Some([*v, *h, *v, *h]),
        [t, h, b] => Some([*t, *h, *b, *h]),
        [t, r, b, l] => Some([*t, *r, *b, *l]),
        _ => None,
    }
}

fn parse_color(raw: &str) -> Option<[u8; 4]> {
    let val = raw.trim().to_ascii_lowercase();
    match val.as_str() {
        "black" => return Some([0, 0, 0, 255]),
        "white" => return Some([255, 255, 255, 255]),
        "red" => return Some([255, 0, 0, 255]),
        "green" => return Some([0, 128, 0, 255]),
        "blue" => return Some([0, 0, 255, 255]),
        "gray" | "grey" => return Some([128, 128, 128, 255]),
        "transparent" => return Some([0, 0, 0, 0]),
        _ => {}
    }
    if let Some(hex) = val.strip_prefix('#') {
        if hex.len() == 3 {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            return Some([r, g, b, 255]);
        }
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some([r, g, b, 255]);
        }
    }
    None
}

/// 找到第一个 var() 的两端。回退值可以嵌套函数，字符串与转义里的括号不参与配对。
fn first_var(value: &str) -> Option<(usize, usize)> {
    if !value.contains("var(") {
        return None;
    }
    let mut chars = value.char_indices();
    let mut quote = None;
    let mut start = None;
    let mut depth = 0;
    while let Some((i, ch)) = chars.next() {
        if ch == '\\' {
            chars.next();
        } else if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if let Some(pos) = start {
            match ch {
                '(' => depth += 1,
                ')' if depth == 1 => return Some((pos, i)),
                ')' => depth -= 1,
                _ => {}
            }
        } else if ch == 'v'
            && value[i..].starts_with("var(")
            && !value[..i].ends_with(|c: char| {
                c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
            })
        {
            start = Some(i);
        }
    }
    None
}

fn resolve_vars(value: &str, custom_props: &BTreeMap<String, String>) -> String {
    let mut cur = value.to_owned();
    for _depth in 0..8 {
        let Some((pos, end)) = first_var(&cur) else {
            break;
        };
        let inside = &cur[pos + 4..end];
        let (name, fallback) = match inside.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inside.trim(), None),
        };
        let replacement = custom_props
            .get(name)
            .map(String::as_str)
            .or(fallback)
            .unwrap_or("");
        cur = format!("{}{replacement}{}", &cur[..pos], &cur[end + 1..]);
    }
    cur
}

fn parse_declarations(body: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in body.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() || val.is_empty() {
            continue;
        }
        let norm_key = if key.starts_with("--") {
            key.to_owned()
        } else {
            key.to_ascii_lowercase()
        };
        out.push((norm_key, val.to_owned()));
    }
    out
}

fn parse_selector(raw: &str) -> Selector {
    let mut parts: Vec<(Combinator, SimpleSelector)> = Vec::new();
    let mut next_comb = Combinator::None;
    for token in raw.split_ascii_whitespace() {
        if token == ">" {
            next_comb = Combinator::Child;
            continue;
        }
        let simple = parse_simple_selector(token);
        parts.push((next_comb, simple));
        next_comb = Combinator::Descendant;
    }

    let mut id_cnt: u32 = 0;
    let mut cls_cnt: u32 = 0;
    let mut tag_cnt: u32 = 0;
    for (_, s) in &parts {
        if s.id.is_some() {
            id_cnt += 1;
        }
        cls_cnt += s.classes.len() as u32 + s.attrs.len() as u32 + u32::from(s.root_pseudo);
        if s.tag.is_some() {
            tag_cnt += 1;
        }
    }
    Selector {
        parts,
        specificity: (id_cnt, cls_cnt, tag_cnt),
    }
}

fn parse_simple_selector(token: &str) -> SimpleSelector {
    let mut s = SimpleSelector::default();
    if token == "*" {
        return s;
    }
    if token.contains("::") {
        s.unsupported = true;
        return s;
    }
    let bytes = token.as_bytes();
    let mut i: usize = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => {
                i += 1;
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                s.id = Some(token[start..i].to_owned());
            }
            b'.' => {
                i += 1;
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                s.classes.push(token[start..i].to_owned());
            }
            b'[' => {
                i += 1;
                if let Some(rel_end) = token[i..].find(']') {
                    let inside = &token[i..i + rel_end];
                    match inside.split_once('=') {
                        Some((k, v)) => {
                            s.attrs
                                .push((k.trim().to_ascii_lowercase(), Some(unquote(v).to_owned())));
                        }
                        None => s.attrs.push((inside.trim().to_ascii_lowercase(), None)),
                    }
                    i += rel_end + 1;
                } else {
                    s.unsupported = true;
                    break;
                }
            }
            b':' => {
                let start = i;
                i += 1;
                if token[i..].to_ascii_lowercase().starts_with("where(") {
                    // `:where(<复合选择器列表>)`：特异度恒为 0（Selectors 4 §17）。
                    let open = i + "where(".len();
                    let Some(rel_close) = token[open..].find(')') else {
                        s.unsupported = true;
                        break;
                    };
                    for alt in token[open..open + rel_close].split(',') {
                        let inner = parse_simple_selector(alt.trim());
                        if inner.unsupported || !inner.where_alternatives.is_empty() {
                            s.unsupported = true;
                        }
                        s.where_alternatives.push(inner);
                    }
                    i = open + rel_close + 1;
                    continue;
                }
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                if token[start..i].eq_ignore_ascii_case(":root") {
                    s.root_pseudo = true;
                } else {
                    s.unsupported = true;
                }
            }
            _ => {
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                s.tag = Some(token[start..i].to_ascii_lowercase());
            }
        }
    }
    s
}

fn matches_selector(dom: &DomTree, id: NodeId, sel: &Selector) -> bool {
    let Some((_, last)) = sel.parts.last() else {
        return false;
    };
    if !matches_simple(dom, id, last) {
        return false;
    }
    matches_chain(dom, id, &sel.parts, sel.parts.len() - 1)
}

fn matches_chain(
    dom: &DomTree,
    cur_id: NodeId,
    parts: &[(Combinator, SimpleSelector)],
    idx: usize,
) -> bool {
    if idx == 0 {
        return true;
    }
    let comb = parts[idx].0;
    let prev_simple = &parts[idx - 1].1;
    match comb {
        Combinator::Child => {
            let Some(p) = dom.node(cur_id).parent else {
                return false;
            };
            matches_simple(dom, p, prev_simple) && matches_chain(dom, p, parts, idx - 1)
        }
        Combinator::Descendant => {
            let mut ancestor = dom.node(cur_id).parent;
            while let Some(a) = ancestor {
                if matches_simple(dom, a, prev_simple) && matches_chain(dom, a, parts, idx - 1) {
                    return true;
                }
                ancestor = dom.node(a).parent;
            }
            false
        }
        Combinator::None => true,
    }
}

fn matches_simple(dom: &DomTree, id: NodeId, s: &SimpleSelector) -> bool {
    if s.unsupported {
        return false;
    }
    let NodeKind::Element { tag, attrs } = &dom.node(id).kind else {
        return false;
    };
    if s.root_pseudo && dom.document_element() != Some(id) {
        return false;
    }
    if let Some(ref want_tag) = s.tag {
        if tag != want_tag {
            return false;
        }
    }
    if let Some(ref want_id) = s.id {
        if attrs.get("id").map(String::as_str) != Some(want_id.as_str()) {
            return false;
        }
    }
    for cls in &s.classes {
        if !dom.has_class(id, cls) {
            return false;
        }
    }
    for (k, want_v) in &s.attrs {
        match (attrs.get(k), want_v) {
            (None, _) => return false,
            (Some(_), None) => {}
            (Some(actual), Some(expected)) if actual == expected => {}
            _ => return false,
        }
    }
    // `:where()` 为空表示没有该约束；否则至少要命中其中一个备选。
    s.where_alternatives.is_empty()
        || s.where_alternatives
            .iter()
            .any(|alt| matches_simple(dom, id, alt))
}

fn resolve_local_path(base_dir: &Path, href: &str) -> PathBuf {
    let trimmed = href.trim();
    if let Some(rest) = trimmed.strip_prefix("file:///") {
        return PathBuf::from(rest);
    }
    base_dir.join(trimmed)
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("*/") {
            Some(end) => rest = &after[end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn find_matching_brace(s: &str) -> Option<usize> {
    let mut depth: usize = 1;
    for (i, ch) in s.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_first_url(v: &str) -> Option<String> {
    let pos = v.find("url(")?;
    let after = &v[pos + 4..];
    let end = after.find(')')?;
    Some(unquote(&after[..end]).to_owned())
}

fn unquote(s: &str) -> &str {
    let t = s.trim();
    t.strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(t)
        .trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_combine_uses_effective_decorations_up_to_atomic_boxes() {
        let dom = DomTree::parse(
            r#"<!doctype html><body>
            <u><span><i id="nested" style="text-decoration:none">123</i></span></u>
            <u><span style="display:inline-block"><i id="isolated">123</i></span></u>
            <span style="display:inline-block;text-decoration:overline red"><i id="inner">123</i></span>
            <i id="both" style="text-decoration-line:overline line-through">123</i>
            <i id="strike" style="text-decoration:underline;text-decoration-line:line-through">123</i>
            </body>"#,
        );
        let styles = load_document_styles(&dom, Path::new("."), None, &mut FontRegistry::new())
            .unwrap()
            .compute_tree(&dom);
        let by_id = |id: &str| {
            styles
                .keys()
                .copied()
                .find(|&n| dom.attr(n, "id") == Some(id))
                .unwrap()
        };
        // 传播不改变元素自身的计算值。
        assert!(!styles[&by_id("nested")].text_underline);
        assert!(styles[&by_id("strike")].text_line_through);
        for (id, expected) in [
            ("nested", true),
            ("isolated", false),
            ("inner", true),
            ("both", true),
            ("strike", false),
        ] {
            assert_eq!(
                has_text_combine_decoration(&dom, &styles, by_id(id)),
                expected,
                "{id}"
            );
        }
    }

    #[test]
    fn logical_borders_follow_the_block_axis() {
        for (mode, expected) in [
            (WritingMode::HorizontalTb, [2.0, 0.0, 3.0, 0.0]),
            (WritingMode::VerticalRl, [0.0, 2.0, 0.0, 3.0]),
            (WritingMode::VerticalLr, [0.0, 3.0, 0.0, 2.0]),
        ] {
            let mut style = ComputedStyle::root_default(16.0, LineHeight::Normal);
            style.writing_mode = mode;
            style.direction = Direction::Rtl;
            apply_declaration(&mut style, "border-block-start", "2px solid", 16.0);
            apply_declaration(&mut style, "border-block-end", "3px solid #123456", 16.0);
            assert_eq!(style.border_width, expected);
            assert_eq!(style.border_color, [0x12, 0x34, 0x56, 255]);
        }
    }

    #[test]
    fn var_preserves_nested_functions_and_siblings() {
        let props = BTreeMap::from([("--尺寸".to_owned(), "8px".to_owned())]);
        assert_eq!(
            resolve_vars(
                "var(--a, calc(100vw - min(1vh, var(--尺寸)))) var(--尺寸, rgb(1, 2, 3))",
                &props,
            ),
            "calc(100vw - min(1vh, 8px)) 8px"
        );
        let incomplete = "var(--尺寸, calc(100vh - 1px)";
        assert_eq!(resolve_vars(incomplete, &props), incomplete);
    }

    #[test]
    fn var_ignores_literals_and_escaped_parentheses() {
        let props = BTreeMap::from([("--x".to_owned(), "ok".to_owned())]);
        assert_eq!(
            resolve_vars(
                r#""var(--x)" var(--x, 'a)b') var(--x, a\)b) my-var(--x)"#,
                &props
            ),
            r#""var(--x)" ok ok my-var(--x)"#
        );
    }

    #[test]
    fn text_emphasis_position_parses_horizontal_and_vertical_axes() {
        let mut style = ComputedStyle::root_default(16.0, LineHeight::Normal);
        assert!(style.text_emphasis_position.is_over(false));
        assert!(style.text_emphasis_position.is_over(true));

        apply_declaration(&mut style, "text-emphasis-position", "under left", 16.0);
        assert!(!style.text_emphasis_position.is_over(false));
        assert!(!style.text_emphasis_position.is_over(true));

        apply_declaration(&mut style, "text-emphasis-position", "under", 16.0);
        assert!(!style.text_emphasis_position.is_over(false));
        assert!(style.text_emphasis_position.is_over(true));

        apply_declaration(&mut style, "text-emphasis-position", "over left", 16.0);
        assert!(style.text_emphasis_position.is_over(false));
        assert!(!style.text_emphasis_position.is_over(true));

        // 不合语法的整条作废，保留原值（Chrome 160 实测）；initial 回到 over right。
        for invalid in [
            "left",
            "right",
            "over under",
            "left right",
            "over foo",
            "foo",
            "",
        ] {
            apply_declaration(&mut style, "text-emphasis-position", "under left", 16.0);
            apply_declaration(&mut style, "text-emphasis-position", invalid, 16.0);
            assert!(!style.text_emphasis_position.is_over(false), "{invalid:?}");
            assert!(!style.text_emphasis_position.is_over(true), "{invalid:?}");
        }
        apply_declaration(&mut style, "text-emphasis-position", "LEFT OVER", 16.0);
        assert!(style.text_emphasis_position.is_over(false));
        assert!(!style.text_emphasis_position.is_over(true));
        apply_declaration(&mut style, "text-emphasis-position", "initial", 16.0);
        assert!(style.text_emphasis_position.is_over(false));
        assert!(style.text_emphasis_position.is_over(true));
    }
}
